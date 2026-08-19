//! Background daemon: draws all party Pokemon bouncing freely around the
//! terminal. Cursor is saved/restored on every frame so typing is unaffected.

use std::{
    fs::OpenOptions,
    io::Write,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use anyhow::Result;
use rand::{rngs::SmallRng, SeedableRng};

use crate::{
    animation::walk::Walker,
    config::{self, PetsConfig},
    renderer::{
        self,
        iterm2::{self, Iterm2Frames},
        kitty::{self, image_id, KittyRenderer},
        tmux,
        unicode::{self, RenderedFrame},
        RendererKind,
    },
    sprite::{self, gif::DecodedFrame, sheet::SpriteSheet},
    state::{party::Party, persist, pet::PetStatus},
};

const FRAME_MS: u64 = 125; // 8 fps

static RUNNING: AtomicBool = AtomicBool::new(true);

// ── Platform: TTY path ────────────────────────────────────────────────────────

#[cfg(unix)]
const TTY_PATH: &str = "/dev/tty";

/// On Windows, CONOUT$ is the direct console output handle — same role as /dev/tty.
#[cfg(windows)]
const TTY_PATH: &str = "CONOUT$";

// ── Platform: terminal size ───────────────────────────────────────────────────

/// Query the current terminal size. Uses crossterm which handles all platforms.
fn tty_size() -> (u16, u16) {
    crossterm::terminal::size().unwrap_or((80, 24))
}

// ── Per-pet state ─────────────────────────────────────────────────────────────

struct PetActor {
    species_id: u16,
    shiny: bool,
    walker: Walker,
    frame_idx: usize,
    /// Kitty placement id — one per pet, so pets erase independently.
    placement: u32,
    /// Cell footprint, needed to erase the right region.
    sprite_cols: u16,
    sprite_rows: u16,
    /// Frame counts per animation, for the frame cursor.
    idle_frames: usize,
    walk_frames: usize,
    uframes: Option<UnicodeFrames>,
    iframes: Option<Iterm2Frames>,
    prev_col: Option<u16>,
    prev_row: Option<u16>,
}

impl PetActor {
    #[allow(clippy::too_many_arguments)]
    async fn new(
        species_id: u16,
        shiny: bool,
        placement: u32,
        cols: u16,
        rows: u16,
        sprite_cols: u16,
        sprite_rows: u16,
        pets: &PetsConfig,
        rng: &mut SmallRng,
        renderer_kind: RendererKind,
        kitty: &mut KittyRenderer,
        out: &mut impl Write,
    ) -> Self {
        let sheet = sprite::load_sheet(species_id, shiny).await.ok();

        let uframes = if renderer_kind == RendererKind::Unicode {
            sheet
                .as_ref()
                .map(|s| UnicodeFrames::prerender(s, sprite_cols, sprite_rows))
        } else {
            None
        };

        let iframes = if renderer_kind == RendererKind::Iterm2 {
            sheet.as_ref().map(Iterm2Frames::prerender)
        } else {
            None
        };

        let mut idle_frames = 0;
        let mut walk_frames = 0;

        if let Some(s) = &sheet {
            idle_frames = s.idle_frames().len().min(kitty::MAX_FRAMES);
            walk_frames = s.walk_frames().len().min(kitty::MAX_FRAMES);

            // The protocol's own animation (a=f/a=a) is not implemented by
            // every terminal — Ghostty silently discards it — so each frame is
            // uploaded as a still image and swapped by `draw` instead.
            if renderer_kind == RendererKind::Kitty {
                for &is_walk in &[false, true] {
                    let frames = if is_walk { s.walk_frames() } else { s.idle_frames() };
                    for &flip in &[false, true] {
                        for (i, frame) in frames.iter().take(kitty::MAX_FRAMES).enumerate() {
                            let _ = kitty.upload(
                                image_id(s.species_id, s.shiny, is_walk, flip, i),
                                frame, flip, out,
                            );
                        }
                    }
                }
            }
        }

        // Stagger starting positions so they don't all stack up
        let walker = Walker::new(
            cols,
            rows,
            sprite_cols,
            sprite_rows,
            pets.movement,
            pets.speed,
            pets.depth,
            rng,
        );

        Self {
            species_id,
            shiny,
            walker,
            frame_idx: 0,
            placement,
            sprite_cols,
            sprite_rows,
            idle_frames,
            walk_frames,
            uframes,
            iframes,
            prev_col: None,
            prev_row: None,
        }
    }

    fn tick(&mut self, rng: &mut SmallRng) {
        self.walker.tick(rng);
        self.frame_idx = self.frame_idx.wrapping_add(1);
    }

    fn erase(&mut self, out: &mut impl Write, renderer_kind: RendererKind, kitty: &mut KittyRenderer) {
        match renderer_kind {
            // Kitty placements float above the text, so erasing is just
            // withdrawing this pet's placement — no cells are overwritten and
            // whatever you were reading underneath survives.
            RendererKind::Kitty => { let _ = kitty.clear(self.placement, out); }
            RendererKind::Unicode => {
                if let (Some(pc), Some(pr)) = (self.prev_col, self.prev_row) {
                    let _ = unicode::clear_frame_sized(
                        out, pc, pr, self.sprite_cols, self.sprite_rows,
                    );
                }
            }
            RendererKind::Iterm2 => {
                if let (Some(pc), Some(pr)) = (self.prev_col, self.prev_row) {
                    let _ = iterm2::clear_frame(out, pc, pr);
                }
            }
        }
    }

    fn draw(
        &mut self,
        out: &mut impl Write,
        renderer_kind: RendererKind,
        kitty: &mut KittyRenderer,
    ) {
        let col     = self.walker.col();
        let row     = self.walker.row();
        let is_walk = self.walker.is_walking();
        let flip    = self.walker.facing_left();

        match renderer_kind {
            RendererKind::Unicode => {
                if let Some(uf) = &self.uframes {
                    let _ = unicode::draw_frame(
                        out, uf.get(is_walk, flip, self.frame_idx), col, row,
                    );
                }
            }
            RendererKind::Iterm2 => {
                if let Some(iframes) = &self.iframes {
                    let encoded = iframes.get(is_walk, flip, self.frame_idx);
                    let _ = iterm2::draw_frame(out, encoded, col, row);
                }
            }
            RendererKind::Kitty => {
                let n = if is_walk { self.walk_frames } else { self.idle_frames };
                if n > 0 {
                    let id = image_id(
                        self.species_id, self.shiny, is_walk, flip, self.frame_idx % n,
                    );
                    let _ = kitty.place(self.placement, id, col, row, out);
                }
            }
        }

        self.prev_col = Some(col);
        self.prev_row = Some(row);
    }
}

// ── Entry point ───────────────────────────────────────────────────────────────

pub async fn run(renderer_kind: RendererKind) -> Result<()> {
    // Cross-platform signal/Ctrl-C handler
    ctrlc::set_handler(|| {
        RUNNING.store(false, Ordering::Relaxed);
    })?;

    let mut out = OpenOptions::new()
        .write(true)
        .read(true)
        .open(TTY_PATH)
        .map_err(|e| anyhow::anyhow!("cannot open terminal ({TTY_PATH}): {e}"))?;

    let (mut cols, mut rows) = tty_size();

    let party = persist::load()?;

    // Collect all alive pets from party slots
    let alive: Vec<(u16, bool)> = party
        .slots
        .iter()
        .flatten()
        .filter(|p| matches!(p.status, PetStatus::Alive))
        .map(|p| (p.species_id, p.shiny))
        .collect();

    if alive.is_empty() {
        return Ok(());
    }

    let pets = config::load().pets;

    // Sprite size comes from config; height is derived from the terminal's cell
    // aspect so a square sprite still looks square. iTerm2 keeps its own fixed
    // footprint because that renderer encodes size into the image itself.
    let (sprite_cols, sprite_rows) = match renderer_kind {
        RendererKind::Iterm2 => (iterm2::SPRITE_COLS, iterm2::SPRITE_ROWS),
        _ => renderer::sprite_cells(pets.size),
    };

    let mut rng = SmallRng::from_entropy();
    let mut kitty = KittyRenderer::new(sprite_cols, sprite_rows);

    // Build one actor per alive pet
    let mut actors: Vec<PetActor> = Vec::with_capacity(alive.len());
    for (i, (species_id, shiny)) in alive.into_iter().enumerate() {
        let actor = PetActor::new(
            species_id, shiny,
            i as u32 + 1, // placement ids must be >= 1
            cols, rows,
            sprite_cols, sprite_rows,
            &pets,
            &mut rng,
            renderer_kind,
            &mut kitty,
            &mut out,
        ).await;
        actors.push(actor);
    }

    let mut last_tick = Instant::now();
    // tmux knows nothing about placements made through passthrough, so it will
    // not clear them when you switch windows — the sprites would hang over an
    // unrelated window. Poll the pane's visibility (one cheap `tmux
    // display-message` per second) and withdraw while it is off-screen.
    let watch_visibility = renderer_kind == RendererKind::Kitty && tmux::inside_tmux();
    let mut visible = true;
    let mut ticks: u32 = 0;

    save_cursor(&mut out)?;
    draw_hint(&mut out, cols, rows, &party)?;
    restore_cursor(&mut out)?;
    out.flush()?;

    // ── Main loop ─────────────────────────────────────────────────────────────
    while RUNNING.load(Ordering::Relaxed) {
        let (new_cols, new_rows) = tty_size();
        if new_cols != cols || new_rows != rows {
            cols = new_cols;
            rows = new_rows;
            for a in &mut actors {
                a.walker.resize(cols, rows);
                a.prev_col = None;
                a.prev_row = None;
            }
            if renderer_kind == RendererKind::Kitty {
                kitty.on_resize();
            }
        }

        let now = Instant::now();
        if now.duration_since(last_tick) < Duration::from_millis(FRAME_MS) {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        last_tick = now;

        ticks = ticks.wrapping_add(1);
        if watch_visibility && ticks % 8 == 0 {
            let now_visible = tmux::pane_visible();
            if now_visible != visible {
                visible = now_visible;
                if !visible {
                    save_cursor(&mut out)?;
                    kitty.clear_all(&mut out)?;
                    restore_cursor(&mut out)?;
                    out.flush()?;
                }
            }
        }
        if !visible {
            continue;
        }

        // Advance all walkers
        for a in &mut actors {
            a.tick(&mut rng);
        }

        save_cursor(&mut out)?;

        // Erase all previous positions first (avoids partial overdraw)
        for a in &mut actors {
            a.erase(&mut out, renderer_kind, &mut kitty);
        }
        // Draw all at new positions
        for a in &mut actors {
            a.draw(&mut out, renderer_kind, &mut kitty);
        }

        restore_cursor(&mut out)?;
        out.flush()?;
    }

    // ── Cleanup ───────────────────────────────────────────────────────────────
    save_cursor(&mut out)?;
    for a in &mut actors {
        a.erase(&mut out, renderer_kind, &mut kitty);
    }
    if renderer_kind == RendererKind::Kitty {
        kitty.delete_ours(&mut out)?;
    }
    write!(out, "\x1b[{};1H\x1b[2K", rows)?; // clear hint row
    restore_cursor(&mut out)?;
    out.flush()?;

    Ok(())
}

// ── Terminal helpers ──────────────────────────────────────────────────────────

#[inline]
fn save_cursor(out: &mut impl Write) -> Result<()> {
    write!(out, "\x1b7")?;
    Ok(())
}

#[inline]
fn restore_cursor(out: &mut impl Write) -> Result<()> {
    write!(out, "\x1b8")?;
    Ok(())
}

fn draw_hint(out: &mut impl Write, cols: u16, rows: u16, party: &Party) -> Result<()> {
    let names: Vec<String> = party
        .slots
        .iter()
        .flatten()
        .filter(|p| matches!(p.status, PetStatus::Alive))
        .map(|p| p.display_name())
        .collect();

    let label = if names.is_empty() {
        "No Pokemon".to_string()
    } else {
        names.join(", ")
    };

    let hint = format!("  {}  ·  petcli stop", label);
    let w = cols as usize;
    let padded = format!("{:<width$}", hint, width = w);

    write!(
        out,
        "\x1b[{};1H\x1b[2K\x1b[90m{}\x1b[0m",
        rows,
        &padded[..padded.len().min(w)]
    )?;
    Ok(())
}

// ── Unicode frame cache ───────────────────────────────────────────────────────

struct UnicodeFrames {
    idle:      Vec<RenderedFrame>,
    idle_flip: Vec<RenderedFrame>,
    walk:      Vec<RenderedFrame>,
    walk_flip: Vec<RenderedFrame>,
}

impl UnicodeFrames {
    fn prerender(sheet: &SpriteSheet, cols: u16, rows: u16) -> Self {
        let r = |frames: &[DecodedFrame], flip: bool| -> Vec<RenderedFrame> {
            frames
                .iter()
                .map(|f| unicode::render_frame_sized(&f.pixels, cols, rows, flip))
                .collect()
        };
        Self {
            idle:      r(sheet.idle_frames(), false),
            idle_flip: r(sheet.idle_frames(), true),
            walk:      r(sheet.walk_frames(), false),
            walk_flip: r(sheet.walk_frames(), true),
        }
    }

    fn get(&self, is_walk: bool, flip: bool, idx: usize) -> &RenderedFrame {
        let bank = match (is_walk, flip) {
            (false, false) => &self.idle,
            (false, true)  => &self.idle_flip,
            (true,  false) => &self.walk,
            (true,  true)  => &self.walk_flip,
        };
        let bank = if bank.is_empty() { &self.idle } else { bank };
        if bank.is_empty() {
            static EMPTY: Vec<Vec<(
                crossterm::style::Color,
                crossterm::style::Color,
                char,
            )>> = Vec::new();
            return &EMPTY;
        }
        &bank[idx % bank.len()]
    }
}
