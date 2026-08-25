//! Kitty graphics protocol renderer.
//!
//! Four things about this protocol shape the code more than the protocol does.
//!
//! **Animation is driven from here.** The protocol's own animation (`a=f` frame
//! transmission, `a=a` playback) is not universally implemented — Ghostty 1.3.1
//! answers `OK` to `a=t`/`a=p`/`a=d` but discards `a=f` and `a=a` without even
//! an error. Uploading each frame as its own still image is also what lets the
//! walk cycle advance with distance walked rather than on a clock.
//!
//! **Scaling has to be ours, and integral.** These sprites are 32×32 (some
//! 64×64) pixel art. Resizing them to some intermediate size and then letting
//! the terminal fit that into a cell box resamples twice, neither time by a
//! whole number, which is what turns crisp pixel art into mush. Instead each
//! frame is scaled by an integer factor with nearest-neighbour and placed
//! *without* `c`/`r`, so the terminal draws it at exactly one image pixel per
//! screen pixel.
//!
//! **Placement ids are per-image.** Re-placing over a placement id only
//! replaces it when the image id is unchanged (verified against Ghostty), so a
//! frame swap has to retire the old placement explicitly.
//!
//! **The image store is volatile.** Clearing the screen destroys uploaded
//! images — a subsequent placement answers `ENOENT: image not found`. Since we
//! cannot safely read replies from a background process, every frame re-sends
//! one image on rotation, so a wiped terminal repopulates within about a second.

use std::collections::{HashMap, HashSet};
use std::io::Write;

use anyhow::Result;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use image::{codecs::png::PngEncoder, imageops, ExtendedColorType, ImageEncoder, RgbaImage};

use crate::renderer::tmux;
use crate::sprite::gif::DecodedFrame;

const CHUNK_SIZE: usize = 4096;
/// Frames per animation that fit in an image id (4 bits). Real sprites are 2–8.
pub const MAX_FRAMES: usize = 16;

/// The Unicode placeholder character and the combining marks that tell the
/// terminal which row/column of the image a given cell shows. One mark per
/// sprite row and column, so this bounds the configurable sprite size.
const PLACEHOLDER: char = '\u{10EEEE}';
const DIACRITICS: [char; 40] = [
    '\u{0305}', '\u{030d}', '\u{030e}', '\u{0310}', '\u{0312}', '\u{033d}', '\u{033e}', '\u{033f}',
    '\u{0346}', '\u{034a}', '\u{034b}', '\u{034c}', '\u{0350}', '\u{0351}', '\u{0352}', '\u{0357}',
    '\u{035b}', '\u{0363}', '\u{0364}', '\u{0365}', '\u{0366}', '\u{0367}', '\u{0368}', '\u{0369}',
    '\u{036a}', '\u{036b}', '\u{036c}', '\u{036d}', '\u{036e}', '\u{036f}', '\u{0483}', '\u{0484}',
    '\u{0485}', '\u{0486}', '\u{0487}', '\u{0592}', '\u{0593}', '\u{0594}', '\u{0595}', '\u{0597}',
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Cursor-positioned placements. Sprites float above the text and can sit at
    /// sub-cell pixel offsets.
    Direct,
    /// Placeholder cells positioned by the multiplexer. Overwrites text, and
    /// positions are whole cells only.
    Placeholder,
}

/// Where and how big to draw one sprite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub image_id: u32,
    /// Cell footprint, needed by placeholder mode and for erasing.
    pub cols: u16,
    pub rows: u16,
    pub col: u16,
    pub row: u16,
    /// Sub-cell offset in pixels, for motion finer than a character cell.
    pub x_px: u16,
    pub y_px: u16,
}

pub struct KittyRenderer {
    mode: Mode,
    /// Wrap graphics commands in tmux's DCS passthrough.
    wrap: bool,
    /// Attach pixel data to every placement. Set while another program owns the
    /// terminal: full-screen apps clear the screen or switch to the alternate
    /// screen, Ghostty frees our image data when they do, and a background
    /// process cannot read the `ENOENT` that every later placement earns.
    armored: bool,
    /// Pixel size of one cell, for sub-cell offsets.
    cell: (u16, u16),
    /// image id → encoded PNG, kept so lost uploads can be resent.
    images: HashMap<u32, Vec<u8>>,
    /// Rotation order for the periodic re-upload.
    rotation: Vec<u32>,
    next_refresh: usize,
    /// Image ids the terminal should currently know about.
    uploaded: HashSet<u32>,
    /// placement id → what is currently on screen for it.
    placed: HashMap<u32, Placement>,
    seq: Vec<u8>,
    cells: String,
    /// What we asked the terminal to do, for `POKEPET_DEBUG` accounting. Bytes
    /// per second is the number that matters: image data dwarfs everything else.
    traffic: Traffic,
}

/// Escape-stream accounting. Placements are cheap, transmits are not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Traffic {
    pub placements: u32,
    pub deletes: u32,
    pub transmits: u32,
    pub bytes: u64,
}

impl KittyRenderer {
    /// Pick the placement strategy from the environment.
    pub fn new(cell: (u16, u16)) -> Self {
        let in_tmux = tmux::inside_tmux();
        Self::with_mode(
            if in_tmux { Mode::Placeholder } else { Mode::Direct },
            in_tmux,
            cell,
        )
    }

    pub fn with_mode(mode: Mode, wrap: bool, cell: (u16, u16)) -> Self {
        Self {
            mode,
            wrap,
            armored: false,
            cell: (cell.0.max(1), cell.1.max(1)),
            images: HashMap::new(),
            rotation: Vec::new(),
            next_refresh: 0,
            uploaded: HashSet::new(),
            placed: HashMap::new(),
            seq: Vec::with_capacity(CHUNK_SIZE + 64),
            cells: String::with_capacity(64),
            traffic: Traffic::default(),
        }
    }

    /// Escape traffic since the last call, then reset.
    pub fn take_traffic(&mut self) -> Traffic {
        std::mem::take(&mut self.traffic)
    }

    /// While another program owns the terminal, every frame carries its own
    /// pixels rather than trusting the terminal to still hold them.
    pub fn set_armored(&mut self, on: bool) {
        self.armored = on;
    }

    /// Re-send every image we own, in one burst. Used when the terminal is
    /// handed back to the shell: whatever was running may have cleared the
    /// screen on its way out. Placements are dropped by the re-transmit, so the
    /// caller must re-place its sprites in the same frame.
    pub fn rearm_all(&mut self, out: &mut impl Write) -> Result<()> {
        for image_id in self.rotation.clone() {
            if let Some(png) = self.images.get(&image_id).cloned() {
                self.chunked(&format!("a=t,f=100,i={image_id},q=2"), &png, out)?;
            }
        }
        Ok(())
    }

    /// Prepare and transmit one frame, scaled by `scale` with nearest-neighbour
    /// so the pixel art stays exact. Returns the cell footprint the result
    /// occupies. No-op beyond the footprint if the frame is already uploaded.
    pub fn upload(
        &mut self,
        image_id: u32,
        frame: &DecodedFrame,
        flip: bool,
        scale: u32,
        out: &mut impl Write,
    ) -> Result<(u16, u16)> {
        let footprint = self.footprint_of(&frame.pixels, scale);
        if self.uploaded.contains(&image_id) {
            return Ok(footprint);
        }

        let png = encode_png(&prepare_frame(&frame.pixels, flip, scale))?;
        self.transmit(image_id, &png, out)?;
        if self.images.insert(image_id, png).is_none() {
            self.rotation.push(image_id);
        }
        Ok(footprint)
    }

    /// Show `placement`, replacing whatever it was showing. Always re-emitted,
    /// even when nothing moved: the terminal may have scrolled our placement
    /// away or dropped it entirely since the last frame.
    ///
    /// Nothing is ever withdrawn before the replacement is on screen. Deleting
    /// first leaves a moment with no sprite, and the terminal is free to
    /// composite a frame in that window — which is exactly what a flash is.
    ///
    /// Armored, the pixels ride along with the placement, so a terminal that
    /// has forgotten this image draws it anyway instead of ignoring us.
    pub fn place(&mut self, id: u32, target: Placement, out: &mut impl Write) -> Result<()> {
        let prev = self.placed.get(&id).copied();

        match self.mode {
            Mode::Direct => {
                write!(out, "\x1b[{};{}H", target.row + 1, target.col + 1)?;
                let (x, y) = (
                    target.x_px.min(self.cell.0.saturating_sub(1)),
                    target.y_px.min(self.cell.1.saturating_sub(1)),
                );
                // No c/r: the image is drawn at its natural pixel size, so the
                // terminal never resamples it.
                let keys = format!("i={},p={id},X={x},Y={y},C=1,q=2", target.image_id);
                match self.armoured_png(target.image_id) {
                    // `a=T` transmits and displays in one command. Re-sending
                    // data does drop that image's own placements, but inside a
                    // single command there is no rendered frame for the gap to
                    // land in.
                    Some(png) => self.chunked(&format!("a=T,f=100,{keys}"), &png, out)?,
                    None => self.gfx(out, &format!("a=p,{keys}"), &[])?,
                }
                // A placement id belongs to its image, so the previous frame's
                // placement is a separate object and has to be retired — after
                // the new one is up, so the two overlap rather than gap.
                if let Some(prev) = prev.filter(|p| p.image_id != target.image_id) {
                    self.delete_placement(out, prev.image_id, id)?;
                }
            }
            Mode::Placeholder => {
                // Cells are the placement here, so write the new ones first and
                // then blank only what the new footprint does not already cover.
                if let Some(png) = self.armoured_png(target.image_id) {
                    let keys = format!("a=t,f=100,i={},q=2", target.image_id);
                    self.chunked(&keys, &png, out)?;
                }
                self.write_placeholder_cells(out, target)?;
                if let Some(prev) = prev.filter(|p| (p.col, p.row) != (target.col, target.row)) {
                    self.blank_outside(out, prev, target)?;
                }
            }
        }

        self.placed.insert(id, target);
        Ok(())
    }

    /// This frame's pixels, when armored and we still hold them.
    fn armoured_png(&self, image_id: u32) -> Option<Vec<u8>> {
        self.armored.then(|| self.images.get(&image_id).cloned())?
    }

    /// Re-send one image, cycling through them. Cheap insurance against a
    /// terminal that dropped its image store when the screen was cleared.
    ///
    /// Images with a live placement are passed over where possible: replacing
    /// the data under a placement that is on screen makes the terminal drop it
    /// for a moment. An animating pet leaves the screen on its own as its frames
    /// cycle, so this costs nothing — but a pet whose sprite has a single frame
    /// never does, and skipping it forever would leave it permanently invisible
    /// after a `clear`. So if every image is live, one is refreshed anyway.
    pub fn refresh_next(&mut self, out: &mut impl Write) -> Result<()> {
        if self.armored {
            return Ok(()); // every frame already carries its own pixels
        }
        let mut fallback = None;
        for _ in 0..self.rotation.len() {
            let idx = self.next_refresh % self.rotation.len();
            self.next_refresh = idx + 1;
            let image_id = self.rotation[idx];
            if self.placed.values().any(|p| p.image_id == image_id) {
                fallback = fallback.or(Some(image_id));
                continue;
            }
            return self.resend(image_id, out);
        }
        match fallback {
            Some(image_id) => self.resend(image_id, out),
            None => Ok(()),
        }
    }

    fn resend(&mut self, image_id: u32, out: &mut impl Write) -> Result<()> {
        if let Some(png) = self.images.get(&image_id).cloned() {
            self.transmit(image_id, &png, out)?;
        }
        Ok(())
    }

    /// Remove one pet from the screen without touching the others.
    pub fn clear(&mut self, id: u32, out: &mut impl Write) -> Result<()> {
        let Some(prev) = self.placed.remove(&id) else {
            return Ok(());
        };
        match self.mode {
            Mode::Direct => self.delete_placement(out, prev.image_id, id)?,
            Mode::Placeholder => self.blank_region(out, prev)?,
        }
        Ok(())
    }

    /// Remove every placement we made. Other programs' images are left alone —
    /// `d=a` would delete theirs too.
    pub fn clear_all(&mut self, out: &mut impl Write) -> Result<()> {
        for id in self.placed.keys().copied().collect::<Vec<_>>() {
            self.clear(id, out)?;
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
        self.images.clear();
        self.rotation.clear();
        Ok(())
    }

    /// Cell size changes with the font or the display; everything uploaded was
    /// scaled for the old one, so start over.
    pub fn on_resize(&mut self, cell: (u16, u16)) {
        self.cell = (cell.0.max(1), cell.1.max(1));
        self.uploaded.clear();
        self.images.clear();
        self.rotation.clear();
        self.next_refresh = 0;
        self.placed.clear();
    }

    /// Largest whole-number scale at which `native` fits a `cols`-wide cell box.
    /// Whole numbers only: a 1.5× nearest-neighbour resize duplicates every
    /// other row of pixels and visibly deforms the sprite.
    pub fn integer_scale(&self, native: (u32, u32), cols: u16) -> u32 {
        let box_w = u32::from(cols) * u32::from(self.cell.0);
        let box_h = box_w; // sprites are square; keep them square on screen
        let by_w = box_w / native.0.max(1);
        let by_h = box_h / native.1.max(1);
        by_w.min(by_h).max(1)
    }

    fn footprint_of(&self, img: &RgbaImage, scale: u32) -> (u16, u16) {
        let (w, h) = (img.width() * scale, img.height() * scale);
        let cols = div_ceil(w, u32::from(self.cell.0)).min(u32::from(DIACRITICS.len() as u16));
        let rows = div_ceil(h, u32::from(self.cell.1)).min(u32::from(DIACRITICS.len() as u16));
        (cols.max(1) as u16, rows.max(1) as u16)
    }

    fn transmit(&mut self, image_id: u32, png: &[u8], out: &mut impl Write) -> Result<()> {
        self.chunked(&format!("a=t,f=100,i={image_id},q=2"), png, out)?;

        // Placeholder cells refer to a virtual placement, which the transmit
        // above just invalidated.
        if self.mode == Mode::Placeholder {
            if let Some(p) = self.placed.values().find(|p| p.image_id == image_id).copied() {
                self.gfx(
                    out,
                    &format!("a=p,U=1,i={image_id},c={},r={},q=2", p.cols, p.rows),
                    &[],
                )?;
            }
        }

        self.uploaded.insert(image_id);
        Ok(())
    }

    /// One graphics command carrying `png`, split into protocol-sized chunks.
    /// `keys` describe the whole command and ride on the first chunk; the
    /// terminal acts on the command when the last chunk arrives.
    fn chunked(&mut self, keys: &str, png: &[u8], out: &mut impl Write) -> Result<()> {
        let encoded = B64.encode(png);
        let bytes = encoded.as_bytes();
        let last = bytes.len().div_ceil(CHUNK_SIZE).saturating_sub(1);

        for (i, chunk) in bytes.chunks(CHUNK_SIZE).enumerate() {
            let more = u8::from(i < last);
            if i == 0 {
                self.gfx(out, &format!("{keys},m={more}"), chunk)?;
            } else {
                self.gfx(out, &format!("m={more}"), chunk)?;
            }
        }
        Ok(())
    }

    /// One row of cells per sprite row: the foreground colour carries the image
    /// id, the combining marks carry the cell's position inside the image.
    fn write_placeholder_cells(&mut self, out: &mut impl Write, p: Placement) -> Result<()> {
        // Placeholder cells need a virtual placement of the right size first.
        self.gfx(
            out,
            &format!(
                "a=p,U=1,i={},c={},r={},q=2",
                p.image_id, p.cols, p.rows
            ),
            &[],
        )?;

        let (r, g, b) = (
            (p.image_id >> 16) & 0xFF,
            (p.image_id >> 8) & 0xFF,
            p.image_id & 0xFF,
        );
        for y in 0..p.rows.min(DIACRITICS.len() as u16) {
            self.cells.clear();
            for x in 0..p.cols.min(DIACRITICS.len() as u16) {
                self.cells.push(PLACEHOLDER);
                self.cells.push(DIACRITICS[y as usize]);
                self.cells.push(DIACRITICS[x as usize]);
            }
            write!(
                out,
                "\x1b[{};{}H\x1b[38;2;{};{};{}m{}\x1b[39m",
                p.row + y + 1,
                p.col + 1,
                r,
                g,
                b,
                self.cells
            )?;
        }
        Ok(())
    }

    /// Overwrite a sprite's cell footprint with spaces (placeholder mode only —
    /// there is no placement to withdraw, the cells *are* the placement).
    fn blank_region(&self, out: &mut impl Write, p: Placement) -> Result<()> {
        for y in 0..p.rows {
            write!(out, "\x1b[{};{}H", p.row + y + 1, p.col + 1)?;
            for _ in 0..p.cols {
                out.write_all(b" ")?;
            }
        }
        Ok(())
    }

    /// Blank the part of `prev` that `keep` does not cover. Cells shared by both
    /// footprints are left untouched: overwriting them with spaces and then
    /// re-drawing is what makes a moving sprite flicker under tmux.
    fn blank_outside(&self, out: &mut impl Write, prev: Placement, keep: Placement) -> Result<()> {
        let span = |start: u16, len: u16| (start, start.saturating_add(len));
        let (keep_c0, keep_c1) = span(keep.col, keep.cols);
        let (keep_r0, keep_r1) = span(keep.row, keep.rows);

        for y in 0..prev.rows {
            let row = prev.row + y;
            let covered_row = row >= keep_r0 && row < keep_r1;
            // Columns of this row that the new footprint does not occupy.
            let mut runs: [(u16, u16); 2] = [(prev.col, prev.col + prev.cols), (0, 0)];
            if covered_row {
                let (p0, p1) = (prev.col, prev.col + prev.cols);
                runs = [
                    (p0, p1.min(keep_c0).max(p0)),
                    (p0.max(keep_c1), p1.max(p0.max(keep_c1))),
                ];
            }
            for (c0, c1) in runs {
                if c1 <= c0 {
                    continue;
                }
                write!(out, "\x1b[{};{}H", row + 1, c0 + 1)?;
                for _ in c0..c1 {
                    out.write_all(b" ")?;
                }
            }
        }
        Ok(())
    }

    fn delete_placement(&mut self, out: &mut impl Write, image_id: u32, id: u32) -> Result<()> {
        self.gfx(out, &format!("a=d,d=i,i={image_id},p={id},q=2"), &[])
    }

    fn gfx(&mut self, out: &mut impl Write, payload: &str, data: &[u8]) -> Result<()> {
        self.seq.clear();
        self.seq.extend_from_slice(b"\x1b_G");
        self.seq.extend_from_slice(payload.as_bytes());
        self.seq.push(b';');
        self.seq.extend_from_slice(data);
        self.seq.extend_from_slice(b"\x1b\\");

        // Every graphics command goes through here, so this is the one honest
        // place to account for them.
        self.traffic.bytes += self.seq.len() as u64;
        if payload.starts_with("a=p") {
            self.traffic.placements += 1;
        } else if payload.starts_with("a=d") {
            self.traffic.deletes += 1;
        } else if payload.starts_with("a=t") {
            self.traffic.transmits += 1;
        } else if payload.starts_with("a=T") {
            // Transmit and display: one command doing both jobs, counted as
            // both so the traffic line stays honest about what it cost.
            self.traffic.transmits += 1;
            self.traffic.placements += 1;
        }

        tmux::write_escaped(out, &self.seq, self.wrap)
    }
}

fn div_ceil(a: u32, b: u32) -> u32 {
    if b == 0 {
        1
    } else {
        a.div_ceil(b)
    }
}

fn prepare_frame(img: &RgbaImage, flip: bool, scale: u32) -> RgbaImage {
    let flipped = if flip {
        imageops::flip_horizontal(img)
    } else {
        img.clone()
    };
    if scale <= 1 {
        return flipped;
    }
    imageops::resize(
        &flipped,
        img.width() * scale,
        img.height() * scale,
        imageops::FilterType::Nearest,
    )
}

fn encode_png(img: &RgbaImage) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(img.as_raw().len() / 4);
    PngEncoder::new(&mut out).write_image(
        img.as_raw(),
        img.width(),
        img.height(),
        ExtendedColorType::Rgba8,
    )?;
    Ok(out)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(px: u32) -> DecodedFrame {
        DecodedFrame {
            pixels: RgbaImage::from_pixel(px, px, image::Rgba([255, 200, 0, 255])),
            delay_ms: 125,
        }
    }

    fn at(image_id: u32, col: u16, row: u16) -> Placement {
        Placement {
            image_id,
            cols: 3,
            rows: 3,
            col,
            row,
            x_px: 0,
            y_px: 0,
        }
    }

    fn direct() -> KittyRenderer {
        KittyRenderer::with_mode(Mode::Direct, false, (10, 20))
    }

    /// The flash we chased: a placement that is withdrawn and re-made every
    /// frame leaves a gap the terminal can composite. Re-placing must be the
    /// whole operation.
    #[test]
    fn moving_a_sprite_never_withdraws_its_placement() {
        let mut k = direct();
        let mut out = Vec::new();
        k.place(1, at(7, 0, 0), &mut out).unwrap();

        let mut moved = Vec::new();
        k.place(1, at(7, 1, 0), &mut moved).unwrap();

        let s = String::from_utf8_lossy(&moved);
        assert!(!s.contains("a=d"), "steady-state frame deleted something: {s:?}");
        assert!(s.contains("a=p,i=7,p=1"), "no placement emitted: {s:?}");
    }

    /// A frame swap does need the old placement retired, since placement ids
    /// belong to their image — but only after the new frame is up.
    #[test]
    fn a_frame_swap_places_before_it_deletes() {
        let mut k = direct();
        let mut out = Vec::new();
        k.place(1, at(7, 0, 0), &mut out).unwrap();

        let mut swap = Vec::new();
        k.place(1, at(8, 0, 0), &mut swap).unwrap();
        let s = String::from_utf8_lossy(&swap);

        let place = s.find("a=p,i=8").expect("new frame not placed");
        let delete = s.find("a=d,d=i,i=7").expect("old frame not retired");
        assert!(
            place < delete,
            "old frame retired before the new one was up: {s:?}"
        );
    }

    /// Re-sending image data under a live placement makes the terminal drop it,
    /// so the refresh rotation has to step over anything on screen.
    #[test]
    fn the_refresh_rotation_skips_images_that_are_on_screen() {
        let mut k = direct();
        let mut sink = Vec::new();
        k.upload(7, &frame(4), false, 1, &mut sink).unwrap();
        k.upload(8, &frame(4), false, 1, &mut sink).unwrap();
        k.place(1, at(7, 0, 0), &mut sink).unwrap();

        // Whatever the rotation cursor is, the live image is never re-sent.
        for _ in 0..4 {
            let mut out = Vec::new();
            k.refresh_next(&mut out).unwrap();
            let s = String::from_utf8_lossy(&out);
            assert!(
                !s.contains("a=t,f=100,i=7"),
                "re-sent data for the image that is on screen: {s:?}"
            );
        }
    }

    #[test]
    fn the_refresh_rotation_still_refreshes_idle_images() {
        let mut k = direct();
        let mut sink = Vec::new();
        k.upload(7, &frame(4), false, 1, &mut sink).unwrap();
        k.upload(8, &frame(4), false, 1, &mut sink).unwrap();
        k.place(1, at(7, 0, 0), &mut sink).unwrap();

        let mut out = Vec::new();
        k.refresh_next(&mut out).unwrap();
        assert!(
            String::from_utf8_lossy(&out).contains("a=t,f=100,i=8"),
            "the idle image was never refreshed"
        );
    }

    /// Under tmux the cells *are* the placement, so blanking a cell the sprite
    /// still occupies and re-writing it is a flicker. Only vacated cells go.
    #[test]
    fn placeholder_blanks_only_the_cells_the_sprite_left() {
        let mut k = KittyRenderer::with_mode(Mode::Placeholder, false, (10, 20));
        let mut out = Vec::new();
        k.place(1, at(7, 10, 5), &mut out).unwrap();

        let mut moved = Vec::new();
        k.place(1, at(7, 11, 5), &mut moved).unwrap();
        let s = String::from_utf8_lossy(&moved);

        // Three rows vacate exactly one column: the old leftmost, at col 10.
        assert_eq!(s.matches(' ').count(), 3, "blanked more than the vacated column: {s:?}");
        assert!(s.contains("\x1b[6;11H"), "vacated column not addressed: {s:?}");
        let cells = s.find('\u{10EEEE}').expect("no placeholder cells written");
        let blank = s.find("\x1b[6;11H ").expect("no blanking");
        assert!(cells < blank, "blanked before drawing the replacement: {s:?}");
    }

    /// A sprite that has not moved must not be blanked at all.
    #[test]
    fn placeholder_leaves_a_still_sprite_alone() {
        let mut k = KittyRenderer::with_mode(Mode::Placeholder, false, (10, 20));
        let mut out = Vec::new();
        k.place(1, at(7, 10, 5), &mut out).unwrap();

        let mut again = Vec::new();
        k.place(1, at(7, 10, 5), &mut again).unwrap();
        assert_eq!(
            String::from_utf8_lossy(&again).matches(' ').count(),
            0,
            "a still sprite was partly blanked"
        );
    }

    /// A pet whose sprite is a single frame never leaves the screen, so the
    /// rotation must still heal it — otherwise a `clear` would erase it for good.
    #[test]
    fn a_single_frame_pet_is_refreshed_even_though_it_is_live() {
        let mut k = direct();
        let mut sink = Vec::new();
        k.upload(7, &frame(4), false, 1, &mut sink).unwrap();
        k.place(1, at(7, 0, 0), &mut sink).unwrap();

        let mut out = Vec::new();
        k.refresh_next(&mut out).unwrap();
        assert!(
            String::from_utf8_lossy(&out).contains("a=t,f=100,i=7"),
            "the only image was never refreshed, so a clear would be permanent"
        );
    }

    /// The reason armor exists: a full-screen app clears the screen, Ghostty
    /// frees the image data, and a plain placement afterwards draws nothing at
    /// all. Sending the pixels with the placement cannot fail that way.
    #[test]
    fn armored_frames_carry_their_own_pixels() {
        let mut k = direct();
        let mut sink = Vec::new();
        k.upload(7, &frame(4), false, 1, &mut sink).unwrap();
        k.set_armored(true);

        let mut out = Vec::new();
        k.place(1, at(7, 0, 0), &mut out).unwrap();
        let s = String::from_utf8_lossy(&out);

        assert!(s.contains("a=T,f=100,i=7,p=1"), "not a transmit-and-display: {s:?}");
        assert!(!s.contains("a=p,i=7"), "still sent a bare placement: {s:?}");
    }

    /// Armor must not undo the ordering that killed the original flash.
    #[test]
    fn armored_frame_swaps_still_place_before_deleting() {
        let mut k = direct();
        let mut sink = Vec::new();
        k.upload(7, &frame(4), false, 1, &mut sink).unwrap();
        k.upload(8, &frame(4), false, 1, &mut sink).unwrap();
        k.set_armored(true);
        k.place(1, at(7, 0, 0), &mut sink).unwrap();

        let mut swap = Vec::new();
        k.place(1, at(8, 0, 0), &mut swap).unwrap();
        let s = String::from_utf8_lossy(&swap);

        let place = s.find("a=T,f=100,i=8").expect("new frame not placed");
        let delete = s.find("a=d,d=i,i=7").expect("old frame not retired");
        assert!(place < delete, "retired the old frame before the new one: {s:?}");
    }

    /// At a prompt nothing is clearing the screen, so the pixels stay home.
    #[test]
    fn the_frugal_path_sends_no_pixels() {
        let mut k = direct();
        let mut sink = Vec::new();
        k.upload(7, &frame(4), false, 1, &mut sink).unwrap();

        let mut out = Vec::new();
        k.place(1, at(7, 0, 0), &mut out).unwrap();
        let s = String::from_utf8_lossy(&out);

        assert!(s.contains("a=p,i=7,p=1"), "no placement emitted: {s:?}");
        assert!(!s.contains("a=T"), "paid for pixels at an idle prompt: {s:?}");
    }

    /// The healing rotation is insurance against a store we cannot inspect.
    /// Armored, every frame already carries its data, so the rotation is waste.
    #[test]
    fn armor_makes_the_refresh_rotation_redundant() {
        let mut k = direct();
        let mut sink = Vec::new();
        k.upload(7, &frame(4), false, 1, &mut sink).unwrap();
        k.upload(8, &frame(4), false, 1, &mut sink).unwrap();
        k.set_armored(true);

        let mut out = Vec::new();
        k.refresh_next(&mut out).unwrap();
        assert!(out.is_empty(), "refreshed anyway while armored: {out:?}");
    }

    /// Handing the terminal back is the one moment we know something may have
    /// cleared the screen, so everything is re-sent at once rather than over a
    /// second of rotation.
    #[test]
    fn handing_the_terminal_back_re_sends_every_image() {
        let mut k = direct();
        let mut sink = Vec::new();
        k.upload(7, &frame(4), false, 1, &mut sink).unwrap();
        k.upload(8, &frame(4), false, 1, &mut sink).unwrap();

        let mut out = Vec::new();
        k.rearm_all(&mut out).unwrap();
        let s = String::from_utf8_lossy(&out);

        assert!(s.contains("a=t,f=100,i=7"), "image 7 not re-sent: {s:?}");
        assert!(s.contains("a=t,f=100,i=8"), "image 8 not re-sent: {s:?}");
    }

    /// Under tmux the cells are the placement, so armor means refreshing the
    /// data behind them — before the cells that point at it.
    #[test]
    fn armored_placeholder_cells_are_backed_by_fresh_data() {
        let mut k = KittyRenderer::with_mode(Mode::Placeholder, false, (10, 20));
        let mut sink = Vec::new();
        k.upload(7, &frame(4), false, 1, &mut sink).unwrap();
        k.set_armored(true);

        let mut out = Vec::new();
        k.place(1, at(7, 4, 2), &mut out).unwrap();
        let s = String::from_utf8_lossy(&out);

        let data = s.find("a=t,f=100,i=7").expect("cells were not re-backed by data");
        let cells = s.find('\u{10EEEE}').expect("no placeholder cells written");
        assert!(data < cells, "wrote cells before the data they point at: {s:?}");
    }
}
