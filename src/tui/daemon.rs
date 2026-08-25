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
    animation::walk::{Walker, WalkerConfig},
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

/// 30 fps. The walk cycle is driven by distance, not by this, so a higher rate
/// buys smoother motion and quicker recovery when output scrolls a sprite away
/// — not faster-moving legs. It also shortens the window in which anything can
/// go visibly wrong between two frames.
const FRAME_MS: u64 = 33;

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

// ── Platform: who owns the terminal ───────────────────────────────────────────

/// The process group of the shell that started us, if it passed it down.
fn spawning_shell() -> Option<i32> {
    std::env::var("POKEPET_SHELL_PGID").ok()?.parse().ok()
}

/// Is something other than that shell in the foreground of our terminal?
///
/// Full-screen programs clear the screen and switch to the alternate screen,
/// and Ghostty frees our image data when they do — every placement afterwards
/// fails with `ENOENT`, which a background process cannot read. So while a
/// program owns the terminal we stop trusting it to remember our sprites and
/// send the pixels with every frame instead.
///
/// Two syscalls and no reading from the tty: the foreground process group is
/// public information about the terminal, not input meant for the shell.
#[cfg(unix)]
fn program_owns_tty(tty: &std::fs::File, shell: Option<i32>) -> bool {
    use std::os::fd::AsRawFd;
    let Some(shell) = shell else {
        return true; // nobody told us which shell to expect: assume the worst
    };
    let fg = unsafe { libc::tcgetpgrp(tty.as_raw_fd()) };
    fg > 0 && fg != shell
}

/// No cheap console equivalent, so Windows keeps the frugal path.
#[cfg(windows)]
fn program_owns_tty(_tty: &std::fs::File, _shell: Option<i32>) -> bool {
    false
}

// ── Per-pet state ─────────────────────────────────────────────────────────────

struct PetActor {
    species_id: u16,
    shiny: bool,
    walker: Walker,
    /// Which animation frame to draw, advanced by distance walked.
    frames: FrameCursor,
    /// Kitty placement id — one per pet, so pets erase independently.
    placement: u32,
    /// Which way this pet's artwork faces before mirroring.
    faces_right: bool,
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
        walk_cfg: WalkerConfig,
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
        // Footprint starts from the configured width; for Kitty it is replaced
        // by whatever the pixel-exact upload actually occupies.
        let (mut sprite_cols, mut sprite_rows) = (sprite_cols, sprite_rows);

        if let Some(s) = &sheet {
            idle_frames = s.idle_frames().len().min(kitty::MAX_FRAMES);
            walk_frames = s.walk_frames().len().min(kitty::MAX_FRAMES);

            // Each frame is uploaded as its own still image: the protocol's
            // animation (a=f/a=a) is not implemented everywhere, and driving
            // frames ourselves is what lets the walk cycle follow distance.
            // Scaling is a whole-number nearest-neighbour blow-up of the
            // original pixel art — anything else visibly mushes it.
            if renderer_kind == RendererKind::Kitty {
                let scale = kitty.integer_scale(s.pixel_size(), pets.size);
                for &is_walk in &[false, true] {
                    let frames = if is_walk { s.walk_frames() } else { s.idle_frames() };
                    // Idle is the pack's front-facing pose, so it is never
                    // mirrored — only the walk cycle needs a flipped copy.
                    let flips: &[bool] = if is_walk { &[false, true] } else { &[false] };
                    for &flip in flips {
                        for (i, frame) in frames.iter().take(kitty::MAX_FRAMES).enumerate() {
                            if let Ok((c, r)) = kitty.upload(
                                image_id(s.species_id, s.shiny, is_walk, flip, i),
                                frame,
                                flip,
                                scale,
                                out,
                            ) {
                                (sprite_cols, sprite_rows) = (c, r);
                            }
                        }
                    }
                }
            }
        }

        // Stagger starting positions so they don't all stack up
        let walker = Walker::new(cols, rows, sprite_cols, sprite_rows, walk_cfg, rng);

        Self {
            species_id,
            shiny,
            walker,
            frames: FrameCursor::default(),
            placement,
            faces_right: sheet.as_ref().is_none_or(|s| s.faces_right),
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

    /// Advance the pet. The walk cycle is driven by *distance walked*, so a pet
    /// with `speed = 0.05` plants its feet slowly instead of sprinting on the
    /// spot; the idle cycle runs on a slow clock, since a resting pet covers no
    /// distance at all.
    fn tick(&mut self, rng: &mut SmallRng, anim: &AnimPace) {
        let before = self.walker.travelled();
        self.walker.tick(rng);

        if self.walker.is_walking() {
            self.frames.walked(self.walker.travelled() - before, anim);
        } else {
            self.frames.rested(anim);
        }
    }

    /// Frame cursor for whichever animation is playing.
    fn frame_idx(&self) -> usize {
        self.frames.current(self.walker.is_walking())
    }

    fn erase(&mut self, out: &mut impl Write, renderer_kind: RendererKind, kitty: &mut KittyRenderer) {
        match renderer_kind {
            // Nothing to do: `place` swaps a placement for its replacement
            // without ever taking the old one down first. Withdrawing it here
            // would open a gap the terminal can render as a flash.
            RendererKind::Kitty => {
                let _ = kitty;
            }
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

    /// Sub-cell pixel offset of this pet's position, so motion is finer than a
    /// character cell. Whole-cell steps are what made walking look like
    /// teleporting.
    fn sub_cell_offset(&self, cell: (u16, u16)) -> (u16, u16) {
        let frac = |v: f32, size: u16| -> u16 {
            let f = (v - v.floor()) * f32::from(size);
            (f.round() as u16).min(size.saturating_sub(1))
        };
        (
            frac(self.walker.x, cell.0),
            frac(self.walker.y, cell.1),
        )
    }

    fn draw(
        &mut self,
        out: &mut impl Write,
        renderer_kind: RendererKind,
        kitty: &mut KittyRenderer,
        cell: (u16, u16),
    ) {
        let col     = self.walker.col();
        let row     = self.walker.row();
        let is_walk = self.walker.is_walking();
        // Mirror only while walking, and only when the artwork faces the wrong
        // way for our heading. A resting pet plays the front-facing idle pose,
        // which has no meaningful direction to mirror.
        let flip    = is_walk && (self.walker.facing_left() == self.faces_right);

        let frame = self.frame_idx();

        match renderer_kind {
            RendererKind::Unicode => {
                if let Some(uf) = &self.uframes {
                    let _ = unicode::draw_frame(out, uf.get(is_walk, flip, frame), col, row);
                }
            }
            RendererKind::Iterm2 => {
                if let Some(iframes) = &self.iframes {
                    let encoded = iframes.get(is_walk, flip, frame);
                    let _ = iterm2::draw_frame(out, encoded, col, row);
                }
            }
            RendererKind::Kitty => {
                let n = if is_walk { self.walk_frames } else { self.idle_frames };
                if n > 0 {
                    let (x_px, y_px) = self.sub_cell_offset(cell);
                    let _ = kitty.place(
                        self.placement,
                        kitty::Placement {
                            image_id: image_id(
                                self.species_id, self.shiny, is_walk, flip, frame % n,
                            ),
                            cols: self.sprite_cols,
                            rows: self.sprite_rows,
                            col,
                            row,
                            x_px,
                            y_px,
                        },
                        out,
                    );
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

    // Cell pixel size drives both pixel-exact scaling and sub-cell motion.
    // Without it (terminal reports nothing) we fall back to a plausible size:
    // sprites then land on whole cells, which still works, just less smoothly.
    let mut cell = renderer::cell_pixels().unwrap_or((8, 16));

    // iTerm2 keeps its own fixed footprint because that renderer bakes size
    // into the image; the others derive it from the configured width.
    let (sprite_cols, sprite_rows) = match renderer_kind {
        RendererKind::Iterm2 => (iterm2::SPRITE_COLS, iterm2::SPRITE_ROWS),
        _ => renderer::sprite_cells(pets.size),
    };

    let anim = AnimPace::from_config(&pets);

    let walk_cfg = WalkerConfig::new(&pets, 1000.0 / FRAME_MS as f32);
    debug_log(&format!(
        "start: renderer={renderer_kind:?} anchor={} offset={} movement={} size={}x{} \
         speed={} anim={} cell={}x{}",
        pets.anchor.as_str(),
        pets.offset,
        pets.movement.as_str(),
        sprite_cols,
        sprite_rows,
        pets.speed,
        pets.anim,
        cell.0,
        cell.1,
    ));

    let mut rng = SmallRng::from_entropy();
    let mut kitty = KittyRenderer::new(cell);

    // Build one actor per alive pet
    let mut actors: Vec<PetActor> = Vec::with_capacity(alive.len());
    for (i, (species_id, shiny)) in alive.into_iter().enumerate() {
        let actor = PetActor::new(
            species_id, shiny,
            i as u32 + 1, // placement ids must be >= 1
            cols, rows,
            sprite_cols, sprite_rows,
            &pets,
            walk_cfg,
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

    // Sprites are armored while a program owns the terminal; at a prompt the
    // frugal path (upload once, then just place) is enough.
    let shell = spawning_shell();
    let mut armored = false;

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
                cell = renderer::cell_pixels().unwrap_or(cell);
                kitty.on_resize(cell);
            }
        }

        // Sleep exactly as long as is left in this frame. A fixed 10ms poll
        // added up to 10ms of jitter per frame, which is visible as uneven
        // motion once the frame budget is only 33ms.
        let frame = Duration::from_millis(FRAME_MS);
        let elapsed = last_tick.elapsed();
        if elapsed < frame {
            std::thread::sleep(frame - elapsed);
            continue;
        }
        last_tick = Instant::now();

        ticks = ticks.wrapping_add(1);
        if watch_visibility && ticks.is_multiple_of(8) {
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

        // A hand-off between the shell and a full-screen program changes what
        // we can assume the terminal still holds for us.
        if renderer_kind == RendererKind::Kitty {
            let busy = program_owns_tty(&out, shell);
            if busy != armored {
                armored = busy;
                kitty.set_armored(busy);
                debug_log(&format!("armored={busy}"));
                if !busy {
                    // Whatever was running may have cleared the screen on its
                    // way out. Re-send everything now: the draw below re-places
                    // it all in this same frame, so nothing is left withdrawn.
                    save_cursor(&mut out)?;
                    kitty.rearm_all(&mut out)?;
                    restore_cursor(&mut out)?;
                }
            }
        }

        // Motion trace: cell column plus the sub-cell pixel offset, which is
        // what makes walking look continuous rather than stepped.
        if ticks.is_multiple_of(20) {
            if let Some(a) = actors.first() {
                let (x_px, _) = a.sub_cell_offset(cell);
                debug_log(&format!(
                    "motion: x={:.3} col={} x_px={x_px} row={} term={}x{} sprite={}x{} \
                     walking={} frame={}",
                    a.walker.x,
                    a.walker.col(),
                    a.walker.row(),
                    cols,
                    rows,
                    a.sprite_cols,
                    a.sprite_rows,
                    a.walker.is_walking(),
                    a.frame_idx(),
                ));
            }
        }

        // Escape-stream accounting, once a second. Deletes should be zero while
        // pets are simply walking: a delete per frame is a gap the terminal can
        // render, which is what flashing looked like.
        if renderer_kind == RendererKind::Kitty && ticks.is_multiple_of((1000 / FRAME_MS as u32).max(1)) {
            let t = kitty.take_traffic();
            debug_log(&format!(
                "traffic/s: placements={} deletes={} transmits={} bytes={} pets={} armored={}",
                t.placements,
                t.deletes,
                t.transmits,
                t.bytes,
                actors.len(),
                armored,
            ));
        }

        // Advance all walkers
        for a in &mut actors {
            a.tick(&mut rng, &anim);
        }

        save_cursor(&mut out)?;

        // Clearing the screen wipes the terminal's image store, and we cannot
        // read the resulting ENOENT from a background process, so images are
        // re-sent on a slow rotation. This is insurance, not per-frame work:
        // one image every few frames still repopulates everything in seconds,
        // at a fraction of the escape traffic.
        if renderer_kind == RendererKind::Kitty && ticks.is_multiple_of(3) {
            let _ = kitty.refresh_next(&mut out);
        }

        // Erase previous positions first, so a sprite that moved does not leave
        // a trail. Kitty placements replace themselves in `draw`, and erasing
        // them here would be a visible gap rather than a clean swap.
        if renderer_kind != RendererKind::Kitty {
            for a in &mut actors {
                a.erase(&mut out, renderer_kind, &mut kitty);
            }
        }
        // Draw all at new positions
        for a in &mut actors {
            a.draw(&mut out, renderer_kind, &mut kitty, cell);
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

// ── Animation pacing ──────────────────────────────────────────────────────────

/// Columns a pet covers per walk frame at `anim = 1.0`. Chosen so a default-speed
/// pet lands close to the sprite sheet's native 8 fps, which is what the frames
/// were drawn for.
const BASE_STRIDE: f32 = 0.35;
/// Ticks per idle frame at `anim = 1.0` — a resting pet breathes, it does not
/// vibrate.
const BASE_IDLE_TICKS: f32 = 3.0;

struct AnimPace {
    /// Columns of travel per walk frame.
    stride: f32,
    /// Ticks per idle frame.
    idle_ticks: u32,
}

impl AnimPace {
    fn from_config(pets: &PetsConfig) -> Self {
        let anim = pets.anim.clamp(*config::ANIM_RANGE.start(), *config::ANIM_RANGE.end());
        Self {
            stride: (BASE_STRIDE / anim).max(0.01),
            idle_ticks: (BASE_IDLE_TICKS / anim).round().max(1.0) as u32,
        }
    }
}

/// Which animation frame a pet is showing.
///
/// The walk cycle advances per column travelled, not per tick. That is the
/// whole trick behind slow pets looking calm: at `speed = 0.05` a pet covers a
/// column every few seconds and its legs move at that same pace, instead of
/// flailing at 8 fps while barely sliding.
#[derive(Default)]
struct FrameCursor {
    walk: usize,
    idle: usize,
    /// Columns walked since the last walk frame.
    stride_debt: f32,
    /// Ticks spent resting since the last idle frame.
    idle_debt: u32,
}

impl FrameCursor {
    fn walked(&mut self, distance: f32, anim: &AnimPace) {
        self.stride_debt += distance;
        while self.stride_debt >= anim.stride {
            self.stride_debt -= anim.stride;
            self.walk = self.walk.wrapping_add(1);
        }
    }

    fn rested(&mut self, anim: &AnimPace) {
        self.idle_debt += 1;
        if self.idle_debt >= anim.idle_ticks {
            self.idle_debt = 0;
            self.idle = self.idle.wrapping_add(1);
        }
    }

    fn current(&self, walking: bool) -> usize {
        if walking {
            self.walk
        } else {
            self.idle
        }
    }
}

// ── Diagnostics ───────────────────────────────────────────────────────────────

/// The daemon runs detached with stdout and stderr on `/dev/null`, so when it
/// misbehaves there is nothing to read. `POKEPET_DEBUG=1` appends a line per
/// interesting event to `daemon.log` in the data directory instead.
fn debug_log(msg: &str) {
    if std::env::var_os("POKEPET_DEBUG").is_none() {
        return;
    }
    let Ok(dir) = persist::data_dir() else { return };
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("daemon.log"))
        .and_then(|mut f| writeln!(f, "{msg}"));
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

    let hint = format!("  {}  ·  pokepet stop", label);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PetsConfig;

    fn pace(anim: f32) -> AnimPace {
        AnimPace::from_config(&PetsConfig {
            anim,
            ..PetsConfig::default()
        })
    }

    /// The point of distance-driven frames: a pet that walks half as far moves
    /// its legs half as much, rather than animating on a wall clock.
    #[test]
    fn walk_frames_track_distance_not_time() {
        let anim = pace(1.0);
        let mut slow = FrameCursor::default();
        let mut fast = FrameCursor::default();

        // Same number of ticks, one covering a tenth of the ground.
        for _ in 0..100 {
            slow.walked(0.02, &anim);
            fast.walked(0.20, &anim);
        }

        assert_eq!(slow.current(true), (100.0 * 0.02 / anim.stride) as usize);
        assert_eq!(fast.current(true), (100.0 * 0.20 / anim.stride) as usize);
        assert!(
            fast.current(true) >= slow.current(true) * 9,
            "slow={} fast={}",
            slow.current(true),
            fast.current(true)
        );
    }

    #[test]
    fn a_crawling_pet_barely_animates() {
        let anim = pace(1.0);
        let mut cursor = FrameCursor::default();
        // `speed = 0.02` is about 0.003 columns per tick.
        for _ in 0..80 {
            cursor.walked(0.003, &anim);
        }
        assert_eq!(
            cursor.current(true),
            0,
            "a pet creeping for 10 seconds should not have finished a stride"
        );
    }

    #[test]
    fn anim_multiplier_scales_leg_speed() {
        let (calm, busy) = (pace(0.5), pace(2.0));
        assert!(calm.stride > busy.stride, "lower anim must need more travel per frame");

        let mut calm_cursor = FrameCursor::default();
        let mut busy_cursor = FrameCursor::default();
        for _ in 0..100 {
            calm_cursor.walked(0.1, &calm);
            busy_cursor.walked(0.1, &busy);
        }
        assert!(
            busy_cursor.current(true) > calm_cursor.current(true),
            "calm={} busy={}",
            calm_cursor.current(true),
            busy_cursor.current(true)
        );
    }

    #[test]
    fn idle_frames_advance_on_a_slow_clock() {
        let anim = pace(1.0);
        let mut cursor = FrameCursor::default();
        for _ in 0..anim.idle_ticks {
            cursor.rested(&anim);
        }
        assert_eq!(cursor.current(false), 1);
        // Resting must not disturb the walk cycle.
        assert_eq!(cursor.current(true), 0);
    }

    #[test]
    fn walk_and_idle_cursors_are_independent() {
        let anim = pace(1.0);
        let mut cursor = FrameCursor::default();
        // Deliberately not an exact multiple of the stride: asserting on a
        // float boundary would make this test about rounding, not independence.
        cursor.walked(anim.stride * 3.5, &anim);
        for _ in 0..(anim.idle_ticks * 2) {
            cursor.rested(&anim);
        }
        assert_eq!(cursor.current(true), 3);
        assert_eq!(cursor.current(false), 2);
    }
}
