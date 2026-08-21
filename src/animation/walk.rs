use rand::Rng;

use crate::config::{Anchor, Movement, PetsConfig};

/// Base pace in columns per second, before the user's speed multiplier.
const BASE_SPEED: std::ops::Range<f32> = 1.2..3.2;
/// Rows are taller than columns, so vertical travel is scaled down to keep the
/// apparent speed even in both axes.
const VERTICAL_SCALE: f32 = 0.5;
/// Seconds between changes of mind. Long enough to read as deliberate walking,
/// short enough that a pet visibly decides something.
const NUDGE_SECS: std::ops::Range<f32> = 1.5..8.0;
/// How often a change of mind is a stop rather than a turn. Standing still is
/// what plays the idle animation, which is the pack's front-facing pose — so
/// this is also how often a pet turns to face you.
const PAUSE_CHANCE: f64 = 0.45;
/// Seconds a pet stands still for.
const PAUSE_SECS: std::ops::Range<f32> = 2.0..5.5;
/// How often a nudge turns a ground pet around rather than just changing pace.
const TURN_CHANCE: f64 = 0.65;
/// How often a ground pet steps to a different depth row.
const DEPTH_CHANGE_CHANCE: f64 = 0.25;

/// Movement settings, resolved into per-tick terms.
///
/// Everything the walker measures in ticks is derived from `tick_hz`: these
/// durations are the design intent, and hard-coding tick counts silently
/// rescaled all of them the moment the daemon's frame rate changed.
#[derive(Debug, Clone, Copy)]
pub struct WalkerConfig {
    pub movement: Movement,
    pub anchor: Anchor,
    pub speed: f32,
    pub depth: u16,
    /// Rows in from the anchored edge, or columns of band width for the
    /// right-hand anchors.
    pub offset: i16,
    pub tick_hz: f32,
}

impl WalkerConfig {
    pub fn new(pets: &PetsConfig, tick_hz: f32) -> Self {
        Self {
            movement: pets.movement,
            anchor: pets.anchor,
            speed: pets.speed,
            depth: pets.depth,
            offset: pets.offset,
            tick_hz: tick_hz.max(1.0),
        }
    }

    fn ticks(&self, secs: f32) -> u32 {
        (secs * self.tick_hz).round().max(1.0) as u32
    }

    fn ticks_in(&self, range: std::ops::Range<f32>, rng: &mut impl Rng) -> u32 {
        self.ticks(rng.gen_range(range))
    }

    /// Columns per tick, from columns per second.
    fn pace(&self, rng: &mut impl Rng) -> f32 {
        rng.gen_range(BASE_SPEED) * self.speed / self.tick_hz
    }
}

/// Pet movement. In [`Movement::Free`] the pet bounces around its play area; in
/// [`Movement::Ground`] it walks left and right along the area's floor, standing
/// on one of `depth` rows so a crowd does not end up in a single line. The
/// [`Anchor`] and `offset` decide where that area is.
pub struct Walker {
    pub x: f32,
    pub y: f32,
    dx: f32, // columns per tick (positive = right)
    dy: f32, // rows per tick    (positive = down)
    /// Columns walked in total, which is what drives the walk cycle: a pet that
    /// creeps should move its legs slowly, not flail in place.
    travelled: f32,
    sprite_cols: u16,
    sprite_rows: u16,
    term_cols: u16,
    term_rows: u16,
    cfg: WalkerConfig,
    /// Ground mode: which depth row this pet stands on (0 = nearest the edge).
    band: u16,
    /// Ticks until the next change of mind.
    nudge_ticks: u32,
    /// Ticks left standing still, playing the idle animation.
    pause_ticks: u32,
    /// Kept separately from `dx`, which is zero while paused — a resting pet
    /// should still face the way it was heading.
    facing_left: bool,
}

impl Walker {
    pub fn new(
        term_cols: u16,
        term_rows: u16,
        sprite_cols: u16,
        sprite_rows: u16,
        cfg: WalkerConfig,
        rng: &mut impl Rng,
    ) -> Self {
        let mut walker = Self {
            x: 0.0,
            y: 0.0,
            dx: 0.0,
            dy: 0.0,
            travelled: 0.0,
            sprite_cols,
            sprite_rows,
            term_cols,
            term_rows,
            cfg,
            band: 0,
            nudge_ticks: cfg.ticks_in(NUDGE_SECS, rng),
            pause_ticks: 0,
            facing_left: false,
        };

        // Spawn inside the horizontal band, which is the whole width unless the
        // anchor confines it.
        let (spawn_min, spawn_max) = (walker.min_x(), walker.max_x());
        walker.x = if spawn_max > spawn_min {
            rng.gen_range(spawn_min..spawn_max)
        } else {
            spawn_min
        };
        walker.band = rng.gen_range(0..walker.bands());
        walker.y = match cfg.movement {
            Movement::Free => {
                let (top, floor) = (walker.min_y(), walker.max_y());
                if floor > top {
                    rng.gen_range(top..floor)
                } else {
                    top
                }
            }
            Movement::Ground => walker.band_row(),
        };
        walker.pick_direction(rng);
        walker.facing_left = walker.dx < 0.0;
        walker
    }

    /// Total columns walked, which drives the walk cycle.
    pub fn travelled(&self) -> f32 {
        self.travelled
    }

    pub fn tick(&mut self, rng: &mut impl Rng) {
        // Standing still: the idle animation plays and nothing moves.
        if self.pause_ticks > 0 {
            self.pause_ticks -= 1;
            return;
        }

        let before_x = self.x;
        self.x += self.dx;
        self.y += self.dy;

        let (min_x, max_x) = (self.min_x(), self.max_x());
        let (max_y, min_y) = (self.max_y(), self.min_y());

        if self.x <= min_x {
            self.x = min_x;
            self.dx = self.dx.abs();
        } else if self.x >= max_x {
            self.x = max_x;
            self.dx = -self.dx.abs();
        }
        self.travelled += (self.x - before_x).abs();

        match self.cfg.movement {
            Movement::Free => {
                if self.y <= min_y {
                    self.y = min_y;
                    self.dy = self.dy.abs();
                } else if self.y >= max_y {
                    self.y = max_y;
                    self.dy = -self.dy.abs();
                }
            }
            // Hold the assigned depth row, even across a resize.
            Movement::Ground => self.y = self.band_row(),
        }

        if self.dx != 0.0 {
            self.facing_left = self.dx < 0.0;
        }

        if self.nudge_ticks == 0 {
            self.nudge(rng);
            self.nudge_ticks = self.cfg.ticks_in(NUDGE_SECS, rng);
        } else {
            self.nudge_ticks -= 1;
        }
    }

    pub fn col(&self) -> u16 {
        self.x as u16
    }

    pub fn row(&self) -> u16 {
        self.y as u16
    }

    /// True when the sprite should be mirrored. Retained while paused, so a
    /// resting pet keeps facing the way it walked in.
    pub fn facing_left(&self) -> bool {
        self.facing_left
    }

    /// False while the pet is taking a breather, which is what makes the idle
    /// animation play instead of the walk cycle.
    pub fn is_walking(&self) -> bool {
        self.pause_ticks == 0
    }

    pub fn resize(&mut self, term_cols: u16, term_rows: u16) {
        self.term_cols = term_cols;
        self.term_rows = term_rows;
        self.x = self.x.clamp(0.0, self.max_x());
        self.y = match self.cfg.movement {
            Movement::Free => self.y.clamp(self.min_y(), self.max_y()),
            Movement::Ground => self.band_row(),
        };
    }

    /// Change of mind: stop for a breather, turn around, or change pace. Ground
    /// pets also step between depth rows instead of pacing one line forever.
    fn nudge(&mut self, rng: &mut impl Rng) {
        if rng.gen_bool(PAUSE_CHANCE) {
            self.pause_ticks = self.cfg.ticks_in(PAUSE_SECS, rng);
            return;
        }

        match self.cfg.movement {
            Movement::Free => self.pick_direction(rng),
            Movement::Ground => {
                let pace = self.cfg.pace(rng);
                let heading = if rng.gen_bool(TURN_CHANCE) {
                    -self.dx.signum()
                } else {
                    self.dx.signum()
                };
                self.dx = if heading == 0.0 { pace } else { heading * pace };

                if self.bands() > 1 && rng.gen_bool(DEPTH_CHANGE_CHANCE) {
                    self.band = rng.gen_range(0..self.bands());
                    self.y = self.band_row();
                }
            }
        }
    }

    /// Pick a fresh heading from scratch.
    fn pick_direction(&mut self, rng: &mut impl Rng) {
        let pace = self.cfg.pace(rng);
        match self.cfg.movement {
            Movement::Free => {
                let angle: f32 = rng.gen_range(0.0..std::f32::consts::TAU);
                self.dx = angle.cos() * pace;
                self.dy = angle.sin() * pace * VERTICAL_SCALE;
            }
            Movement::Ground => {
                self.dx = if rng.gen_bool(0.5) { pace } else { -pace };
                self.dy = 0.0;
            }
        }
    }

    /// Depth rows actually available: the configured depth, minus whatever the
    /// play area is too short to give us.
    fn bands(&self) -> u16 {
        let room = (self.max_y() - self.min_y()) as u16 + 1;
        self.cfg.depth.min(room).max(1)
    }

    /// Row this pet stands on. Band 0 hugs the anchored edge; higher bands sit
    /// further "back" — upwards from the bottom, downwards from the top.
    fn band_row(&self) -> f32 {
        let band = f32::from(self.band.min(self.bands().saturating_sub(1)));
        if self.cfg.anchor.is_bottom() {
            self.max_y() - band
        } else {
            (self.min_y() + band).min(self.max_y())
        }
    }

    /// Vertical inset from the anchored edge. Only the full-width anchors spend
    /// `offset` on rows; the right-hand ones spend it on the band's width.
    fn row_inset(&self) -> u16 {
        if self.cfg.anchor.is_right() {
            0
        } else {
            self.cfg.offset.max(0) as u16
        }
    }

    /// Topmost row a sprite may occupy.
    fn min_y(&self) -> f32 {
        if self.cfg.anchor.is_bottom() {
            0.0
        } else {
            // Offset pushes a top-anchored strip further down the screen.
            f32::from(self.row_inset()).min(self.max_y())
        }
    }

    /// Bottom row a sprite may occupy: the last line is left for the hint, and
    /// a bottom-anchored strip is lifted by the offset.
    fn max_y(&self) -> f32 {
        let floor = self
            .term_rows
            .saturating_sub(self.sprite_rows.saturating_add(1));
        if self.cfg.anchor.is_bottom() {
            f32::from(floor.saturating_sub(self.row_inset()))
        } else {
            f32::from(floor)
        }
    }

    /// Rightmost column a sprite may start at. Every horizontal bound derives
    /// from this, so no band can begin past the edge of the screen.
    fn x_limit(&self) -> u16 {
        self.term_cols.saturating_sub(self.sprite_cols)
    }

    /// Leftmost column a sprite may occupy. The right-hand anchors keep pets in
    /// a band against the right edge: half the terminal, widened or narrowed by
    /// `offset`, and never narrower than a single sprite.
    fn min_x(&self) -> f32 {
        if !self.cfg.anchor.is_right() {
            return 0.0;
        }
        let cols = i32::from(self.term_cols);
        // A sprite wider than the terminal cannot set the floor for the band's
        // width, or the bounds cross over and there is no legal position left.
        let narrowest = i32::from(self.sprite_cols).min(cols);
        let width = (cols / 2 + i32::from(self.cfg.offset)).clamp(narrowest, cols.max(0));
        f32::from((cols - width).clamp(0, i32::from(self.x_limit())) as u16)
    }

    fn max_x(&self) -> f32 {
        f32::from(self.x_limit())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{rngs::SmallRng, SeedableRng};

    const COLS: u16 = 80;
    const ROWS: u16 = 24;
    const SPRITE_W: u16 = 10;
    const SPRITE_H: u16 = 5;
    const HZ: f32 = 20.0;
    /// Bottom row a sprite can occupy: rows, minus its height, minus the hint row.
    const FLOOR: u16 = ROWS - SPRITE_H - 1;

    fn cfg(movement: Movement, anchor: Anchor, speed: f32, depth: u16, offset: i16) -> WalkerConfig {
        WalkerConfig {
            movement,
            anchor,
            speed,
            depth,
            offset,
            tick_hz: HZ,
        }
    }

    fn walker(movement: Movement, speed: f32, depth: u16) -> Walker {
        let mut rng = SmallRng::seed_from_u64(42);
        Walker::new(
            COLS,
            ROWS,
            SPRITE_W,
            SPRITE_H,
            cfg(movement, Anchor::Bottom, speed, depth, 0),
            &mut rng,
        )
    }

    fn anchored(anchor: Anchor, offset: i16, depth: u16) -> Walker {
        let mut rng = SmallRng::seed_from_u64(42);
        Walker::new(
            COLS,
            ROWS,
            SPRITE_W,
            SPRITE_H,
            cfg(Movement::Ground, anchor, 1.0, depth, offset),
            &mut rng,
        )
    }

    /// A terminal wide enough that no wall is ever reached, so any turn must come
    /// from the pet changing its own mind.
    fn endless(movement: Movement, speed: f32, seed: u64) -> Walker {
        let mut w = Walker::new(
            4000,
            ROWS,
            SPRITE_W,
            SPRITE_H,
            cfg(movement, Anchor::Bottom, speed, 1, 0),
            &mut SmallRng::seed_from_u64(seed),
        );
        w.x = 2000.0;
        w
    }

    fn travel(movement: Movement, speed: f32, ticks: u32) -> f32 {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = endless(movement, speed, 42);
        let mut distance = 0.0;
        let mut prev = w.x;
        for _ in 0..ticks {
            w.tick(&mut rng);
            distance += (w.x - prev).abs();
            prev = w.x;
        }
        distance
    }

    #[test]
    fn speed_multiplier_scales_distance_travelled() {
        let slow = travel(Movement::Free, 0.5, 40);
        let normal = travel(Movement::Free, 1.0, 40);
        let fast = travel(Movement::Free, 2.0, 40);

        assert!(slow > 0.0, "a pet should still move at half speed");
        assert!((normal / slow - 2.0).abs() < 0.01, "slow={slow} normal={normal}");
        assert!((fast / normal - 2.0).abs() < 0.01, "normal={normal} fast={fast}");
    }

    /// Pace is specified per second, so the same settings must cover the same
    /// ground regardless of the frame rate the daemon happens to run at.
    #[test]
    fn distance_per_second_is_independent_of_frame_rate() {
        let ground = |hz: f32| -> f32 {
            let mut rng = SmallRng::seed_from_u64(7);
            let mut w = Walker::new(
                4000,
                ROWS,
                SPRITE_W,
                SPRITE_H,
                WalkerConfig {
                    movement: Movement::Ground,
                    anchor: Anchor::Bottom,
                    speed: 1.0,
                    depth: 1,
                    offset: 0,
                    tick_hz: hz,
                },
                &mut SmallRng::seed_from_u64(42),
            );
            w.x = 2000.0;
            // One second's worth of ticks, whatever the rate.
            for _ in 0..(hz as u32) {
                w.tick(&mut rng);
            }
            w.travelled()
        };

        let (slow_clock, fast_clock) = (ground(8.0), ground(40.0));
        let ratio = fast_clock / slow_clock;
        assert!(
            (ratio - 1.0).abs() < 0.15,
            "8fps covered {slow_clock}, 40fps covered {fast_clock}"
        );
    }

    /// Same for the timers: a pause must last about as long in seconds no matter
    /// how many ticks that works out to.
    #[test]
    fn pause_length_is_independent_of_frame_rate() {
        let pause_seconds = |hz: f32| -> f32 {
            let mut rng = SmallRng::seed_from_u64(11);
            let mut w = Walker::new(
                COLS,
                ROWS,
                SPRITE_W,
                SPRITE_H,
                WalkerConfig {
                    movement: Movement::Ground,
                    anchor: Anchor::Bottom,
                    speed: 1.0,
                    depth: 1,
                    offset: 0,
                    tick_hz: hz,
                },
                &mut SmallRng::seed_from_u64(3),
            );
            let mut guard = 0;
            while w.is_walking() && guard < 100_000 {
                w.tick(&mut rng);
                guard += 1;
            }
            let mut paused_ticks = 0;
            while !w.is_walking() && paused_ticks < 100_000 {
                w.tick(&mut rng);
                paused_ticks += 1;
            }
            paused_ticks as f32 / hz
        };

        for hz in [8.0, 20.0, 40.0] {
            let secs = pause_seconds(hz);
            assert!(
                (PAUSE_SECS.start - 0.2..PAUSE_SECS.end + 0.2).contains(&secs),
                "at {hz}fps a pause lasted {secs}s, outside {PAUSE_SECS:?}"
            );
        }
    }

    #[test]
    fn ground_pets_turn_around_without_needing_a_wall() {
        let mut rng = SmallRng::seed_from_u64(5);
        let mut w = endless(Movement::Ground, 1.0, 1);
        let start_facing = w.facing_left();

        let mut turned = false;
        for _ in 0..(HZ as u32 * 40) {
            w.tick(&mut rng);
            if w.facing_left() != start_facing {
                turned = true;
                break;
            }
        }
        assert!(turned, "ground pet never turned around in 40s");
    }

    #[test]
    fn pets_pause_to_idle_and_then_carry_on() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = walker(Movement::Ground, 1.0, 3);
        let (mut walked, mut rested) = (false, false);
        for _ in 0..4000 {
            w.tick(&mut rng);
            if w.is_walking() {
                walked = true;
            } else {
                rested = true;
            }
        }
        assert!(rested, "pet never stopped, so the idle animation never plays");
        assert!(walked, "pet never resumed walking");
    }

    /// Resting is the front-facing pose, so it should be a decent slice of the
    /// time — but not so much that the pets look broken.
    #[test]
    fn pets_spend_a_reasonable_share_of_time_resting() {
        let mut rng = SmallRng::seed_from_u64(19);
        let mut w = walker(Movement::Ground, 1.0, 1);
        let ticks = HZ as u32 * 600; // ten minutes
        let mut resting = 0u32;
        for _ in 0..ticks {
            w.tick(&mut rng);
            if !w.is_walking() {
                resting += 1;
            }
        }
        let share = f64::from(resting) / f64::from(ticks);
        assert!(
            (0.15..0.65).contains(&share),
            "resting {share:.2} of the time is outside the intended range"
        );
    }

    #[test]
    fn a_resting_pet_holds_still_and_keeps_facing() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = walker(Movement::Ground, 1.0, 1);

        let mut guard = 0;
        while w.is_walking() && guard < 5000 {
            w.tick(&mut rng);
            guard += 1;
        }
        assert!(!w.is_walking(), "no pause happened within 5000 ticks");

        let (col, row, facing) = (w.col(), w.row(), w.facing_left());
        while !w.is_walking() {
            w.tick(&mut rng);
            assert_eq!(w.col(), col, "a resting pet drifted sideways");
            assert_eq!(w.row(), row, "a resting pet drifted vertically");
            assert_eq!(w.facing_left(), facing, "a resting pet spun around");
        }
    }

    #[test]
    fn ground_pets_stay_within_the_depth_strip() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = walker(Movement::Ground, 1.0, 3);
        let mut rows = std::collections::HashSet::new();
        for _ in 0..8000 {
            w.tick(&mut rng);
            let row = w.row();
            assert!(
                (FLOOR - 2..=FLOOR).contains(&row),
                "row {row} outside the 3-row strip ending at {FLOOR}"
            );
            rows.insert(row);
        }
        assert!(rows.len() > 1, "depth 3 never used more than one row");
    }

    #[test]
    fn offset_lifts_a_bottom_anchored_strip() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = anchored(Anchor::Bottom, 4, 1);
        for _ in 0..500 {
            w.tick(&mut rng);
            assert_eq!(w.row(), FLOOR - 4, "offset 4 should sit 4 rows off the floor");
        }
    }

    #[test]
    fn offset_pushes_a_top_anchored_strip_down() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = anchored(Anchor::Top, 3, 1);
        for _ in 0..500 {
            w.tick(&mut rng);
            assert_eq!(w.row(), 3, "offset 3 should sit 3 rows below the top");
        }
    }

    /// An offset bigger than the terminal must not push pets off screen.
    #[test]
    fn absurd_offsets_are_clamped() {
        let mut rng = SmallRng::seed_from_u64(7);
        for anchor in [Anchor::Bottom, Anchor::Top] {
            let mut w = anchored(anchor, 20, 3);
            for _ in 0..500 {
                w.tick(&mut rng);
                assert!(w.row() <= FLOOR, "row {} off screen", w.row());
            }
        }
    }

    #[test]
    fn top_anchor_keeps_pets_off_the_bottom() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = anchored(Anchor::Top, 0, 3);
        for _ in 0..2000 {
            w.tick(&mut rng);
            assert!(w.row() < 3, "top-anchored pet wandered to row {}", w.row());
        }
    }

    /// The right-hand anchors trade full width for a band, half the terminal
    /// wide by default.
    #[test]
    fn right_anchors_keep_pets_in_the_right_half() {
        let mut rng = SmallRng::seed_from_u64(7);
        for anchor in [Anchor::BottomRight, Anchor::TopRight] {
            let mut w = anchored(anchor, 0, 1);
            let left_edge = COLS / 2;
            for _ in 0..4000 {
                w.tick(&mut rng);
                assert!(
                    w.col() >= left_edge,
                    "{anchor:?} pet at col {} strayed left of {left_edge}",
                    w.col()
                );
                assert!(w.col() <= COLS - SPRITE_W);
            }
        }
    }

    /// For those anchors `offset` is the band's width, and it has to work in
    /// both directions.
    #[test]
    fn offset_widens_and_narrows_the_right_band() {
        let leftmost = |offset: i16| -> u16 {
            let mut rng = SmallRng::seed_from_u64(5);
            let mut w = anchored(Anchor::BottomRight, offset, 1);
            let mut min_col = u16::MAX;
            for _ in 0..6000 {
                w.tick(&mut rng);
                min_col = min_col.min(w.col());
            }
            min_col
        };

        let (narrow, half, wide) = (leftmost(-20), leftmost(0), leftmost(20));
        assert!(
            narrow > half,
            "a negative offset should narrow the band: narrow={narrow} half={half}"
        );
        assert!(
            wide < half,
            "a positive offset should widen the band: wide={wide} half={half}"
        );
    }

    /// A band narrower than one sprite, or wider than the terminal, must still
    /// leave the pet on screen.
    #[test]
    fn absurd_band_widths_are_clamped() {
        let mut rng = SmallRng::seed_from_u64(9);
        for offset in [-40, 40] {
            let mut w = anchored(Anchor::BottomRight, offset, 1);
            for _ in 0..2000 {
                w.tick(&mut rng);
                assert!(w.col() <= COLS - SPRITE_W, "col {} off screen", w.col());
                assert!(w.row() <= FLOOR, "row {} off screen", w.row());
            }
        }
    }

    /// A terminal smaller than the sprite is not hypothetical: a pty can report
    /// no size at all, and the band's bounds must not cross over when it does.
    #[test]
    fn a_terminal_smaller_than_the_sprite_does_not_crash() {
        for anchor in [
            Anchor::Bottom,
            Anchor::Top,
            Anchor::BottomRight,
            Anchor::TopRight,
        ] {
            for (cols, rows) in [(0, 0), (1, 1), (4, 2), (SPRITE_W - 1, SPRITE_H - 1)] {
                let mut rng = SmallRng::seed_from_u64(3);
                let mut w = Walker::new(
                    cols,
                    rows,
                    SPRITE_W,
                    SPRITE_H,
                    cfg(Movement::Ground, anchor, 1.0, 3, 0),
                    &mut rng,
                );
                for _ in 0..200 {
                    w.tick(&mut rng);
                }
                w.resize(cols, rows);
                assert_eq!(w.col(), 0, "{anchor:?} at {cols}x{rows} left the screen");
            }
        }
    }

    /// Right-hand anchors spend `offset` on width, so it must not also shift
    /// them vertically off their edge.
    #[test]
    fn right_anchors_ignore_offset_vertically() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut bottom = anchored(Anchor::BottomRight, 15, 1);
        let mut top = anchored(Anchor::TopRight, 15, 1);
        for _ in 0..500 {
            bottom.tick(&mut rng);
            top.tick(&mut rng);
            assert_eq!(bottom.row(), FLOOR, "bottom-right should hug the floor");
            assert_eq!(top.row(), 0, "top-right should hug the top");
        }
    }

    #[test]
    fn free_pets_use_the_vertical_space() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = walker(Movement::Free, 1.0, 3);
        let start = w.row();
        let mut moved_vertically = false;
        for _ in 0..800 {
            w.tick(&mut rng);
            moved_vertically |= w.row() != start;
        }
        assert!(moved_vertically, "free pet never changed row");
    }

    #[test]
    fn pets_stay_inside_the_terminal() {
        let mut rng = SmallRng::seed_from_u64(11);
        for movement in [Movement::Free, Movement::Ground] {
            let mut w = walker(movement, 5.0, 3);
            for _ in 0..4000 {
                w.tick(&mut rng);
                assert!(w.col() <= COLS - SPRITE_W, "col {} out of bounds", w.col());
                assert!(w.row() <= FLOOR, "row {} out of bounds", w.row());
            }
        }
    }

    #[test]
    fn resizing_smaller_keeps_pets_on_screen() {
        let mut rng = SmallRng::seed_from_u64(3);
        let mut w = walker(Movement::Ground, 1.0, 3);
        for _ in 0..50 {
            w.tick(&mut rng);
        }
        w.resize(20, 10);
        assert!(w.col() <= 20 - SPRITE_W);
        assert!(w.row() <= 10 - SPRITE_H - 1);
    }

    #[test]
    fn depth_is_clamped_by_a_short_terminal() {
        let mut rng = SmallRng::seed_from_u64(9);
        let mut w = Walker::new(
            80,
            7,
            SPRITE_W,
            SPRITE_H,
            cfg(Movement::Ground, Anchor::Bottom, 1.0, 6, 0),
            &mut rng,
        );
        for _ in 0..500 {
            w.tick(&mut rng);
            assert!(w.row() <= 7 - SPRITE_H - 1);
        }
    }

    /// Pets share one RNG in the daemon; they must not end up synchronised.
    #[test]
    fn a_crowd_does_not_march_in_lockstep() {
        let mut rng = SmallRng::seed_from_u64(2024);
        let mut crowd: Vec<Walker> = (0..4)
            .map(|_| {
                Walker::new(
                    COLS,
                    ROWS,
                    SPRITE_W,
                    SPRITE_H,
                    cfg(Movement::Ground, Anchor::Bottom, 1.0, 3, 0),
                    &mut rng,
                )
            })
            .collect();

        let mut disagreed = false;
        let mut used_rows = std::collections::HashSet::new();
        for _ in 0..1200 {
            for w in &mut crowd {
                w.tick(&mut rng);
                used_rows.insert(w.row());
            }
            let first = crowd[0].facing_left();
            disagreed |= crowd.iter().any(|w| w.facing_left() != first);
        }

        assert!(disagreed, "all four pets always faced the same way");
        assert!(used_rows.len() > 1, "the crowd never spread across depth rows");
    }

    #[test]
    fn travelled_tracks_columns_walked() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = endless(Movement::Ground, 1.0, 1);
        assert_eq!(w.travelled(), 0.0);

        let mut expected = 0.0;
        let mut prev = w.x;
        for _ in 0..200 {
            w.tick(&mut rng);
            expected += (w.x - prev).abs();
            prev = w.x;
        }
        assert!(
            (w.travelled() - expected).abs() < 0.001,
            "travelled={} expected={expected}",
            w.travelled()
        );
    }
}
