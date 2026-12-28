mod actions;
mod app;
mod cli;
mod cli_color;
mod completions;
mod config;
mod doctor;
mod editor;
mod fsutil;
mod git;
mod sftp;
mod ssh;
mod text_encoding;
mod tui;
mod ui;

use clap::Parser;

use crate::app::App;
use crate::cli::CliOutcome;
use crate::cli::args::Cli;
use crate::config::settings;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    if let Some(code) = cli::handle_offline(&cli) {
        if code != 0 {
            std::process::exit(code);
        }
        return Ok(());
    }

    // Load & validate optional ~/.config/ethyr/config.toml (Spec §3)
    let config_toml_path = settings::default_config_path();
    let validated_cfg = match settings::load_and_validate(&config_toml_path) {
        Ok(cfg) => cfg,
        Err(errors) => {
            eprintln!("ethyr: invalid configuration file:");
            for err in &errors {
                eprintln!("  - {err}");
            }
            eprintln!("Run `ethyr setup config edit` or `ethyr setup config validate` to repair.");
            std::process::exit(1);
        }
    };

    let needs_local_files = matches!(cli.command, None | Some(cli::args::CliCommand::File { .. }));
    let mut app = App::new_with_local_init(cli.config.clone(), needs_local_files)?;
    app.cli_route_override = cli.route;
    app.cli_host_key_override = cli.host_key;
    app.cli_theme_override = cli.theme;
    app.apply_validated_config(&validated_cfg);

    let ignored_files = config::store::warnings();
    for warning in &ignored_files {
        eprintln!("ethyr: {warning}");
    }

    match cli::dispatch(&mut app, cli.command, &ignored_files).await? {
        CliOutcome::Done => Ok(()),
        CliOutcome::LaunchTui => {
            app.ensure_local_files_loaded();
            tui::run_tui(app, cli.print_dir).await
        }
    }
}
