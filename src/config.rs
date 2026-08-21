//! User settings: `config.toml`, read by the daemon at startup and written by
//! `pokepet config <key> <value>`.

use std::path::PathBuf;

use anyhow::{Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub pets: PetsConfig,
}

/// How the pets move around, how fast, and how big they are drawn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PetsConfig {
    /// Pace multiplier: 1.0 is the default stroll, 0.5 half speed, 2.0 double.
    #[serde(default = "default_speed", serialize_with = "serialize_speed")]
    pub speed: f32,
    /// `free` bounces around the whole terminal, `ground` walks the bottom row.
    #[serde(default)]
    pub movement: Movement,
    /// Sprite width in terminal cells. Height follows from the terminal's cell
    /// aspect ratio so sprites stay square.
    #[serde(default = "default_size")]
    pub size: u16,
    /// Ground mode only: how many rows deep the walkable strip is, so a crowd
    /// stands at varying depths instead of in one line.
    #[serde(default = "default_depth")]
    pub depth: u16,
    /// Animation pace multiplier. The walk cycle is driven by distance walked,
    /// so it already slows down with `speed`; this is the extra dial for how
    /// busy the legs look.
    #[serde(default = "default_anim", serialize_with = "serialize_speed")]
    pub anim: f32,
    /// Which edge of the terminal the pets belong to.
    #[serde(default)]
    pub anchor: Anchor,
    /// What `offset` adjusts depends on the anchor: see [`Anchor`].
    #[serde(default)]
    pub offset: i16,
}

/// Which part of the terminal the pets keep to.
///
/// The full-width anchors use the whole width and spend `offset` on the
/// vertical: rows in from their edge. The right-hand anchors instead confine
/// pets to a band against the right edge — half the terminal by default — and
/// spend `offset` on that band's width, so it can be widened or narrowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Anchor {
    /// Full width, along the bottom — where your prompt usually is.
    #[default]
    Bottom,
    /// Full width, along the top.
    Top,
    /// Bottom right corner, in a band half the terminal wide.
    BottomRight,
    /// Top right corner, in a band half the terminal wide.
    TopRight,
}

impl Anchor {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().replace('_', "-").as_str() {
            "bottom" => Some(Self::Bottom),
            "top" => Some(Self::Top),
            "bottom-right" => Some(Self::BottomRight),
            "top-right" => Some(Self::TopRight),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bottom => "bottom",
            Self::Top => "top",
            Self::BottomRight => "bottom-right",
            Self::TopRight => "top-right",
        }
    }

    /// True for the anchors that sit along the bottom rather than the top.
    pub fn is_bottom(self) -> bool {
        matches!(self, Self::Bottom | Self::BottomRight)
    }

    /// True for the anchors that keep to a band on the right.
    pub fn is_right(self) -> bool {
        matches!(self, Self::BottomRight | Self::TopRight)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Movement {
    /// 2D bounce across the whole terminal.
    #[default]
    Free,
    /// Pinned to the bottom, walking left and right only.
    Ground,
}

impl Movement {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "free" => Some(Self::Free),
            "ground" => Some(Self::Ground),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Free => "free",
            Self::Ground => "ground",
        }
    }
}

/// Speed goes far below 1.0 on purpose: a barely-creeping pet reads as ambient
/// rather than as motion demanding attention.
pub const SPEED_RANGE: std::ops::RangeInclusive<f32> = 0.02..=5.0;
pub const SIZE_RANGE: std::ops::RangeInclusive<u16> = 4..=40;
pub const DEPTH_RANGE: std::ops::RangeInclusive<u16> = 1..=6;
pub const ANIM_RANGE: std::ops::RangeInclusive<f32> = 0.1..=3.0;
/// Offset is in rows for the full-width anchors and in columns for the
/// right-hand ones, where a negative value narrows the band below half.
pub const OFFSET_RANGE: std::ops::RangeInclusive<i16> = -40..=40;

fn default_speed() -> f32 {
    1.0
}

fn default_size() -> u16 {
    10
}

fn default_depth() -> u16 {
    3
}

fn default_anim() -> f32 {
    1.0
}

impl Default for PetsConfig {
    fn default() -> Self {
        Self {
            speed: default_speed(),
            movement: Movement::default(),
            size: default_size(),
            depth: default_depth(),
            anim: default_anim(),
            anchor: Anchor::default(),
            offset: 0,
        }
    }
}

/// `0.6f32` widened to f64 is `0.6000000238418579`, which is a horrible thing to
/// find in a file you are meant to edit by hand. Two decimals is finer than the
/// eye can see at 8 fps.
fn serialize_speed<S: serde::Serializer>(speed: &f32, ser: S) -> Result<S::Ok, S::Error> {
    ser.serialize_f64((f64::from(*speed) * 100.0).round() / 100.0)
}

/// `$XDG_CONFIG_HOME/pokepet`, else `~/.config/pokepet` — including on macOS,
/// where the platform default would bury a hand-editable file in
/// `~/Library/Application Support`. Only non-Unix falls back to the platform
/// directory. (Saved pets, sprites and the PID file are data, not config, and
/// stay where the platform puts them.)
fn config_dir() -> Result<PathBuf> {
    config_dir_named("pokepet")
}

fn config_dir_named(app: &str) -> Result<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(xdg).join(app));
    }
    #[cfg(unix)]
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(home).join(".config").join(app));
    }
    platform_config_dir_named(app)
}

fn platform_config_dir() -> Result<PathBuf> {
    platform_config_dir_named("pokepet")
}

fn platform_config_dir_named(app: &str) -> Result<PathBuf> {
    let dirs = ProjectDirs::from("", "", app).context("could not determine config directory")?;
    Ok(dirs.config_dir().to_path_buf())
}

/// Settings written under the old `petcli` name. Moved rather than copied, so
/// there is one file to edit afterwards — but never over the top of a config
/// that already exists here.
pub fn migrate_legacy_config() -> Result<bool> {
    let new = config_path()?;
    if new.exists() {
        return Ok(false);
    }
    for dir in [config_dir_named("petcli")?, platform_config_dir_named("petcli")?] {
        let old = dir.join("config.toml");
        if old.exists() {
            std::fs::rename(&old, &new)
                .with_context(|| format!("moving {} to {}", old.display(), new.display()))?;
            // Leaving an empty `petcli` directory behind in ~/.config forever is
            // just litter; it fails harmlessly if anything else is in there.
            let _ = std::fs::remove_dir(&dir);
            return Ok(true);
        }
    }
    Ok(false)
}

fn config_path() -> Result<PathBuf> {
    let dir = config_dir()?;
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join("config.toml"))
}

/// Lenient load for the daemon: a broken file must not stop the pets, so it
/// falls back to defaults.
pub fn load() -> Config {
    load_inner().unwrap_or_default()
}

/// Strict load for anything that will write the file back. Saving a defaulted
/// config over a file we failed to parse would silently throw away settings the
/// user typed by hand, so refuse instead.
pub fn load_for_edit() -> Result<Config> {
    load_inner().with_context(|| {
        format!(
            "refusing to overwrite {} — fix or delete it first",
            path_for_display()
        )
    })
}

fn load_inner() -> Result<Config> {
    let path = config_path()?;
    if path.exists() {
        let raw = std::fs::read_to_string(&path)?;
        return toml::from_str(&raw).context("parsing config.toml");
    }

    // Settings written before the move to ~/.config: read them once, then leave
    // a copy in the new location so the next edit lands where it is documented.
    let legacy = platform_config_dir().map(|d| d.join("config.toml"));
    if let Ok(legacy) = legacy {
        if legacy.exists() {
            let raw = std::fs::read_to_string(&legacy)?;
            let config: Config = toml::from_str(&raw).context("parsing legacy config.toml")?;
            let _ = save(&config);
            return Ok(config);
        }
    }

    Ok(Config::default())
}

pub fn save(config: &Config) -> Result<()> {
    let path = config_path()?;
    let raw = toml::to_string_pretty(config)?;
    std::fs::write(path, raw)?;
    Ok(())
}

/// Where settings live, for messages to the user.
pub fn path_for_display() -> String {
    config_dir()
        .map(|d| d.join("config.toml").display().to_string())
        .unwrap_or_else(|_| "config.toml".to_string())
}
