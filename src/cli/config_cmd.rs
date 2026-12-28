use crate::cli::args::ConfigAction;
use crate::config::settings::{self, CliOverrides};
use crate::config::state::LocalState;
use crate::sftp::editor as sftp_editor;
use crate::ssh::{options, route};
use crate::ui;

pub fn handle_config_command(
    action: ConfigAction,
    cli_theme: Option<ui::theme::ThemeName>,
    cli_route: Option<route::RoutePolicy>,
    cli_host_key: Option<options::HostKeyPolicy>,
) -> i32 {
    let path = settings::default_config_path();
    match action {
        ConfigAction::Init => match settings::init_config_file(&path) {
            Ok(()) => {
                println!("Created configuration template at {}", path.display());
                0
            }
            Err(msg) => {
                eprintln!("ethyr setup config init: {msg}");
                1
            }
        },
        ConfigAction::Edit => {
            if !path.exists()
                && let Err(msg) = settings::init_config_file(&path)
            {
                eprintln!("ethyr setup config edit: {msg}");
                return 1;
            }
            let configured_editor = settings::load_and_validate(&path)
                .ok()
                .and_then(|c| c.raw.general.editor);
            if let Err(err) = sftp_editor::open_in_editor_with(&path, configured_editor.as_deref())
            {
                eprintln!("ethyr setup config edit: {err}");
                return 1;
            }
            match settings::load_and_validate(&path) {
                Ok(_) => {
                    println!("Configuration valid: {}", path.display());
                    0
                }
                Err(errors) => {
                    eprintln!("Configuration has validation error(s):");
                    for err in &errors {
                        eprintln!("  - {err}");
                    }
                    1
                }
            }
        }
        ConfigAction::Validate => match settings::load_and_validate(&path) {
            Ok(cfg) => {
                if cfg.exists {
                    println!(
                        "OK: {} is valid (no syntax, value, or keybinding errors)",
                        path.display()
                    );
                } else {
                    println!(
                        "OK: {} does not exist yet (using built-in defaults)",
                        path.display()
                    );
                }
                0
            }
            Err(errors) => {
                eprintln!("Configuration validation failed:");
                for err in &errors {
                    eprintln!("  - {err}");
                }
                1
            }
        },
        ConfigAction::Show => match settings::load_and_validate(&path) {
            Ok(cfg) => {
                let (state, presence) = LocalState::load_with_presence();
                let eff = settings::resolve_effective(
                    &cfg,
                    &state,
                    &presence,
                    &CliOverrides {
                        theme: cli_theme,
                        route: cli_route,
                        host_key: cli_host_key,
                    },
                );
                println!("{}", eff.format_show_table());
                0
            }
            Err(errors) => {
                eprintln!("Cannot show effective settings — configuration is invalid:");
                for err in &errors {
                    eprintln!("  - {err}");
                }
                1
            }
        },
    }
}
