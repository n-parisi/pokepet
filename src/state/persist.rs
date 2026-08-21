use std::path::PathBuf;

use anyhow::{Context, Result};
use directories::ProjectDirs;

use super::party::Party;

/// The app's own data directory. `create_dir_all` here is what makes every
/// caller below safe to use without checking.
pub fn data_dir() -> Result<PathBuf> {
    let path = data_dir_named("pokepet")?;
    std::fs::create_dir_all(&path)?;
    Ok(path)
}

fn data_dir_named(app: &str) -> Result<PathBuf> {
    let dirs = ProjectDirs::from("", "", app).context("could not determine data directory")?;
    Ok(dirs.data_dir().to_path_buf())
}

/// This project was called `petcli` before it was called `pokepet`. Saved pets,
/// the sprite cache and the daemon's PID file all live in the data directory, so
/// carry the whole thing over the first time the new binary runs. The PID file
/// coming along means `pokepet stop` can still stop a daemon the old binary
/// started.
///
/// Never clobbers: if the new directory already exists, the old one is left
/// alone for the user to delete.
pub fn migrate_legacy_data_dir() -> Result<bool> {
    let (old, new) = (data_dir_named("petcli")?, data_dir_named("pokepet")?);
    if new.exists() || !old.exists() {
        return Ok(false);
    }
    if let Some(parent) = new.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(&old, &new)
        .with_context(|| format!("moving {} to {}", old.display(), new.display()))?;
    Ok(true)
}

pub fn state_path() -> Result<PathBuf> {
    Ok(data_dir()?.join("state.json"))
}

/// Bumped whenever the sprite pipeline changes what it stores or where it
/// stores it. A cache written by an older build is discarded rather than
/// trusted: v1 caches were poisoned with fallback artwork for every Gen 2–4
/// species, and nothing would ever have re-fetched them.
const SPRITE_CACHE_VERSION: &str = "2";

pub fn sprite_dir() -> Result<PathBuf> {
    let dir = data_dir()?.join("sprites");
    let marker = dir.join("CACHE_VERSION");
    let current = std::fs::read_to_string(&marker).unwrap_or_default();

    if dir.exists() && current.trim() != SPRITE_CACHE_VERSION {
        let _ = std::fs::remove_dir_all(&dir);
    }
    std::fs::create_dir_all(&dir)?;
    if current.trim() != SPRITE_CACHE_VERSION {
        let _ = std::fs::write(&marker, SPRITE_CACHE_VERSION);
    }
    Ok(dir)
}

pub fn load() -> Result<Party> {
    let path = state_path()?;
    if !path.exists() {
        return Ok(Party::new());
    }
    let raw = std::fs::read_to_string(&path)
        .with_context(|| format!("reading state from {}", path.display()))?;
    serde_json::from_str(&raw).context("parsing state.json")
}

pub fn save(party: &Party) -> Result<()> {
    let path = state_path()?;
    let raw = serde_json::to_string_pretty(party)?;
    std::fs::write(&path, raw)
        .with_context(|| format!("writing state to {}", path.display()))
}
