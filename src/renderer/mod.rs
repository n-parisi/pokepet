pub mod detect;
pub mod iterm2;
pub mod kitty;
pub mod tmux;
pub mod unicode;

pub use detect::detect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RendererKind {
    Kitty,
    Iterm2,
    Unicode,
}

/// Height/width ratio of one terminal cell, from the pixel dimensions the
/// kernel reports for the tty. Cells are taller than they are wide, so this is
/// what turns a requested sprite *width* into a square-looking sprite.
/// Falls back to 2.0, which is typical, when the terminal reports no pixel size.
pub fn cell_aspect() -> f32 {
    const FALLBACK: f32 = 2.0;
    #[cfg(unix)]
    {
        if let Some((cw, ch)) = cell_pixels() {
            if cw > 0.0 && ch > 0.0 {
                return (ch / cw).clamp(1.0, 4.0);
            }
        }
    }
    FALLBACK
}

#[cfg(unix)]
fn cell_pixels() -> Option<(f32, f32)> {
    use std::os::fd::AsRawFd;

    let tty = std::fs::File::open("/dev/tty").ok()?;
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    if unsafe { libc::ioctl(tty.as_raw_fd(), libc::TIOCGWINSZ, &mut ws) } != 0 {
        return None;
    }
    if ws.ws_col == 0 || ws.ws_row == 0 || ws.ws_xpixel == 0 || ws.ws_ypixel == 0 {
        return None;
    }
    Some((
        f32::from(ws.ws_xpixel) / f32::from(ws.ws_col),
        f32::from(ws.ws_ypixel) / f32::from(ws.ws_row),
    ))
}

/// Cell footprint for a sprite of `width` columns, kept square via the cell
/// aspect ratio and clamped to something drawable.
pub fn sprite_cells(width: u16) -> (u16, u16) {
    let cols = width.clamp(*crate::config::SIZE_RANGE.start(), *crate::config::SIZE_RANGE.end());
    let rows = ((f32::from(cols) / cell_aspect()).round() as u16).max(1);
    (cols, rows)
}
