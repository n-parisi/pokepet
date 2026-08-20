use std::path::PathBuf;

use anyhow::{Context, Result};
use directories::ProjectDirs;

use super::party::Party;

pub fn data_dir() -> Result<PathBuf> {
    let dirs = ProjectDirs::from("", "", "petcli")
        .context("could not determine data directory")?;
    let path = dirs.data_dir().to_path_buf();
    std::fs::create_dir_all(&path)?;
    Ok(path)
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

/// Where shell integration drops the row its prompt is sitting on, one file per
/// terminal so several sessions never confuse each other.
pub fn prompt_row_dir() -> Result<PathBuf> {
    let dir = data_dir()?.join("prompt");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// The prompt-row file for a given tty (`ttys003`, `pts/4` → `pts-4`).
pub fn prompt_row_path(tty: &str) -> Result<PathBuf> {
    let name = tty.trim_start_matches("/dev/").replace('/', "-");
    Ok(prompt_row_dir()?.join(name))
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
