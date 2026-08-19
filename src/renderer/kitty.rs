//! Kitty graphics protocol renderer.
//!
//! Two things about this protocol matter more than the protocol itself.
//!
//! **Animation is driven from here.** The protocol's own animation support
//! (`a=f` frame transmission, `a=a` playback) is not universally implemented:
//! Ghostty 1.3.1 answers `OK` to `a=t`/`a=p`/`a=d` but discards `a=f` and `a=a`
//! without even an error reply. So every GIF frame is uploaded as its own still
//! image and the placement is swapped each tick — two short escape sequences
//! per pet per frame, and it works on every terminal that implements the base
//! protocol, kitty included.
//!
//! **Placement differs inside a multiplexer.** Natively we position the cursor
//! and place the image there: the sprite floats above the text, so erasing it
//! is just withdrawing the placement and whatever you were reading underneath
//! is untouched. Under tmux that breaks down — tmux defers syncing the real
//! terminal's cursor, so by the time our passed-through placement reaches the
//! terminal the cursor is wherever tmux last painted, and every pet lands in
//! the same wrong spot. There we use Kitty's Unicode placeholders instead: the
//! position is carried by ordinary text cells that tmux itself lays out, so it
//! cannot drift. The cost is that those cells overwrite the pane's text.

use std::collections::{HashMap, HashSet};
use std::io::Write;

use anyhow::Result;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use image::{imageops, RgbaImage};

use crate::renderer::tmux;
use crate::sprite::gif::DecodedFrame;

const CHUNK_SIZE: usize = 4096;
/// Sprites are uploaded at their native 48×48; the cell footprint below does
/// the scaling.
const TARGET_PX: u32 = 48;
/// Cell footprint of one sprite. The terminal scales the image to fit, so this
/// is what decides how big a Pokemon looks and how much room it has to walk.
pub const SPRITE_COLS: u16 = 6;
pub const SPRITE_ROWS: u16 = 3;
/// Frames per animation that fit in an image id (4 bits). Real sprites are 2–8.
pub const MAX_FRAMES: usize = 16;

/// The Unicode placeholder character and the combining marks that tell the
/// terminal which row/column of the image a given cell shows. Only
/// `SPRITE_COLS` of them are ever needed.
const PLACEHOLDER: char = '\u{10EEEE}';
const DIACRITICS: [char; 8] = [
    '\u{0305}', '\u{030D}', '\u{030E}', '\u{0310}', '\u{0312}', '\u{033D}', '\u{033E}', '\u{033F}',
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Cursor-positioned placements. Sprites float above the text.
    Direct,
    /// Placeholder cells positioned by the multiplexer. Overwrites text.
    Placeholder,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Placed {
    image_id: u32,
    col: u16,
    row: u16,
}

pub struct KittyRenderer {
    mode: Mode,
    /// Wrap graphics commands in tmux's DCS passthrough.
    wrap: bool,
    uploaded: HashSet<u32>,
    /// placement id → what is currently on screen for that placement
    placed: HashMap<u32, Placed>,
    seq: Vec<u8>,
    cells: String,
}

impl KittyRenderer {
    /// Pick the placement strategy from the environment.
    pub fn new() -> Self {
        let in_tmux = tmux::inside_tmux();
        Self::with_mode(
            if in_tmux { Mode::Placeholder } else { Mode::Direct },
            in_tmux,
        )
    }

    pub fn with_mode(mode: Mode, wrap: bool) -> Self {
        debug_assert!(SPRITE_COLS as usize <= DIACRITICS.len());
        debug_assert!(SPRITE_ROWS as usize <= DIACRITICS.len());
        Self {
            mode,
            wrap,
            uploaded: HashSet::new(),
            placed: HashMap::new(),
            seq: Vec::with_capacity(CHUNK_SIZE + 64),
            cells: String::with_capacity(64),
        }
    }

    /// Transmit one frame as image `image_id` (RGBA, direct payload). No-op if
    /// that id is already in the terminal's image store.
    pub fn upload(
        &mut self,
        image_id: u32,
        frame: &DecodedFrame,
        flip: bool,
        out: &mut impl Write,
    ) -> Result<()> {
        if self.uploaded.contains(&image_id) {
            return Ok(());
        }

        let img = prepare_frame(&frame.pixels, flip);
        let (w, h) = (img.width(), img.height());
        let encoded = B64.encode(img.as_raw());
        let bytes = encoded.as_bytes();
        let last = bytes.len().div_ceil(CHUNK_SIZE).saturating_sub(1);

        for (i, chunk) in bytes.chunks(CHUNK_SIZE).enumerate() {
            let more = u8::from(i < last);
            if i == 0 {
                self.gfx(
                    out,
                    &format!("a=t,f=32,i={image_id},s={w},v={h},q=2,m={more}"),
                    chunk,
                )?;
            } else {
                self.gfx(out, &format!("m={more}"), chunk)?;
            }
        }

        // Placeholder cells need a virtual placement to refer to.
        if self.mode == Mode::Placeholder {
            self.gfx(
                out,
                &format!(
                    "a=p,U=1,i={image_id},c={SPRITE_COLS},r={SPRITE_ROWS},q=2"
                ),
                &[],
            )?;
        }

        self.uploaded.insert(image_id);
        Ok(())
    }

    /// Show `image_id` at (col, row) for `placement`, replacing whatever that
    /// placement was showing.
    pub fn place(
        &mut self,
        placement: u32,
        image_id: u32,
        col: u16,
        row: u16,
        out: &mut impl Write,
    ) -> Result<()> {
        let target = Placed { image_id, col, row };
        let prev = self.placed.get(&placement).copied();
        if prev == Some(target) {
            return Ok(());
        }

        match self.mode {
            Mode::Direct => {
                // Reusing a placement id with a different image would leave the
                // old one on screen, so retire it first.
                if let Some(prev) = prev.filter(|p| p.image_id != image_id) {
                    self.delete_placement(out, prev.image_id, placement)?;
                }
                // Plain CUP: tmux, if any, must see this itself.
                write!(out, "\x1b[{};{}H", row + 1, col + 1)?;
                self.gfx(
                    out,
                    &format!(
                        "a=p,i={image_id},p={placement},c={SPRITE_COLS},r={SPRITE_ROWS},C=1,q=2"
                    ),
                    &[],
                )?;
            }
            Mode::Placeholder => {
                if let Some(prev) = prev.filter(|p| (p.col, p.row) != (col, row)) {
                    blank_region(out, prev.col, prev.row)?;
                }
                self.write_placeholder_cells(out, image_id, col, row)?;
            }
        }

        self.placed.insert(placement, target);
        Ok(())
    }

    /// Remove one pet from the screen without touching the others.
    pub fn clear(&mut self, placement: u32, out: &mut impl Write) -> Result<()> {
        let Some(prev) = self.placed.remove(&placement) else {
            return Ok(());
        };
        match self.mode {
            Mode::Direct => self.delete_placement(out, prev.image_id, placement)?,
            Mode::Placeholder => blank_region(out, prev.col, prev.row)?,
        }
        Ok(())
    }

    /// Remove every placement we made. Other programs' images are left alone —
    /// `d=a` would delete theirs too.
    pub fn clear_all(&mut self, out: &mut impl Write) -> Result<()> {
        for placement in self.placed.keys().copied().collect::<Vec<_>>() {
            self.clear(placement, out)?;
        }
        Ok(())
    }

    /// Drop our image data from the terminal on shutdown (uppercase `I`
    /// deletes the image and its placements, still scoped to our own ids).
    pub fn delete_ours(&mut self, out: &mut impl Write) -> Result<()> {
        self.clear_all(out)?;
        for image_id in std::mem::take(&mut self.uploaded) {
            self.gfx(out, &format!("a=d,d=I,i={image_id},q=2"), &[])?;
        }
        Ok(())
    }

    /// Terminals may drop their image store on resize; forget what we think is
    /// uploaded and placed so the next frame re-transmits.
    pub fn on_resize(&mut self) {
        self.uploaded.clear();
        self.placed.clear();
    }

    /// One row of cells per sprite row: the foreground colour carries the image
    /// id, the combining marks carry the cell's position inside the image.
    fn write_placeholder_cells(
        &mut self,
        out: &mut impl Write,
        image_id: u32,
        col: u16,
        row: u16,
    ) -> Result<()> {
        let (r, g, b) = (
            (image_id >> 16) & 0xFF,
            (image_id >> 8) & 0xFF,
            image_id & 0xFF,
        );
        for y in 0..SPRITE_ROWS {
            self.cells.clear();
            for x in 0..SPRITE_COLS {
                self.cells.push(PLACEHOLDER);
                self.cells.push(DIACRITICS[y as usize]);
                self.cells.push(DIACRITICS[x as usize]);
            }
            write!(
                out,
                "\x1b[{};{}H\x1b[38;2;{};{};{}m{}\x1b[39m",
                row + y + 1,
                col + 1,
                r,
                g,
                b,
                self.cells
            )?;
        }
        Ok(())
    }

    fn delete_placement(
        &mut self,
        out: &mut impl Write,
        image_id: u32,
        placement: u32,
    ) -> Result<()> {
        self.gfx(out, &format!("a=d,d=i,i={image_id},p={placement},q=2"), &[])
    }

    fn gfx(&mut self, out: &mut impl Write, payload: &str, data: &[u8]) -> Result<()> {
        self.seq.clear();
        self.seq.extend_from_slice(b"\x1b_G");
        self.seq.extend_from_slice(payload.as_bytes());
        self.seq.push(b';');
        self.seq.extend_from_slice(data);
        self.seq.extend_from_slice(b"\x1b\\");
        tmux::write_escaped(out, &self.seq, self.wrap)
    }
}

impl Default for KittyRenderer {
    fn default() -> Self {
        Self::new()
    }
}

/// Overwrite a sprite's cell footprint with spaces (placeholder mode only —
/// there is no placement to withdraw, the cells *are* the placement).
fn blank_region(out: &mut impl Write, col: u16, row: u16) -> Result<()> {
    for y in 0..SPRITE_ROWS {
        write!(out, "\x1b[{};{}H", row + y + 1, col + 1)?;
        for _ in 0..SPRITE_COLS {
            out.write_all(b" ")?;
        }
    }
    Ok(())
}

fn prepare_frame(img: &RgbaImage, flip: bool) -> RgbaImage {
    let scaled = if img.width() == TARGET_PX && img.height() == TARGET_PX {
        img.clone()
    } else {
        imageops::resize(img, TARGET_PX, TARGET_PX, imageops::FilterType::Nearest)
    };
    if flip {
        imageops::flip_horizontal(&scaled)
    } else {
        scaled
    }
}

/// Stable image id per (species, shiny, walk, flip, frame). Always >= 1, since
/// 0 is not a valid Kitty image id.
///
/// Layout: species 9 bits | shiny | walk | flip | frame 4 bits. Staying under
/// 2^16 also keeps the id's high byte zero, which is what lets placeholder mode
/// encode it in a 24-bit foreground colour without a third diacritic.
pub fn image_id(species_id: u16, shiny: bool, is_walk: bool, flip: bool, frame: usize) -> u32 {
    let mut v = u32::from(species_id) & 0x1FF;
    v = (v << 1) | u32::from(shiny);
    v = (v << 1) | u32::from(is_walk);
    v = (v << 1) | u32::from(flip);
    v = (v << 4) | (frame as u32 & 0xF);
    v + 1
}
