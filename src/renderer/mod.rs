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

/// Pixel size of one terminal cell, as reported for the tty. `None` when the
/// terminal does not report a pixel size, which rules out pixel-exact scaling.
pub fn cell_pixels() -> Option<(u16, u16)> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;

        let tty = std::fs::File::open("/dev/tty").ok()?;
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        if unsafe { libc::ioctl(tty.as_raw_fd(), libc::TIOCGWINSZ, &mut ws) } != 0 {
            return None;
        }
        if ws.ws_col == 0 || ws.ws_row == 0 || ws.ws_xpixel == 0 || ws.ws_ypixel == 0 {
            return None;
        }
        return Some((ws.ws_xpixel / ws.ws_col, ws.ws_ypixel / ws.ws_row));
    }
    #[cfg(not(unix))]
    None
}

/// Height/width ratio of one terminal cell. Cells are taller than they are
/// wide, so this is what turns a requested sprite *width* into a square-looking
/// sprite. Falls back to 2.0, which is typical, when the terminal is silent.
pub fn cell_aspect() -> f32 {
    match cell_pixels() {
        Some((w, h)) if w > 0 => (f32::from(h) / f32::from(w)).clamp(1.0, 4.0),
        _ => 2.0,
    }
}

/// Cell footprint for a sprite of `width` columns, kept square via the cell
/// aspect ratio and clamped to something drawable.
pub fn sprite_cells(width: u16) -> (u16, u16) {
    let cols = width.clamp(*crate::config::SIZE_RANGE.start(), *crate::config::SIZE_RANGE.end());
    let rows = ((f32::from(cols) / cell_aspect()).round() as u16).max(1);
    (cols, rows)
}
