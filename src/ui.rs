//! Windows and widgets, drawn with egui.
//!
//! A program calls `window(title, view)`. `view` is a function that returns a
//! tree of widgets (maps built by `label`, `button`, `row`, ...). It is called
//! again for every frame, so the window always shows the current state;
//! widget callbacks change that state.

use crate::interp::{Interp, Value};
use eframe::egui;
use std::collections::BTreeMap;
use std::rc::Rc;

/// Opens a window and blocks until it is closed.
pub fn run(it: &mut Interp, title: &str, size: (f32, f32), view: Value) -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(title)
            .with_inner_size([size.0, size.1]),
        centered: true,
        ..Default::default()
    };
    let mut error: Option<String> = None;
    let app = App { it, view, error: &mut error, buttons: Vec::new() };
    let ran = eframe::run_native(
        title,
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_zoom_factor(1.25);
            Ok(Box::new(app))
        }),
    );
    if let Err(e) = ran {
        return Err(format!("window: {e}"));
    }
    match error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

struct App<'a> {
    it: &'a mut Interp,
    view: Value,
    /// First error raised by the program; shown in the window, returned on close.
    error: &'a mut Option<String>,
    /// Label and position of each button drawn; only filled in by tests.
    buttons: Vec<(String, egui::Rect)>,
}

impl eframe::App for App<'_> {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.frame(ui);
    }
}

impl App<'_> {
    /// Draws one frame: calls the view function and renders what it returns.
    fn frame(&mut self, ui: &mut egui::Ui) {
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if self.error.is_none() {
                        let drawn = match self.it.call_fn(&self.view, Vec::new()) {
                            Ok(tree) => self.render(ui, &tree),
                            Err(e) => Err(e),
                        };
                        if let Err(e) = drawn {
                            eprintln!("error: {e}");
                            *self.error = Some(e);
                        }
                    }
                    if let Some(e) = self.error.as_ref() {
                        ui.colored_label(egui::Color32::RED, format!("error: {e}"));
                    }
                });
        });
    }

    fn render(&mut self, ui: &mut egui::Ui, v: &Value) -> Result<(), String> {
        match v {
            Value::Nil => Ok(()),
            Value::List(items) => {
                let items = items.borrow().clone();
                for item in &items {
                    self.render(ui, item)?;
                }
                Ok(())
            }
            Value::Map(m) => {
                let m = m.borrow().clone();
                self.widget(ui, &m)
            }
            other => {
                ui.label(other.to_string());
                Ok(())
            }
        }
    }

    fn widget(&mut self, ui: &mut egui::Ui, m: &BTreeMap<String, Value>) -> Result<(), String> {
        let get = |k: &str| m.get(k).cloned().unwrap_or(Value::Nil);
        let shown = |k: &str| match m.get(k) {
            None | Some(Value::Nil) => String::new(),
            Some(v) => v.to_string(),
        };
        let number = |k: &str| match m.get(k) {
            Some(Value::Num(n)) => *n,
            _ => 0.0,
        };
        let kind = shown("kind");
        match kind.as_str() {
            "label" => {
                ui.label(shown("text"));
            }
            "heading" => {
                ui.heading(shown("text"));
            }
            "sep" => {
                ui.separator();
            }
            "button" => {
                let resp = ui.button(shown("text"));
                if cfg!(test) {
                    self.buttons.push((shown("text"), resp.rect));
                }
                if resp.clicked() {
                    self.fire(ui, &get("on"), Vec::new())?;
                }
            }
            "field" => {
                let mut text = shown("value");
                let resp = ui.text_edit_singleline(&mut text);
                if resp.changed() {
                    self.fire(ui, &get("on"), vec![Value::Str(Rc::from(text.as_str()))])?;
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    self.fire(ui, &get("enter"), Vec::new())?;
                    resp.request_focus();
                }
            }
            "check" => {
                let mut on = get("value").truthy();
                if ui.checkbox(&mut on, shown("text")).changed() {
                    self.fire(ui, &get("on"), vec![Value::Bool(on)])?;
                }
            }
            "slider" => {
                let mut x = number("value");
                let slider = egui::Slider::new(&mut x, number("min")..=number("max"));
                if ui.add(slider).changed() {
                    self.fire(ui, &get("on"), vec![Value::Num(x)])?;
                }
            }
            "row" => {
                let items = get("items");
                ui.horizontal(|ui| self.render(ui, &items)).inner?;
            }
            "col" => {
                let items = get("items");
                ui.vertical(|ui| self.render(ui, &items)).inner?;
            }
            _ => return Err(format!("window: unknown widget kind \"{kind}\"")),
        }
        Ok(())
    }

    /// Calls a widget callback (if one was given) and schedules a redraw.
    fn fire(&mut self, ui: &egui::Ui, f: &Value, args: Vec<Value>) -> Result<(), String> {
        if f.is_nil() {
            return Ok(());
        }
        self.it.call_fn(f, args)?;
        ui.ctx().request_repaint();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drives the UI without a window: draw, click a button, draw again.
    #[test]
    fn clicking_a_button_runs_its_callback() {
        let mut it = Interp::new();
        it.run("n = 0\nfn view() = [label(\"n={n}\"), row(button(\"add\", () -> n += 1), button(\"zero\", () -> n = 0))]")
            .unwrap();
        let view = it.run("view").unwrap();
        let mut error = None;
        let ctx = egui::Context::default();
        {
            let mut app = App { it: &mut it, view, error: &mut error, buttons: Vec::new() };
            let frame = |app: &mut App, events: Vec<egui::Event>| {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, 300.0),
                    )),
                    events,
                    ..Default::default()
                };
                app.buttons.clear();
                ctx.run_ui(input, |ui| app.frame(ui)).drop_without_applying_deltas();
            };
            let click = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            frame(&mut app, Vec::new());
            assert_eq!(app.buttons.len(), 2);
            let add = app.buttons[0].1.center();
            for _ in 0..3 {
                frame(&mut app, vec![egui::Event::PointerMoved(add)]);
                frame(&mut app, vec![click(add, true)]);
                frame(&mut app, vec![click(add, false)]);
            }
            frame(&mut app, Vec::new());
        }
        assert_eq!(error, None);
        assert_eq!(it.run("n").unwrap().to_string(), "3");
    }

    #[test]
    fn a_failing_view_is_reported() {
        let mut it = Interp::new();
        let view = it.run("() -> [label(\"ok\"), nope]").unwrap();
        let mut error = None;
        let ctx = egui::Context::default();
        {
            let mut app = App { it: &mut it, view, error: &mut error, buttons: Vec::new() };
            ctx.run_ui(egui::RawInput::default(), |ui| app.frame(ui))
                .drop_without_applying_deltas();
        }
        assert_eq!(error.as_deref(), Some("line 1: undefined: nope"));
    }
}
