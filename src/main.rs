use anyhow::Result;
use clap::Parser;

use pokepet::{
    cli::{commands, Cli, Commands},
    config,
    renderer::{self, RendererKind},
    state::persist,
    tui::{daemon, picker, run},
};

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    // Hidden daemon mode: spawned by `run::run()`, animates the pet in bg
    if let Some(renderer_flag) = cli.daemon {
        let kind = match renderer_flag.as_str() {
            "kitty"  => RendererKind::Kitty,
            "iterm2" => RendererKind::Iterm2,
            _        => RendererKind::Unicode,
        };
        return daemon::run(kind).await;
    }

    // Carry over anything saved under the project's old name. Must happen
    // before the first read of state or settings, and before the daemon is
    // spawned — never in the daemon itself, which would race the parent.
    migrate_old_name();

    let mut party = persist::load()?;
    let renderer_kind = renderer::detect();

    match cli.command {
        // No subcommand → start/check the daemon
        None => {
            run::run(party, renderer_kind).await?;
        }

        Some(Commands::Set { pokemon, shiny }) => {
            commands::set_pokemon(&mut party, &pokemon, shiny)?;
            persist::save(&party)?;
            run::restart_if_running(&party, renderer_kind).await?;
        }

        Some(Commands::Add { pokemon, shiny }) => {
            match pokemon {
                // `pokepet add pikachu` → add directly by name/number
                Some(name) => commands::add_pokemon(&mut party, &name, shiny)?,
                // Bare `pokepet add` → open the TUI picker (it has its own
                // shiny toggle, so `--shiny` is ignored here)
                None => picker::run(&mut party, renderer_kind).await?,
            }
            persist::save(&party)?;
            run::restart_if_running(&party, renderer_kind).await?;
        }

        Some(Commands::Pokemon) => {
            commands::list_pokemon();
        }

        Some(Commands::Pick) => {
            // Open TUI picker; user may add one or more Pokemon
            picker::run(&mut party, renderer_kind).await?;
            persist::save(&party)?;
            run::restart_if_running(&party, renderer_kind).await?;
        }

        Some(Commands::Remove { number }) => {
            commands::remove_pokemon(&mut party, number)?;
            persist::save(&party)?;
            run::restart_if_running(&party, renderer_kind).await?;
        }

        Some(Commands::Reset) => {
            commands::reset_party(&mut party);
            persist::save(&party)?;
            // Stop the daemon since there's nothing left to show
            run::stop()?;
        }

        Some(Commands::Status) => {
            commands::status(&party);
        }

        Some(Commands::Config { key, value }) => {
            match (key, value) {
                // Bare `pokepet config` → show every setting
                (None, _) => commands::show_config(&config::load()),
                // `pokepet config speed` → show just that one
                (Some(key), None) => commands::show_config_key(&config::load(), &key)?,
                // `pokepet config speed 0.5` → validate, save, apply live
                (Some(key), Some(value)) => {
                    let mut cfg = config::load_for_edit()?;
                    commands::set_config(&mut cfg, &key, &value)?;
                    config::save(&cfg)?;
                    run::restart_if_running(&party, renderer_kind).await?;
                }
            }
        }

        Some(Commands::Stop) => {
            run::stop()?;
        }
    }

    Ok(())
}

/// One-time move of everything the project stored while it was called `petcli`:
/// saved pets, the sprite cache, the daemon's PID file, and hand-edited
/// settings. Failure is not fatal — a fresh party is a far better outcome than
/// refusing to start — but it is worth a word, since the pets would otherwise
/// appear to have been lost.
fn migrate_old_name() {
    match persist::migrate_legacy_data_dir() {
        Ok(true) => println!("Moved your saved pets and sprite cache to the pokepet data directory."),
        Ok(false) => {}
        Err(e) => eprintln!("Could not move the old petcli data directory: {e}"),
    }
    match config::migrate_legacy_config() {
        Ok(true) => println!("Moved your settings to {}.", config::path_for_display()),
        Ok(false) => {}
        Err(e) => eprintln!("Could not move the old petcli config: {e}"),
    }
}
