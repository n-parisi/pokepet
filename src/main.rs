use anyhow::Result;
use clap::Parser;

use petcli::{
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
                // `petcli add pikachu` → add directly by name/number
                Some(name) => commands::add_pokemon(&mut party, &name, shiny)?,
                // Bare `petcli add` → open the TUI picker (it has its own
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
                // Bare `petcli config` → show every setting
                (None, _) => commands::show_config(&config::load()),
                // `petcli config speed` → show just that one
                (Some(key), None) => commands::show_config_key(&config::load(), &key)?,
                // `petcli config speed 0.5` → validate, save, apply live
                (Some(key), Some(value)) => {
                    let mut cfg = config::load_for_edit()?;
                    commands::set_config(&mut cfg, &key, &value)?;
                    config::save(&cfg)?;
                    run::restart_if_running(&party, renderer_kind).await?;
                }
            }
        }

        Some(Commands::ShellInit { shell }) => commands::shell_init(shell.as_deref())?,

        Some(Commands::Stop) => {
            run::stop()?;
        }
    }

    Ok(())
}
