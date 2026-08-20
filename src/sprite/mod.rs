pub mod fetch;
pub mod gif;
pub mod sheet;

use anyhow::Result;

use self::{
    fetch::fetch_sprite_pair,
    gif::{decode_gif, decode_png},
    sheet::SpriteSheet,
};

/// Load a SpriteSheet with separate idle and walk animations.
/// Downloads from the vscode-pokemon pack, with PokeAPI as fallback.
pub async fn load_sheet(species_id: u16, shiny: bool) -> Result<SpriteSheet> {
    let (idle_bytes, walk_bytes, is_gif, source) = fetch_sprite_pair(species_id, shiny).await?;
    let faces_right = source.faces_right();

    if is_gif {
        let idle = decode_gif(&idle_bytes)?;
        let walk = if let Some(wb) = walk_bytes {
            decode_gif(&wb).unwrap_or_default()
        } else {
            Vec::new()
        };
        Ok(SpriteSheet::new(species_id, shiny, faces_right, idle, walk))
    } else {
        let frames = decode_png(&idle_bytes)?;
        Ok(SpriteSheet::from_single(species_id, shiny, faces_right, frames))
    }
}
