//! Standalone executables: `arizona build app.az` copies this interpreter and
//! appends the program's source files. On startup the interpreter checks its
//! own file for that appended bundle and runs it.
//!
//! Layout: [interpreter][payload][payload length: u64 LE][MAGIC]
//! Payload: file count (u32 LE), then per file: path length (u32 LE), path,
//! source length (u32 LE), source. The first file is the main script.

use crate::interp::{module_path, normalize};
use crate::lexer::{lex, StrPart, Tok};
use crate::parser::parse;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 16] = b"ARIZONA_BUNDLE_1";
const TAIL: u64 = 24;

pub type Files = Vec<(PathBuf, String)>;

/// Length of the plain interpreter in `exe` and, if present, its bundle payload range.
fn split(f: &mut fs::File) -> Option<(u64, Option<(u64, u64)>)> {
    let len = f.metadata().ok()?.len();
    if len < TAIL {
        return Some((len, None));
    }
    f.seek(SeekFrom::Start(len - TAIL)).ok()?;
    let mut tail = [0u8; TAIL as usize];
    f.read_exact(&mut tail).ok()?;
    if &tail[8..] != MAGIC {
        return Some((len, None));
    }
    let n = u64::from_le_bytes(tail[..8].try_into().ok()?);
    if n > len - TAIL {
        return Some((len, None));
    }
    let start = len - TAIL - n;
    Some((start, Some((start, n))))
}

/// The bundle appended to the running executable, if any.
pub fn read_self() -> Option<Files> {
    let exe = std::env::current_exe().ok()?;
    let mut f = fs::File::open(exe).ok()?;
    let (_, range) = split(&mut f)?;
    let (start, n) = range?;
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut payload = vec![0u8; n as usize];
    f.read_exact(&mut payload).ok()?;
    decode(&payload)
}

fn take<'a>(data: &'a [u8], pos: &mut usize, n: usize) -> Option<&'a [u8]> {
    let end = pos.checked_add(n)?;
    let part = data.get(*pos..end)?;
    *pos = end;
    Some(part)
}

fn take_u32(data: &[u8], pos: &mut usize) -> Option<usize> {
    let raw = take(data, pos, 4)?;
    Some(u32::from_le_bytes(raw.try_into().ok()?) as usize)
}

fn decode(data: &[u8]) -> Option<Files> {
    let mut pos = 0;
    let count = take_u32(data, &mut pos)?;
    let mut files = Vec::new();
    for _ in 0..count {
        let n = take_u32(data, &mut pos)?;
        let path = String::from_utf8(take(data, &mut pos, n)?.to_vec()).ok()?;
        let n = take_u32(data, &mut pos)?;
        let src = String::from_utf8(take(data, &mut pos, n)?.to_vec()).ok()?;
        files.push((PathBuf::from(path), src));
    }
    if files.is_empty() {
        return None;
    }
    Some(files)
}

fn encode(files: &Files) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend((files.len() as u32).to_le_bytes());
    for (path, src) in files {
        let path = path.to_string_lossy();
        out.extend((path.len() as u32).to_le_bytes());
        out.extend(path.as_bytes());
        out.extend((src.len() as u32).to_le_bytes());
        out.extend(src.as_bytes());
    }
    out
}

/// The main script plus every module it reaches through `use`, main first.
/// Paths are relative to the main script's directory.
fn collect(script: &str) -> Result<Files, String> {
    let main = Path::new(script);
    let main_dir = main.parent().unwrap_or(Path::new("")).to_path_buf();
    let main_name = match main.file_name() {
        Some(n) => PathBuf::from(n),
        None => return Err(format!("{script}: not a file")),
    };
    let mut files: Files = Vec::new();
    let mut queue = vec![main_name];
    while let Some(vpath) = queue.pop() {
        if files.iter().any(|(p, _)| *p == vpath) {
            continue;
        }
        let real = main_dir.join(&vpath);
        let src = fs::read_to_string(&real).map_err(|e| format!("{}: {e}", real.display()))?;
        parse(&src).map_err(|e| format!("{}: {e}", real.display()))?;
        let toks = lex(&src).map_err(|e| format!("{}: {e}", real.display()))?;
        let vdir = vpath.parent().unwrap_or(Path::new("")).to_path_buf();
        for pair in toks.windows(2) {
            if pair[0].tok != Tok::Use {
                continue;
            }
            let rel = match &pair[1].tok {
                Tok::Ident(name) => name.clone(),
                Tok::Str(parts) => match parts.as_slice() {
                    [StrPart::Lit(path)] => path.clone(),
                    _ => continue,
                },
                _ => continue,
            };
            queue.push(normalize(&module_path(&vdir, &rel)));
        }
        files.push((vpath, src));
    }
    Ok(files)
}

/// Builds a macOS application bundle (`NAME.app`) that opens without a
/// terminal; returns the bundle path.
pub fn build_app(script: &str, out: Option<&str>) -> Result<String, String> {
    let stem = match Path::new(script).file_stem() {
        Some(stem) => stem.to_string_lossy().into_owned(),
        None => return Err(format!("{script}: not a file")),
    };
    let base = out.unwrap_or(&stem);
    let base = base.strip_suffix(".app").unwrap_or(base);
    let app = PathBuf::from(format!("{base}.app"));
    let name = match app.file_stem() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => return Err(format!("{base}: not a valid app name")),
    };
    let bin_dir = app.join("Contents").join("MacOS");
    fs::create_dir_all(&bin_dir).map_err(|e| format!("{}: {e}", bin_dir.display()))?;
    let bin = bin_dir.join(&name);
    build(script, Some(&bin.to_string_lossy()))?;

    let escaped = name.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let id: String = name
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch.to_ascii_lowercase() } else { '-' })
        .collect();
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>{escaped}</string>
  <key>CFBundleDisplayName</key><string>{escaped}</string>
  <key>CFBundleExecutable</key><string>{escaped}</string>
  <key>CFBundleIdentifier</key><string>arizona.app.{id}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>1.0</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
"#
    );
    let plist_path = app.join("Contents").join("Info.plist");
    fs::write(&plist_path, plist).map_err(|e| format!("{}: {e}", plist_path.display()))?;
    Ok(app.to_string_lossy().into_owned())
}

/// Builds a standalone executable for `script`; returns the output path.
pub fn build(script: &str, out: Option<&str>) -> Result<String, String> {
    let files = collect(script)?;
    let out = match out {
        Some(o) => o.to_string(),
        None => match Path::new(script).file_stem() {
            Some(stem) => stem.to_string_lossy().into_owned(),
            None => return Err(format!("{script}: not a file")),
        },
    };
    if Path::new(&out).is_dir() {
        return Err(format!("{out} is a directory; choose another name with -o"));
    }
    let same = match (fs::canonicalize(&out), fs::canonicalize(script)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if same {
        return Err(format!("output {out} would overwrite the script; use -o"));
    }

    let exe = std::env::current_exe().map_err(|e| format!("cannot find the interpreter: {e}"))?;
    let mut f = fs::File::open(&exe).map_err(|e| format!("{}: {e}", exe.display()))?;
    let (plain_len, _) = split(&mut f).ok_or("cannot read the interpreter")?;
    f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut bytes = vec![0u8; plain_len as usize];
    f.read_exact(&mut bytes).map_err(|e| e.to_string())?;

    let payload = encode(&files);
    bytes.extend(&payload);
    bytes.extend((payload.len() as u64).to_le_bytes());
    bytes.extend(MAGIC);
    fs::write(&out, bytes).map_err(|e| format!("{out}: {e}"))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&out, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("{out}: {e}"))?;
    }
    Ok(out)
}
