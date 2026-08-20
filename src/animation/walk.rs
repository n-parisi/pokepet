use rand::Rng;

use crate::config::{Anchor, Movement};

/// Base pace in columns per tick, before the user's speed multiplier. At 8 fps
/// this is roughly 1.2–3.2 columns per second — a stroll, not a screensaver.
const BASE_SPEED: std::ops::Range<f32> = 0.15..0.40;
/// Rows are taller than columns, so vertical travel is scaled down to keep the
/// apparent speed even in both axes.
const VERTICAL_SCALE: f32 = 0.5;
/// Ticks between direction changes: 1.5–8s at 8 fps. Long enough to read as
/// deliberate walking, short enough that a pet visibly changes its mind.
const NUDGE_TICKS: std::ops::Range<u32> = 12..64;
/// How often a nudge turns a ground pet around rather than just changing pace.
const TURN_CHANCE: f64 = 0.65;
/// How often a ground pet steps to a different depth row.
const DEPTH_CHANGE_CHANCE: f64 = 0.25;
/// How often a nudge makes a pet stop and idle instead of walking on. The sprite
/// sheets ship a separate idle animation; standing still is what plays it.
const PAUSE_CHANCE: f64 = 0.3;
/// How long such a breather lasts: 1–3.5s at 8 fps.
const PAUSE_TICKS: std::ops::Range<u32> = 8..28;

/// Pet movement. In [`Movement::Free`] the pet bounces around its play area; in
/// [`Movement::Ground`] it walks left and right along the area's floor, standing
/// on one of `depth` rows so a crowd does not end up in a single line. The
/// [`Anchor`] decides where that play area is — the bottom of the terminal, the
/// top, or the space below the shell prompt.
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
    mode: Movement,
    anchor: Anchor,
    speed: f32,
    /// First row below the shell prompt, as reported by shell integration.
    /// Zero means "not known", which makes `Anchor::Prompt` behave like `Top`.
    prompt_row: u16,
    /// Ground mode: how many rows deep the walkable strip is.
    depth: u16,
    /// Ground mode: which of those rows this pet is standing on (0 = frontmost).
    band: u16,
    /// Ticks until the next direction change.
    nudge_ticks: u32,
    /// Ticks left standing still, playing the idle animation.
    pause_ticks: u32,
    /// Kept separately from `dx`, which is zero while paused — a resting pet
    /// should still face the way it was heading.
    facing_left: bool,
}

impl Walker {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        term_cols: u16,
        term_rows: u16,
        sprite_cols: u16,
        sprite_rows: u16,
        mode: Movement,
        anchor: Anchor,
        speed: f32,
        depth: u16,
        prompt_row: u16,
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
            mode,
            anchor,
            speed: speed.max(0.001),
            prompt_row,
            depth: depth.max(1),
            band: 0,
            nudge_ticks: rng.gen_range(NUDGE_TICKS),
            pause_ticks: 0,
            facing_left: false,
        };

        walker.x = rng.gen_range(0.0..walker.max_x().max(1.0));
        walker.band = rng.gen_range(0..walker.bands());
        walker.y = match mode {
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

    /// Shell integration reports where the prompt is; the play area follows it.
    pub fn set_prompt_row(&mut self, row: u16) {
        if self.prompt_row == row {
            return;
        }
        self.prompt_row = row;
        if self.anchor == Anchor::Prompt {
            self.y = match self.mode {
                Movement::Ground => self.band_row(),
                Movement::Free => self.y.clamp(self.min_y(), self.max_y()),
            };
        }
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

        let (max_x, max_y, min_y) = (self.max_x(), self.max_y(), self.min_y());

        if self.x <= 0.0 {
            self.x = 0.0;
            self.dx = self.dx.abs();
        } else if self.x >= max_x {
            self.x = max_x;
            self.dx = -self.dx.abs();
        }
        self.travelled += (self.x - before_x).abs();

        match self.mode {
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
            self.nudge_ticks = rng.gen_range(NUDGE_TICKS);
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
        self.y = match self.mode {
            Movement::Free => self.y.clamp(self.min_y(), self.max_y()),
            Movement::Ground => self.band_row(),
        };
    }

    /// Change of mind: stop for a breather, turn around, or change pace. Ground
    /// pets also step between depth rows instead of pacing one line forever.
    fn nudge(&mut self, rng: &mut impl Rng) {
        if rng.gen_bool(PAUSE_CHANCE) {
            self.pause_ticks = rng.gen_range(PAUSE_TICKS);
            return;
        }

        match self.mode {
            Movement::Free => self.pick_direction(rng),
            Movement::Ground => {
                let pace = rng.gen_range(BASE_SPEED) * self.speed;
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
        let pace = rng.gen_range(BASE_SPEED) * self.speed;
        match self.mode {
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
        self.depth.min(room).max(1)
    }

    /// Row this pet stands on. Band 0 is the edge the pets are anchored to;
    /// higher bands sit further "back" — upwards from the bottom, downwards from
    /// the top or from the prompt.
    fn band_row(&self) -> f32 {
        let band = f32::from(self.band.min(self.bands().saturating_sub(1)));
        match self.effective_anchor() {
            Anchor::Bottom => self.max_y() - band,
            Anchor::Top | Anchor::Prompt => (self.min_y() + band).min(self.max_y()),
        }
    }

    /// Topmost row a sprite may occupy: the prompt's next line when anchored to
    /// the prompt, otherwise the top of the terminal.
    fn min_y(&self) -> f32 {
        match self.effective_anchor() {
            Anchor::Bottom | Anchor::Top => 0.0,
            Anchor::Prompt => f32::from(self.prompt_row).min(self.max_y()),
        }
    }

    /// `Anchor::Prompt` needs both a known prompt row and enough room beneath it
    /// for a sprite; otherwise the pets would be squeezed onto the prompt they
    /// are supposed to stay clear of, so they go to the top instead.
    fn effective_anchor(&self) -> Anchor {
        if self.anchor != Anchor::Prompt {
            return self.anchor;
        }
        let floor = self.term_rows.saturating_sub(self.sprite_rows.saturating_add(1));
        if self.prompt_row > 0 && self.prompt_row <= floor {
            Anchor::Prompt
        } else {
            Anchor::Top
        }
    }

    fn max_x(&self) -> f32 {
        self.term_cols.saturating_sub(self.sprite_cols) as f32
    }

    /// Bottom limit leaves the last row free for the hint line.
    fn max_y(&self) -> f32 {
        self.term_rows
            .saturating_sub(self.sprite_rows.saturating_add(1)) as f32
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
    /// Bottom row a sprite can occupy: rows, minus its height, minus the hint row.
    const FLOOR: u16 = ROWS - SPRITE_H - 1;

    fn walker(mode: Movement, speed: f32, depth: u16) -> Walker {
        anchored(mode, Anchor::Bottom, speed, depth, 0)
    }

    fn anchored(mode: Movement, anchor: Anchor, speed: f32, depth: u16, prompt_row: u16) -> Walker {
        // Same seed for every walker so the varied parameter is the only variable.
        let mut rng = SmallRng::seed_from_u64(42);
        Walker::new(
            COLS, ROWS, SPRITE_W, SPRITE_H, mode, anchor, speed, depth, prompt_row, &mut rng,
        )
    }

    /// A terminal wide enough that no wall is ever reached, so any turn must come
    /// from the pet changing its own mind.
    fn endless(mode: Movement, speed: f32, seed: u64) -> Walker {
        let mut w = Walker::new(
            4000,
            ROWS,
            SPRITE_W,
            SPRITE_H,
            mode,
            Anchor::Bottom,
            speed,
            1,
            0,
            &mut SmallRng::seed_from_u64(seed),
        );
        w.x = 2000.0;
        w
    }

    /// Distance covered horizontally over `ticks`. Runs in a deliberately huge
    /// terminal: a wall bounce clamps the position and would swallow exactly the
    /// travel this measures.
    fn travel(mode: Movement, speed: f32, ticks: u32) -> f32 {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = endless(mode, speed, 42);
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
        // Same seed, same headings: distance should track the multiplier.
        assert!((normal / slow - 2.0).abs() < 0.01, "slow={slow} normal={normal}");
        assert!((fast / normal - 2.0).abs() < 0.01, "normal={normal} fast={fast}");
    }

    #[test]
    fn ground_pets_turn_around_without_needing_a_wall() {
        // Wide terminal so no wall is ever reached: any turn must come from the
        // pet changing its own mind.
        let mut rng = SmallRng::seed_from_u64(5);
        let mut w = endless(Movement::Ground, 1.0, 1);
        let start_facing = w.facing_left();

        let mut turned_at = None;
        for tick in 0..240 {
            w.tick(&mut rng);
            if w.facing_left() != start_facing {
                turned_at = Some(tick);
                break;
            }
        }

        let turned_at = turned_at.expect("ground pet never turned around in 30s");
        assert!(
            turned_at <= 160,
            "first turn took {turned_at} ticks — too long to look alive"
        );
    }

    #[test]
    fn ground_pets_face_both_ways_over_time() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = walker(Movement::Ground, 1.0, 1);
        let (mut left, mut right) = (0u32, 0u32);
        for _ in 0..2000 {
            w.tick(&mut rng);
            if w.facing_left() {
                left += 1;
            } else {
                right += 1;
            }
        }
        assert!(left > 0 && right > 0, "only ever faced one way: l={left} r={right}");
    }

    #[test]
    fn ground_pets_stay_within_the_depth_strip() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = walker(Movement::Ground, 1.0, 3);
        let mut rows = std::collections::HashSet::new();
        for _ in 0..4000 {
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
    fn depth_one_pins_pets_to_the_floor() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = walker(Movement::Ground, 1.0, 1);
        for _ in 0..500 {
            w.tick(&mut rng);
            assert_eq!(w.row(), FLOOR, "depth 1 should be a single line");
        }
    }

    #[test]
    fn free_pets_use_the_vertical_space() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = walker(Movement::Free, 1.0, 3);
        let start = w.row();
        let mut moved_vertically = false;
        for _ in 0..400 {
            w.tick(&mut rng);
            moved_vertically |= w.row() != start;
        }
        assert!(moved_vertically, "free pet never changed row");
    }

    #[test]
    fn pets_stay_inside_the_terminal() {
        let mut rng = SmallRng::seed_from_u64(11);
        for mode in [Movement::Free, Movement::Ground] {
            let mut w = walker(mode, 5.0, 3); // max speed: most likely to overshoot
            for _ in 0..2000 {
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
    fn pets_pause_to_idle_and_then_carry_on() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = walker(Movement::Ground, 1.0, 3);
        let (mut walked, mut rested) = (false, false);
        for _ in 0..2000 {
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

    #[test]
    fn a_resting_pet_holds_still_and_keeps_facing() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = walker(Movement::Ground, 1.0, 1);

        // Walk until the first breather starts.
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

    /// Pets share one RNG in the daemon; they must not end up synchronised,
    /// which is what makes a party look like a marching band.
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
                    Movement::Ground,
                    Anchor::Bottom,
                    1.0,
                    3,
                    0,
                    &mut rng,
                )
            })
            .collect();

        let mut disagreed = false;
        let mut used_rows = std::collections::HashSet::new();
        for _ in 0..600 {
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

    /// A short terminal cannot honour a deep strip; pets must not walk off the top.
    #[test]
    fn depth_is_clamped_by_a_short_terminal() {
        let mut rng = SmallRng::seed_from_u64(9);
        let mut w = Walker::new(
            80,
            7,
            SPRITE_W,
            SPRITE_H,
            Movement::Ground,
            Anchor::Bottom,
            1.0,
            6,
            0,
            &mut rng,
        );
        for _ in 0..500 {
            w.tick(&mut rng);
            assert!(w.row() <= 7 - SPRITE_H - 1);
        }
    }

    #[test]
    fn top_anchor_keeps_pets_off_the_prompt() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = anchored(Movement::Ground, Anchor::Top, 1.0, 3, 0);
        for _ in 0..2000 {
            w.tick(&mut rng);
            assert!(
                w.row() < 3,
                "top-anchored pet wandered down to row {} (strip is 3 deep)",
                w.row()
            );
        }
    }

    #[test]
    fn prompt_anchor_walks_below_the_prompt() {
        let prompt_row = 8; // shell reported its prompt on line 8 (1-based)
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = anchored(Movement::Ground, Anchor::Prompt, 1.0, 3, prompt_row);
        for _ in 0..2000 {
            w.tick(&mut rng);
            assert!(
                w.row() >= prompt_row,
                "pet at row {} climbed onto the prompt at {prompt_row}",
                w.row()
            );
            assert!(w.row() <= FLOOR, "pet at row {} fell past the floor", w.row());
        }
    }

    #[test]
    fn prompt_anchor_follows_the_prompt_down_the_screen() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = anchored(Movement::Ground, Anchor::Prompt, 1.0, 1, 4);
        for _ in 0..40 {
            w.tick(&mut rng);
        }
        assert_eq!(w.row(), 4);

        // A command scrolled the prompt further down; the pets should move with it.
        w.set_prompt_row(11);
        assert_eq!(w.row(), 11);
        for _ in 0..40 {
            w.tick(&mut rng);
            assert_eq!(w.row(), 11, "pet did not follow the prompt");
        }
    }

    /// With the prompt at the very bottom there is no room underneath, so pets
    /// go to the top rather than sitting on top of the prompt.
    #[test]
    fn prompt_anchor_falls_back_to_the_top_when_there_is_no_room() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = anchored(Movement::Ground, Anchor::Prompt, 1.0, 1, ROWS - 1);
        for _ in 0..500 {
            w.tick(&mut rng);
            assert_eq!(w.row(), 0, "expected the top strip as a fallback");
        }
    }

    /// An unknown prompt row (no shell integration installed) must not park pets
    /// at row 0 forever *and* must not crash — it behaves like `top`.
    #[test]
    fn prompt_anchor_without_shell_integration_behaves_like_top() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = anchored(Movement::Ground, Anchor::Prompt, 1.0, 2, 0);
        for _ in 0..500 {
            w.tick(&mut rng);
            assert!(w.row() < 2);
        }
    }

    #[test]
    fn travelled_tracks_columns_walked() {
        let mut rng = SmallRng::seed_from_u64(7);
        let mut w = endless(Movement::Ground, 1.0, 1);
        assert_eq!(w.travelled(), 0.0);

        let mut expected = 0.0;
        let mut prev = w.x;
        for _ in 0..100 {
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
