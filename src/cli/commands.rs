use anyhow::{bail, Result};

use crate::{
    config::{self, Anchor, Config, Movement},
    error::PetcliError,
    state::{
        party::Party,
        pet::{Pet, PetStatus},
        pokedex::POKEMON,
    },
};

/// Set which Pokemon is displayed (by name or Pokedex number).
/// Replaces the entire party with one Pokemon.
pub fn set_pokemon(party: &mut Party, input: &str, shiny: bool) -> Result<()> {
    let species_id = resolve_species(input)?;
    let name = pokemon_name(species_id);

    // Clear all slots and put this one in slot 0
    party.slots = Default::default();
    party.slots[0] = Some(Pet::new_alive(species_id, shiny));
    party.active = 0;

    println!(
        "Set to {}{} — run `petcli` to watch it walk!",
        name,
        if shiny { " ✦ (shiny)" } else { "" }
    );
    Ok(())
}

/// Show all Pokemon currently in the party with their slot numbers.
pub fn status(party: &Party) {
    let alive: Vec<_> = party.slots.iter().enumerate()
        .filter_map(|(i, s)| s.as_ref().map(|p| (i, p)))
        .filter(|(_, p)| matches!(p.status, PetStatus::Alive))
        .collect();

    if alive.is_empty() {
        println!("No Pokemon walking. Run: petcli set <name>  or  petcli pokemon");
        return;
    }

    println!("Party ({}/6):", alive.len());
    for (slot_idx, (_, pet)) in alive.iter().enumerate() {
        let shiny = if pet.shiny { " ✦" } else { "" };
        println!(
            "  {}. {}{}",
            slot_idx + 1,
            pet.display_name(),
            shiny,
        );
    }
    println!();
    println!("Use `petcli remove <n>` to remove by number.");
}

/// Add a Pokemon to the next free slot (up to 6 total).
pub fn add_pokemon(party: &mut Party, input: &str, shiny: bool) -> Result<()> {
    let species_id = resolve_species(input)?;
    let name = pokemon_name(species_id);

    party.add_pet(Pet::new_alive(species_id, shiny)).map_err(|e| match e {
        PetcliError::PartyFull => anyhow::anyhow!(
            "Already have 6 Pokemon walking. Use `petcli set <name>` to replace, or `petcli remove <n>` to free a slot."
        ),
        e => e.into(),
    })?;

    println!("Added {}{}!", name, if shiny { " ✦ (shiny)" } else { "" });
    Ok(())
}

/// Remove a Pokemon by its displayed party number (1-based, as shown in status).
pub fn remove_pokemon(party: &mut Party, number: usize) -> Result<()> {
    // Collect alive slots in display order (same order as `status`)
    let alive_slots: Vec<usize> = party.slots.iter().enumerate()
        .filter_map(|(i, s)| s.as_ref().map(|p| (i, p)))
        .filter(|(_, p)| matches!(p.status, PetStatus::Alive))
        .map(|(i, _)| i)
        .collect();

    if number == 0 || number > alive_slots.len() {
        bail!(
            "Invalid number {}. You have {} Pokemon (use `petcli status` to see them).",
            number,
            alive_slots.len()
        );
    }

    let slot_idx = alive_slots[number - 1];
    let name = party.slots[slot_idx]
        .as_ref()
        .map(|p| p.display_name())
        .unwrap_or_default();

    party.slots[slot_idx] = None;

    // Keep active pointing at a valid slot
    if party.active == slot_idx {
        party.active = party.slots.iter().position(|s| s.is_some()).unwrap_or(0);
    }

    println!("Removed {}.", name);
    Ok(())
}

/// Wipe the entire party — removes all Pokemon from the saved state.
pub fn reset_party(party: &mut Party) {
    party.slots = Default::default();
    party.active = 0;
    println!("Party cleared. All Pokemon removed from your terminal.");
    println!("Run `petcli pokemon` to add new ones.");
}

/// Print every setting with its current value and accepted range.
pub fn show_config(cfg: &Config) {
    println!("Settings:");
    println!(
        "  {:<10} {:<10} pace multiplier ({}-{})",
        "speed",
        fmt_speed(cfg.pets.speed),
        fmt_speed(*config::SPEED_RANGE.start()),
        fmt_speed(*config::SPEED_RANGE.end()),
    );
    println!(
        "  {:<10} {:<10} free | ground",
        "movement",
        cfg.pets.movement.as_str(),
    );
    println!(
        "  {:<10} {:<10} sprite width in cells ({}-{})",
        "size",
        cfg.pets.size,
        config::SIZE_RANGE.start(),
        config::SIZE_RANGE.end(),
    );
    println!(
        "  {:<10} {:<10} ground mode: rows deep the strip is ({}-{})",
        "depth",
        cfg.pets.depth,
        config::DEPTH_RANGE.start(),
        config::DEPTH_RANGE.end(),
    );
    println!(
        "  {:<10} {:<10} animation pace multiplier ({}-{})",
        "anim",
        fmt_speed(cfg.pets.anim),
        fmt_speed(*config::ANIM_RANGE.start()),
        fmt_speed(*config::ANIM_RANGE.end()),
    );
    println!(
        "  {:<10} {:<10} bottom | top | prompt",
        "anchor",
        cfg.pets.anchor.as_str(),
    );
    println!();
    println!("Change with `petcli config <key> <value>`, e.g. `petcli config movement ground`.");
    println!("Stored in {}", config::path_for_display());
}

/// Print a single setting's current value, e.g. `speed = 1.0`.
pub fn show_config_key(cfg: &Config, key: &str) -> Result<()> {
    let value = match key.trim().to_ascii_lowercase().as_str() {
        "speed" => fmt_speed(cfg.pets.speed),
        "movement" => cfg.pets.movement.as_str().to_string(),
        "size" => cfg.pets.size.to_string(),
        "depth" => cfg.pets.depth.to_string(),
        "anim" => fmt_speed(cfg.pets.anim),
        "anchor" => cfg.pets.anchor.as_str().to_string(),
        other => bail!("{}", unknown_key(other)),
    };
    println!("{} = {}", key.trim().to_ascii_lowercase(), value);
    Ok(())
}

/// Validate `value` and apply it to `cfg.pets`. Bails without touching `cfg`
/// when the key is unknown or the value is out of range, so the caller only
/// ever saves a config it fully validated.
pub fn set_config(cfg: &mut Config, key: &str, value: &str) -> Result<()> {
    match key.trim().to_ascii_lowercase().as_str() {
        "speed" => match value.trim().parse::<f32>() {
            Ok(v) if config::SPEED_RANGE.contains(&v) => {
                cfg.pets.speed = v;
                println!("speed set to {}", fmt_speed(v));
            }
            _ => bail!(
                "speed must be a number between {} and {} (got \"{value}\")",
                fmt_speed(*config::SPEED_RANGE.start()),
                fmt_speed(*config::SPEED_RANGE.end()),
            ),
        },

        "movement" => match Movement::parse(value) {
            Some(m) => {
                cfg.pets.movement = m;
                println!("movement set to {}", m.as_str());
            }
            None => bail!("movement must be `free` or `ground` (got \"{value}\")"),
        },

        "size" => match value.trim().parse::<u16>() {
            Ok(v) if config::SIZE_RANGE.contains(&v) => {
                cfg.pets.size = v;
                println!("size set to {v}");
            }
            _ => bail!(
                "size must be a whole number between {} and {} (got \"{value}\")",
                config::SIZE_RANGE.start(),
                config::SIZE_RANGE.end(),
            ),
        },

        "depth" => match value.trim().parse::<u16>() {
            Ok(v) if config::DEPTH_RANGE.contains(&v) => {
                cfg.pets.depth = v;
                println!("depth set to {v}");
            }
            _ => bail!(
                "depth must be a whole number between {} and {} (got \"{value}\")",
                config::DEPTH_RANGE.start(),
                config::DEPTH_RANGE.end(),
            ),
        },

        "anim" => match value.trim().parse::<f32>() {
            Ok(v) if config::ANIM_RANGE.contains(&v) => {
                cfg.pets.anim = v;
                println!("anim set to {}", fmt_speed(v));
            }
            _ => bail!(
                "anim must be a number between {} and {} (got \"{value}\")",
                fmt_speed(*config::ANIM_RANGE.start()),
                fmt_speed(*config::ANIM_RANGE.end()),
            ),
        },

        "anchor" => match Anchor::parse(value) {
            Some(a) => {
                cfg.pets.anchor = a;
                println!("anchor set to {}", a.as_str());
            }
            None => bail!("anchor must be `bottom`, `top` or `prompt` (got \"{value}\")"),
        },

        other => bail!("{}", unknown_key(other)),
    }
    Ok(())
}

/// Print all 493 Pokemon in a compact table.
pub fn list_pokemon() {
    let gen_ranges = [
        ("Gen 1 (Kanto)",   1u16..=151u16),
        ("Gen 2 (Johto)",   152..=251),
        ("Gen 3 (Hoenn)",   252..=386),
        ("Gen 4 (Sinnoh)",  387..=493),
    ];

    for (label, range) in &gen_ranges {
        println!("── {} ─────────────────────────────", label);
        const COLS: usize = 4;
        let entries: Vec<(u16, &str)> = POKEMON.iter()
            .filter(|(id, _)| range.contains(id))
            .map(|(id, name)| (*id, *name))
            .collect();

        for row in entries.chunks(COLS) {
            let cells: Vec<String> = row.iter()
                .map(|(id, name)| format!("{id:>3}. {name:<12}"))
                .collect();
            println!("  {}", cells.join("  "));
        }
        println!();
    }

    println!("Usage:");
    println!("  petcli pokemon          — open TUI picker with live preview");
    println!("  petcli add <name/num>   — add directly by name or number");
}

/// Print the shell snippet that reports the prompt's row, so `anchor = prompt`
/// pets know where the prompt is and can walk below it.
pub fn shell_init(shell: Option<&str>) -> Result<()> {
    let shell = match shell {
        Some(s) => s.trim().to_ascii_lowercase(),
        None => match std::env::var("SHELL").ok().and_then(|path| {
            std::path::Path::new(&path)
                .file_name()
                .map(|name| name.to_string_lossy().trim().to_ascii_lowercase())
        }) {
            Some(name) => name,
            None => bail!(
                "could not detect your shell from $SHELL — name it explicitly, \
                 e.g. `petcli shell-init zsh` or `petcli shell-init bash`"
            ),
        },
    };

    let dir = crate::state::persist::prompt_row_dir()?;
    let dir = dir.display().to_string();

    let snippet = match shell.as_str() {
        "zsh" => ZSH_SHELL_INIT.replace("{dir}", &dir),
        "bash" => BASH_SHELL_INIT.replace("{dir}", &dir),
        other => bail!("shell integration supports `zsh` and `bash` (got \"{other}\")"),
    };
    print!("{snippet}");
    Ok(())
}

// ── Internal ──────────────────────────────────────────────────────────────────

/// Speeds always read as decimals: `1` would look like a count, `1.0` reads as
/// a multiplier. Fractions keep their own precision (`1.25` stays `1.25`).
fn fmt_speed(speed: f32) -> String {
    if speed.fract() == 0.0 {
        format!("{speed:.1}")
    } else {
        format!("{speed}")
    }
}

fn unknown_key(key: &str) -> String {
    format!(
        "unknown setting `{key}` — valid keys are `speed`, `movement`, `size`, `depth`, `anim`, `anchor`"
    )
}

/// Load-bearing: written against the daemon's prompt-row reader. `{dir}` is the
/// only placeholder; the shell — not Rust — expands everything else.
const ZSH_SHELL_INIT: &str = r#"# petcli shell integration — reports the prompt row so pets can walk below it.
# Add to ~/.zshrc:  eval "$(petcli shell-init zsh)"
_petcli_prompt_file="{dir}/${TTY:t}"
_petcli_report_prompt_row() {
  [[ -t 1 ]] || return
  local pos row expanded
  local -a plines
  local -i lines
  print -n $'\e[6n' > /dev/tty
  read -s -d 'R' pos < /dev/tty || return
  row=${${pos#*\[}%%;*}
  [[ -n $row ]] || return
  # precmd runs before the prompt is printed, so the cursor is on the prompt's
  # FIRST line. Multi-line prompts (starship's default) need the last one.
  expanded=${(%%)PROMPT}
  plines=( ${(f)expanded} )
  lines=${#plines}
  [[ $expanded == *$'\n' ]] && (( lines++ ))
  (( lines < 1 )) && lines=1
  print -r -- $(( row + lines - 1 )) > "$_petcli_prompt_file"
}
autoload -Uz add-zsh-hook
add-zsh-hook precmd _petcli_report_prompt_row
"#;

const BASH_SHELL_INIT: &str = r#"# petcli shell integration — reports the prompt row so pets can walk below it.
# Add to ~/.bashrc:  eval "$(petcli shell-init bash)"
_petcli_prompt_file="{dir}/$(basename "$(tty 2>/dev/null || echo unknown)")"
_petcli_report_prompt_row() {
  [[ -t 1 ]] || return
  local pos row lines
  printf '\e[6n' > /dev/tty
  IFS= read -rsd R pos < /dev/tty || return
  row="${pos#*[}"
  row="${row%%;*}"
  [[ -n $row ]] || return
  # PROMPT_COMMAND runs before the prompt is printed: count the prompt's lines
  # so a multi-line PS1 reports its last row, not its first.
  lines="${PS1//[!$'\n']/}"
  lines=$(( ${#lines} + 1 ))
  printf '%s\n' "$(( row + lines - 1 ))" > "$_petcli_prompt_file"
}
case "$PROMPT_COMMAND" in
  *_petcli_report_prompt_row*) ;;
  "") PROMPT_COMMAND=_petcli_report_prompt_row ;;
  *) PROMPT_COMMAND="_petcli_report_prompt_row;$PROMPT_COMMAND" ;;
esac
"#;

fn pokemon_name(species_id: u16) -> &'static str {
    POKEMON.iter()
        .find(|(id, _)| *id == species_id)
        .map(|(_, name)| *name)
        .unwrap_or("Unknown")
}

pub fn resolve_species(input: &str) -> Result<u16> {
    let trimmed = input.trim();

    // Try as a Pokedex number first
    if let Ok(n) = trimmed.parse::<u16>() {
        if POKEMON.iter().any(|(id, _)| *id == n) {
            return Ok(n);
        }
        bail!("Pokedex number {} not found (valid range: 1–493).", n);
    }

    // Try by name (case-insensitive, also match normalized forms)
    let query = trimmed.to_lowercase();
    for &(id, name) in POKEMON {
        if name.to_lowercase() == query {
            return Ok(id);
        }
    }

    // Partial match fallback
    let matches: Vec<_> = POKEMON.iter()
        .filter(|(_, name)| name.to_lowercase().starts_with(&query))
        .collect();

    match matches.len() {
        1 => Ok(matches[0].0),
        0 => bail!(
            "Unknown Pokemon {:?}. Run `petcli pokemon` to browse all 493.",
            input
        ),
        _ => {
            let names: Vec<_> = matches.iter().take(5).map(|(_, n)| *n).collect();
            bail!(
                "Ambiguous name {:?} — did you mean: {}{}?",
                input,
                names.join(", "),
                if matches.len() > 5 { ", ..." } else { "" }
            )
        }
    }
}
