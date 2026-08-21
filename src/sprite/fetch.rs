use std::path::PathBuf;

use anyhow::Result;

use crate::error::PokepetError;
use crate::state::persist::sprite_dir;

// vscode-pokemon sprite repo (proper idle + walk GIFs, 8fps, 48×48)
const VSPOKE_BASE: &str =
    "https://raw.githubusercontent.com/jakobhoeg/vscode-pokemon/main/media";

// PokeAPI animated Gen 5 sprites (fallback)
const POKEAPI_ANIMATED: &str =
    "https://raw.githubusercontent.com/PokeAPI/sprites/master/sprites/pokemon/versions/generation-v/black-white/animated";

const POKEAPI_STATIC: &str =
    "https://raw.githubusercontent.com/PokeAPI/sprites/master/sprites/pokemon";

/// Normalize a Pokemon name to vscode-pokemon folder naming:
/// lowercase, spaces→hyphens, ♀→f, ♂→m, strip .'
fn normalize_name(name: &str) -> String {
    name.to_lowercase()
        .replace('♀', "f")
        .replace('♂', "m")
        .replace(['.', '\''], "")
        .replace(' ', "-")
}

/// Species whose pack folder cannot be derived from the name alone.
///
/// The vscode-pokemon pack disambiguates gender and form variants with
/// suffixes (`_male`, `_female`, `_plant`, `_west`, `_a`) and spells two
/// species in camelCase (`mimeJr`, `porygonZ`), so plain name normalisation
/// produces a 404 for them. For the multi-form entries we pick the canonical,
/// most recognisable form: Unown A, male Wobbuffet / Heracross / Combee /
/// Hippopotas / Hippowdon, plant-cloak Burmy / Wormadam, west-sea Shellos /
/// Gastrodon. Sorted by species id — looked up with a binary search.
const PACK_FOLDER_OVERRIDES: &[(u16, &str)] = &[
    (29,  "nidoran_female"), // Nidoran♀ — pack spells out the gender
    (32,  "nidoran_male"),   // Nidoran♂
    (122, "mrmime"),         // Mr. Mime — no separator at all
    (201, "unown_a"),        // 28 letter forms; A is canonical
    (202, "wobbuffet_male"),
    (214, "heracross_male"),
    (250, "hooh"),           // Ho-Oh — no hyphen
    (412, "burmy_plant"),
    (413, "wormadam_plant"),
    (415, "combee_male"),
    (422, "shellos_west"),
    (423, "gastrodon_west"),
    (439, "mimeJr"),         // camelCase
    (449, "hippopotas_male"),
    (450, "hippowdon_male"),
    (474, "porygonZ"),       // camelCase
];

/// Pack folder for a species: the override when one exists, else the generic
/// name normalisation (correct for the other 477 species).
///
/// The name comes from the pokedex table rather than from a caller, because a
/// caller once passed the game-sim name — which is Gen 1 only, so every Gen 2–4
/// species asked the pack for a folder called `#157` and quietly got a
/// different art style from the fallback instead.
fn pack_folder(species_id: u16) -> Option<String> {
    if let Ok(i) = PACK_FOLDER_OVERRIDES.binary_search_by_key(&species_id, |&(id, _)| id) {
        return Some(PACK_FOLDER_OVERRIDES[i].1.to_string());
    }
    crate::state::pokedex::name_of(species_id).map(normalize_name)
}

/// Where a sprite came from, which decides which way it faces by default:
/// the pack draws its sprites facing right, PokeAPI's face left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpriteSource {
    Pack,
    PokeApi,
}

impl SpriteSource {
    pub fn faces_right(self) -> bool {
        matches!(self, Self::Pack)
    }
}

fn gen_folder(species_id: u16) -> &'static str {
    match species_id {
        1..=151   => "gen1",
        152..=251 => "gen2",
        252..=386 => "gen3",
        387..=493 => "gen4",
        _         => "gen1",
    }
}

fn vspoke_url(folder: &str, species_id: u16, variant: &str, anim: &str) -> String {
    format!(
        "{}/{}/{}/{}_{}_8fps.gif",
        VSPOKE_BASE,
        gen_folder(species_id),
        folder,
        variant,
        anim
    )
}

fn cache_path(subfolder: &str, filename: &str) -> Result<PathBuf> {
    let dir = sprite_dir()?.join(subfolder);
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(filename))
}

async fn get_bytes(client: &reqwest::Client, url: &str) -> Option<Vec<u8>> {
    let resp = client.get(url).send().await.ok()?;
    if resp.status().is_success() {
        resp.bytes().await.ok().map(|b| b.to_vec())
    } else {
        None
    }
}

/// Returns `(idle_bytes, walk_bytes_opt, is_gif, source)`.
///
/// Strategy (in order):
/// 1. vscode-pokemon repo — separate idle + walk GIFs (Gen 1–4, shiny or not)
/// 2. PokeAPI Gen 5 animated GIF (Gen 5+, or Gen 1–4 not in the pack)
/// 3. PokeAPI static PNG — single frame fallback
pub async fn fetch_sprite_pair(
    species_id: u16,
    shiny: bool,
) -> Result<(Vec<u8>, Option<Vec<u8>>, bool, SpriteSource)> {
    if std::env::var("POKEPET_OFFLINE").is_ok() {
        return Err(PokepetError::Offline.into());
    }

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()?;

    // 1. Try vscode-pokemon (Gen 1–4): animated idle + walk, shiny included
    if let Some(folder) = pack_folder(species_id) {
        let variant   = if shiny { "shiny" } else { "default" };
        let shiny_tag = if shiny { "-shiny" } else { "" };

        let idle_cache =
            cache_path("vspoke", &format!("{}{}-idle.gif", species_id, shiny_tag))?;
        let walk_cache =
            cache_path("vspoke", &format!("{}{}-walk.gif", species_id, shiny_tag))?;

        if idle_cache.exists() {
            let idle = std::fs::read(&idle_cache)?;
            let walk = if walk_cache.exists() {
                Some(std::fs::read(&walk_cache)?)
            } else {
                None
            };
            return Ok((idle, walk, true, SpriteSource::Pack));
        }

        let idle_url = vspoke_url(&folder, species_id, variant, "idle");
        let walk_url = vspoke_url(&folder, species_id, variant, "walk");

        if let Some(idle) = get_bytes(&client, &idle_url).await {
            std::fs::write(&idle_cache, &idle)?;
            let walk = get_bytes(&client, &walk_url).await.map(|w| {
                let _ = std::fs::write(&walk_cache, &w);
                w
            });
            return Ok((idle, walk, true, SpriteSource::Pack));
        }
    }

    // 2. PokeAPI animated Gen 5 GIF
    let anim_suffix = if shiny { "-shiny" } else { "" };
    let anim_cache = cache_path(
        "gen5-animated",
        &format!("{}{}.gif", species_id, anim_suffix),
    )?;

    if anim_cache.exists() {
        let bytes = std::fs::read(&anim_cache)?;
        return Ok((bytes, None, true, SpriteSource::PokeApi));
    }

    let anim_url = if shiny {
        format!("{}/shiny/{}.gif", POKEAPI_ANIMATED, species_id)
    } else {
        format!("{}/{}.gif", POKEAPI_ANIMATED, species_id)
    };

    if let Some(bytes) = get_bytes(&client, &anim_url).await {
        std::fs::write(&anim_cache, &bytes)?;
        return Ok((bytes, None, true, SpriteSource::PokeApi));
    }

    // 3. Static PNG fallback
    let png_cache = cache_path(
        "static",
        &format!("{}{}.png", species_id, anim_suffix),
    )?;

    if png_cache.exists() {
        let bytes = std::fs::read(&png_cache)?;
        return Ok((bytes, None, false, SpriteSource::PokeApi));
    }

    let png_url = if shiny {
        format!("{}/shiny/{}.png", POKEAPI_STATIC, species_id)
    } else {
        format!("{}/{}.png", POKEAPI_STATIC, species_id)
    };

    let bytes = get_bytes(&client, &png_url)
        .await
        .ok_or_else(|| PokepetError::SpriteFetch(format!("no sprite for species {}", species_id)))?;

    std::fs::write(&png_cache, &bytes)?;
    Ok((bytes, None, false, SpriteSource::PokeApi))
}
