//! User settings: `config.toml`, read by the daemon at startup and written by
//! `petcli config <key> <value>`.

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

pub const SPEED_RANGE: std::ops::RangeInclusive<f32> = 0.1..=5.0;
pub const SIZE_RANGE: std::ops::RangeInclusive<u16> = 4..=40;
pub const DEPTH_RANGE: std::ops::RangeInclusive<u16> = 1..=6;

fn default_speed() -> f32 {
    1.0
}

fn default_size() -> u16 {
    10
}

fn default_depth() -> u16 {
    3
}

impl Default for PetsConfig {
    fn default() -> Self {
        Self {
            speed: default_speed(),
            movement: Movement::default(),
            size: default_size(),
            depth: default_depth(),
        }
    }
}

/// `0.6f32` widened to f64 is `0.6000000238418579`, which is a horrible thing to
/// find in a file you are meant to edit by hand. Two decimals is finer than the
/// eye can see at 8 fps.
fn serialize_speed<S: serde::Serializer>(speed: &f32, ser: S) -> Result<S::Ok, S::Error> {
    ser.serialize_f64((f64::from(*speed) * 100.0).round() / 100.0)
}

/// `$XDG_CONFIG_HOME/petcli`, else `~/.config/petcli` — including on macOS,
/// where the platform default would bury a hand-editable file in
/// `~/Library/Application Support`. Only non-Unix falls back to the platform
/// directory. (Saved pets, sprites and the PID file are data, not config, and
/// stay where the platform puts them.)
fn config_dir() -> Result<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(xdg).join("petcli"));
    }
    #[cfg(unix)]
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(home).join(".config").join("petcli"));
    }
    Ok(platform_config_dir()?)
}

fn platform_config_dir() -> Result<PathBuf> {
    let dirs = ProjectDirs::from("", "", "petcli").context("could not determine config directory")?;
    Ok(dirs.config_dir().to_path_buf())
}

fn config_path() -> Result<PathBuf> {
    let dir = config_dir()?;
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join("config.toml"))
}

pub fn load() -> Config {
    load_inner().unwrap_or_default()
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
