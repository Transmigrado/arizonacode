mod interp;
mod lexer;
mod parser;

use interp::Interp;
use std::io::{self, BufRead, Write};

fn main() {
    // The interpreter recurses on the native stack, so give it a large one.
    let worker = std::thread::Builder::new()
        .stack_size(512 << 20)
        .spawn(real_main)
        .expect("failed to start interpreter thread");
    let code = worker.join().unwrap_or(101);
    std::process::exit(code);
}

fn real_main() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => repl(),
        Some("-h") | Some("--help") => usage(0),
        Some("-e") => match args.get(1) {
            Some(src) => run(src),
            None => usage(2),
        },
        Some(path) => match std::fs::read_to_string(path) {
            Ok(src) => run(&src),
            Err(e) => {
                eprintln!("{path}: {e}");
                1
            }
        },
    }
}

fn usage(code: i32) -> i32 {
    eprintln!("usage:\n  arizona            start the REPL\n  arizona FILE.az    run a file\n  arizona -e CODE    run a snippet");
    code
}

fn run(src: &str) -> i32 {
    match Interp::new().run(src) {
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
