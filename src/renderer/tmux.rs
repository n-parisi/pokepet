//! tmux awareness for the graphics renderers.
//!
//! tmux has no idea what the Kitty graphics protocol is: its input parser
//! treats an APC string (`ESC _ ... ESC \`) as a title-setting sequence, so a
//! raw graphics command written to `/dev/tty` inside a pane is swallowed whole
//! and its base64 payload turns up in `#{pane_title}`. Nothing is drawn.
//!
//! The escape hatch is tmux's DCS passthrough: bytes wrapped in
//! `ESC P tmux; ... ESC \` (with every inner ESC doubled) are forwarded
//! verbatim to the outer terminal, which is where the graphics-capable
//! emulator actually lives. It requires `set -g allow-passthrough on`.

use std::io::Write;
use std::process::Command;

use anyhow::Result;

/// True when this process is really running inside a tmux pane.
///
/// `$TMUX` on its own is not enough: it is inherited by anything launched from
/// a tmux shell, including a brand-new GUI terminal window (verified — a
/// Ghostty window spawned via `open` from a tmux pane still has `$TMUX` set).
/// tmux always rewrites `$TERM` for the programs it hosts, so require both.
pub fn inside_tmux() -> bool {
    std::env::var_os("TMUX").is_some()
        && std::env::var("TERM").is_ok_and(|t| t.starts_with("tmux") || t.starts_with("screen"))
}

/// Whether tmux will forward escape sequences we hand it. Checked once at
/// startup so we can fall back to the Unicode renderer instead of drawing
/// nothing at all.
pub fn passthrough_allowed() -> bool {
    tmux_query(&["show", "-gv", "allow-passthrough"])
        .map(|v| v == "on" || v == "all")
        .unwrap_or(false)
}

/// True when the pane that launched us is the one currently on screen.
///
/// Placements made through passthrough are invisible to tmux, so it will not
/// clean them up when you switch windows — the sprites would hang over an
/// unrelated window. The daemon polls this and withdraws its placements while
/// the pane is off-screen.
pub fn pane_visible() -> bool {
    let Ok(pane) = std::env::var("TMUX_PANE") else {
        return true;
    };
    tmux_query(&[
        "display-message",
        "-p",
        "-t",
        &pane,
        "#{&&:#{window_active},#{session_attached}}",
    ])
    .map(|v| v == "1")
    .unwrap_or(true)
}

fn tmux_query(args: &[&str]) -> Option<String> {
    let out = Command::new("tmux").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Write `seq` to the terminal, wrapping it for tmux passthrough when needed.
///
/// Only escape sequences the *outer* terminal must interpret go through here.
/// Cursor motion deliberately does not: tmux has to see that itself, both to
/// translate pane-relative coordinates into screen coordinates and to keep its
/// own idea of the cursor in sync.
pub fn write_escaped(out: &mut impl Write, seq: &[u8], wrap: bool) -> Result<()> {
    if !wrap {
        out.write_all(seq)?;
        return Ok(());
    }
    out.write_all(b"\x1bPtmux;")?;
    let mut start = 0;
    for (i, b) in seq.iter().enumerate() {
        if *b == 0x1b {
            out.write_all(&seq[start..=i])?;
            out.write_all(b"\x1b")?; // doubled ESC
            start = i + 1;
        }
    }
    out.write_all(&seq[start..])?;
    out.write_all(b"\x1b\\")?;
    Ok(())
}
