mod bundle;
mod interp;
mod lexer;
mod parser;
#[cfg(feature = "ui")]
mod ui;

use interp::Interp;
use std::io::{self, BufRead, Write};

// On macOS a window's event loop must run on the main thread, so the
// interpreter runs there; build.rs gives that thread a large stack.
#[cfg(target_os = "macos")]
fn main() {
    std::process::exit(real_main());
}

// Elsewhere, run the interpreter on a thread with a large stack, because it
// recurses on the native stack.
#[cfg(not(target_os = "macos"))]
fn main() {
    let worker = std::thread::Builder::new()
        .stack_size(512 << 20)
        .spawn(real_main)
        .expect("failed to start interpreter thread");
    let code = worker.join().unwrap_or(101);
    std::process::exit(code);
}

fn real_main() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // A standalone executable carries its program; every argument belongs to it.
    if let Some(files) = bundle::read_self() {
        let mut it = Interp::new();
        it.script_args = args;
        return report(it.run_bundle(files));
    }
    match args.first().map(String::as_str) {
        None => repl(),
        Some("build") => {
            // build FILE.az [--app] [-o OUT], flags in any position
            let mut rest: Vec<&str> = args[1..].iter().map(String::as_str).collect();
            let app = rest.contains(&"--app");
            rest.retain(|a| *a != "--app");
            let mut out = None;
            if let Some(k) = rest.iter().position(|a| *a == "-o") {
                if k + 1 >= rest.len() {
                    return usage(2);
                }
                out = Some(rest.remove(k + 1));
                rest.remove(k);
            }
            let [script] = rest.as_slice() else {
                return usage(2);
            };
            let built = if app {
                bundle::build_app(script, out)
            } else {
                bundle::build(script, out)
            };
            match built {
                Ok(path) => {
                    println!("built {path}");
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        Some("-h") | Some("--help") => usage(0),
        Some("-e") => match args.get(1) {
            Some(src) => {
                let mut it = Interp::new();
                it.script_args = args[2..].to_vec();
                report(it.run(src))
            }
            None => usage(2),
        },
        Some(path) => {
            let mut it = Interp::new();
            it.script_args = args[1..].to_vec();
            report(it.run_file(path))
        }
    }
}

fn usage(code: i32) -> i32 {
    eprintln!("usage:\n  arizona                  start the REPL\n  arizona FILE.az [ARGS]   run a file\n  arizona -e CODE [ARGS]   run a snippet\n  arizona build FILE.az [-o OUT]         make a standalone executable\n  arizona build FILE.az --app [-o NAME]  make a macOS app (NAME.app)");
    code
}

fn report(result: Result<interp::Value, String>) -> i32 {
    match result {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

/// Net count of unclosed brackets, ignoring string contents and comments.
fn open_brackets(src: &str) -> i32 {
    let mut depth = 0;
    let mut in_str = false;
    let mut escaped = false;
    let mut in_comment = false;
    for ch in src.chars() {
        if in_comment {
            in_comment = ch != '\n';
        } else if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
        } else {
            match ch {
                '"' => in_str = true,
                '#' => in_comment = true,
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                _ => {}
            }
        }
    }
    depth
}

fn repl() -> i32 {
    let mut it = Interp::new();
    let stdin = io::stdin();
    let mut buf = String::new();
    println!("Arizona 0.1 (ctrl-d to exit)");
    loop {
        print!("{}", if buf.is_empty() { "> " } else { ". " });
        io::stdout().flush().ok();
        let mut line = String::new();
        match stdin.lock().read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        buf.push_str(&line);
        if open_brackets(&buf) > 0 {
            continue;
        }
        match it.run(&buf) {
            Ok(v) => {
                if !v.is_nil() {
                    println!("{}", v.repr());
                }
            }
            Err(e) => eprintln!("error: {e}"),
        }
        buf.clear();
    }
    0
}
