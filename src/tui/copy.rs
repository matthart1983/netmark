//! Copy to the clipboard: the desktop's own tool, or else ask the terminal.

use std::io::Write;
use std::process::{Command, Stdio};

/// Returns what to tell the person, or `None` if nothing worked.
pub fn copy(text: &str) -> Option<&'static str> {
    let set = |v: &str| std::env::var_os(v).is_some_and(|v| !v.is_empty());
    // Over SSH the desktop's tools would fill the wrong machine's clipboard.
    if !set("SSH_CONNECTION") && !set("SSH_TTY") {
        let tools: &[(&str, &[&str], bool)] = &[
            ("pbcopy", &[], cfg!(target_os = "macos")),
            ("wl-copy", &[], set("WAYLAND_DISPLAY")),
            ("xclip", &["-selection", "clipboard"], set("DISPLAY")),
            ("xsel", &["--clipboard", "--input"], set("DISPLAY")),
        ];
        for (tool, args, usable) in tools {
            if *usable && pipe(tool, args, text) {
                return Some("copied as text");
            }
        }
    }
    // OSC 52. The terminal never says whether it obeyed, so neither do we.
    let mut out = std::io::stdout();
    let sent = write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes())).and_then(|()| out.flush());
    sent.is_ok().then_some("sent to your terminal's clipboard")
}

fn pipe(tool: &str, args: &[&str], text: &str) -> bool {
    let child = Command::new(tool)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else { return false };
    let wrote = child
        .stdin
        .take()
        .is_some_and(|mut i| i.write_all(text.as_bytes()).is_ok());
    wrote && child.wait().is_ok_and(|s| s.success())
}

fn base64(bytes: &[u8]) -> String {
    const SET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = c.iter().fold(0u32, |n, b| n << 8 | u32::from(*b)) << (8 * (3 - c.len()));
        for i in 0..4 {
            out.push(if i <= c.len() {
                SET[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

#[test]
fn base64_matches_the_rfc() {
    let all = ["", "f", "fo", "foo", "foobar"].map(|s| base64(s.as_bytes()));
    assert_eq!(all, ["", "Zg==", "Zm8=", "Zm9v", "Zm9vYmFy"]);
}
