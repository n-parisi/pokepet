//! Renderer detection.
//!
//! Environment sniffing alone is not good enough here. `$TERM` is rewritten by
//! tmux, `$TERM_PROGRAM` becomes `tmux`, and the variables that do survive
//! (`GHOSTTY_RESOURCES_DIR`, `KITTY_WINDOW_ID`) leak in both directions: a
//! stale tmux server hands them to panes that are no longer attached to that
//! terminal, and a GUI terminal launched from a tmux shell inherits `$TMUX`.
//!
//! So we ask the terminal instead: send the Kitty graphics support query and
//! see whether an `OK` comes back, wrapped in tmux passthrough when we are in a
//! pane. One probe answers both questions that matter — "does the terminal on
//! the other end draw images?" and "does anything I emit actually reach it?".
//! Primary DA is sent behind the query as a sentinel, so an unsupported
//! terminal costs one round trip instead of the whole timeout.

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use super::RendererKind;
use crate::renderer::tmux;

const PROBE_TIMEOUT: Duration = Duration::from_millis(600);

/// Detect the best renderer for the current terminal environment.
pub fn detect() -> RendererKind {
    if let Ok(val) = std::env::var("POKEPET_RENDERER") {
        match val.to_lowercase().as_str() {
            "kitty" => return RendererKind::Kitty,
            "iterm2" => return RendererKind::Iterm2,
            "unicode" => return RendererKind::Unicode,
            _ => {}
        }
    }

    let in_tmux = tmux::inside_tmux();

    match probe_kitty(in_tmux) {
        Some(true) => return RendererKind::Kitty,
        // Terminal answered, and it does not do Kitty graphics.
        Some(false) => {
            if let Some(kind) = env_guess(in_tmux) {
                if kind == RendererKind::Iterm2 {
                    return kind;
                }
            }
            return RendererKind::Unicode;
        }
        // No usable tty (piped output, no controlling terminal): fall back to
        // guessing from the environment.
        None => {}
    }

    env_guess(in_tmux).unwrap_or(RendererKind::Unicode)
}

/// Best-effort guess when the terminal cannot be interrogated.
fn env_guess(in_tmux: bool) -> Option<RendererKind> {
    // Inside tmux nothing reaches the outer terminal without passthrough, and
    // only the Kitty renderer knows how to wrap itself.
    if in_tmux {
        return if tmux::passthrough_allowed() {
            Some(RendererKind::Kitty)
        } else {
            Some(RendererKind::Unicode)
        };
    }

    if std::env::var_os("KITTY_WINDOW_ID").is_some()
        || std::env::var_os("WEZTERM_PANE").is_some()
        || std::env::var_os("GHOSTTY_RESOURCES_DIR").is_some()
    {
        return Some(RendererKind::Kitty);
    }

    match std::env::var("TERM_PROGRAM").as_deref() {
        Ok("WezTerm") | Ok("ghostty") => Some(RendererKind::Kitty),
        Ok("iTerm.app") | Ok("WarpTerminal") | Ok("Tabby") => Some(RendererKind::Iterm2),
        _ => {
            if std::env::var_os("WARP_IS_LOCAL_SHELL_SESSION").is_some() {
                Some(RendererKind::Iterm2)
            } else {
                None
            }
        }
    }
}

/// `Some(true)` if the terminal answered the graphics query with `OK`,
/// `Some(false)` if it answered the sentinel but not the query, `None` if there
/// is no tty to talk to.
#[cfg(unix)]
fn probe_kitty(wrap: bool) -> Option<bool> {
    use std::os::fd::AsRawFd;

    let mut tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .ok()?;
    let fd = tty.as_raw_fd();
    if unsafe { libc::isatty(fd) } != 1 {
        return None;
    }

    let saved = RawMode::enter(fd)?;

    // 1×1 transparent pixel, RGB direct payload: the canonical support query.
    let query = b"\x1b_Ga=q,i=31,s=1,v=1,f=24,t=d,q=0;AAAA\x1b\\";
    let ok = tmux::write_escaped(&mut tty, query, wrap)
        .and_then(|()| {
            tty.write_all(b"\x1b[c")?; // sentinel: every terminal answers this
            tty.flush()?;
            Ok(())
        })
        .is_ok()
        && read_reply(&mut tty);

    drop(saved);
    Some(ok)
}

#[cfg(not(unix))]
fn probe_kitty(_wrap: bool) -> Option<bool> {
    None
}

/// Read the terminal's answers, and — just as important — leave nothing behind:
/// any reply byte we fail to consume is handed to the shell the moment we
/// restore the terminal, which is how you end up with `^[_Gi=31;OK^[\` typed
/// into your prompt.
///
/// Primary DA is answered in order by a plain terminal, so it doubles as an
/// "everything before this has been answered" marker. tmux answers DA itself,
/// out of band and long before a passed-through graphics query returns, so a
/// short grace period after DA is what actually bounds the wait.
#[cfg(unix)]
fn read_reply(tty: &mut std::fs::File) -> bool {
    const GRACE: Duration = Duration::from_millis(150);

    let deadline = Instant::now() + PROBE_TIMEOUT;
    let mut buf = Vec::with_capacity(256);
    let mut chunk = [0u8; 64];
    let mut da_at: Option<Instant> = None;

    loop {
        match tty.read(&mut chunk) {
            Ok(0) => std::thread::sleep(Duration::from_millis(5)),
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if da_at.is_none() && da_reply(&buf) {
                    da_at = Some(Instant::now());
                }
                if da_at.is_some() && graphics_reply_complete(&buf) {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => break,
        }
        let expired = da_at.is_some_and(|t| t.elapsed() >= GRACE);
        if expired || Instant::now() >= deadline {
            break;
        }
    }

    // The graphics reply ends `;OK ESC \`. Breaking on the `;OK` alone leaves
    // the two terminator bytes in flight, and they surface in the shell a
    // moment later as stray input. Swallow whatever is still coming.
    drain(tty, Duration::from_millis(60));

    graphics_ok(&buf)
}

#[cfg(unix)]
fn drain(tty: &mut std::fs::File, window: Duration) {
    let until = Instant::now() + window;
    let mut chunk = [0u8; 64];
    while Instant::now() < until {
        match tty.read(&mut chunk) {
            Ok(n) if n > 0 => {}
            _ => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

/// The full reply, terminator included: `ESC _ G … ;OK ESC \`.
fn graphics_reply_complete(buf: &[u8]) -> bool {
    contains(buf, b"\x1b_G") && contains(buf, b";OK\x1b\\")
}

fn graphics_ok(buf: &[u8]) -> bool {
    contains(buf, b"\x1b_G") && contains(buf, b";OK")
}

/// Primary DA reply: `ESC [ ? ... c`.
fn da_reply(buf: &[u8]) -> bool {
    let Some(start) = buf.windows(3).position(|w| w == b"\x1b[?") else {
        return false;
    };
    buf[start..].contains(&b'c')
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Puts the tty in non-canonical, non-blocking mode for the probe and restores
/// the previous settings on drop.
#[cfg(unix)]
struct RawMode {
    fd: i32,
    termios: libc::termios,
    flags: i32,
}

#[cfg(unix)]
impl RawMode {
    fn enter(fd: i32) -> Option<Self> {
        let mut termios = unsafe { std::mem::zeroed::<libc::termios>() };
        if unsafe { libc::tcgetattr(fd, &mut termios) } != 0 {
            return None;
        }
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        let mut raw = termios;
        raw.c_lflag &= !(libc::ICANON | libc::ECHO);
        raw.c_cc[libc::VMIN] = 0;
        raw.c_cc[libc::VTIME] = 1;
        unsafe {
            libc::tcsetattr(fd, libc::TCSANOW, &raw);
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
        Some(Self { fd, termios, flags })
    }
}

#[cfg(unix)]
impl Drop for RawMode {
    fn drop(&mut self) {
        unsafe {
            // TCSAFLUSH, not TCSADRAIN: discard anything the terminal replied
            // that we did not consume, so stray escape bytes never land in the
            // shell's input.
            libc::tcsetattr(self.fd, libc::TCSAFLUSH, &self.termios);
            libc::fcntl(self.fd, libc::F_SETFL, self.flags);
        }
    }
}
