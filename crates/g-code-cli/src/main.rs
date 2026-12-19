//! CLI, Setup Wizard, Doctor diagnostics, Installer, and Chat TUI entrypoint for `g-code`.

mod doctor;
mod installer;

use std::io::Write;
use std::path::Path;

use g_code_core::config::load_dotenv_file;
use g_code_core::updater::{
    DEFAULT_RELEASE_REPO, UpdateCheckResult, check_for_update, download_and_verify_release,
    save_release_notes_after_update,
};
use g_code_core::{
    AppConfig, AppPaths, AuthStore, CompletionRequest, HttpPool, Message, PermissionMode,
    ProviderEvent, StreamAccumulator, build_provider,
};
use g_code_tui::TuiLaunchOptions;

#[derive(Debug, PartialEq, Eq)]
enum CliAction {
    Help,
    Version,
    InvalidArg(String),
    Doctor,
    Update,
    Install,
    Uninstall,
    Setup,
    Tui {
        target: Option<String>,
        secret_mode: bool,
        continue_latest: bool,
        open_sessions: bool,
        resume_id: Option<String>,
        disable_update_check: bool,
        permission_mode: PermissionMode,
    },
    OneShot {
        target: String,
        prompt: String,
    },
}

fn parse_args(args: &[String]) -> CliAction {
    if args.is_empty() {
        return CliAction::Tui {
            target: None,
            secret_mode: false,
            continue_latest: false,
            open_sessions: false,
            resume_id: None,
            disable_update_check: false,
            permission_mode: PermissionMode::Auto,
        };
    }

    if args.iter().any(|a| matches!(a.as_str(), "--help" | "-h")) || args[0] == "help" {
        return CliAction::Help;
    }

    match args[0].as_str() {
        "--version" | "-V" => return CliAction::Version,
        "doctor" => return CliAction::Doctor,
        "update" => return CliAction::Update,
        "install" => return CliAction::Install,
        "uninstall" => return CliAction::Uninstall,
        "setup" => return CliAction::Setup,
        _ => {}
    }

    let mut secret_mode = false;
    let mut continue_latest = false;
    let mut open_sessions = false;
    let mut resume_id: Option<String> = None;
    let mut disable_update_check = false;
    let mut permission_mode = PermissionMode::Auto;
    let mut positionals: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--secret" | "--incognito" | "--no-save" => secret_mode = true,
            "--no-update-check" => disable_update_check = true,
            "--ask" => permission_mode = PermissionMode::Ask,
            "--auto" => permission_mode = PermissionMode::Auto,
            "--yolo" => permission_mode = PermissionMode::Yolo,
            "-c" | "--continue" => continue_latest = true,
            "-r" | "--resume" => {
                if let Some(next) = args.get(i + 1) {
                    if !next.starts_with('-') {
                        resume_id = Some(next.clone());
                        i += 1;
                    } else {
                        open_sessions = true;
                    }
                } else {
                    open_sessions = true;
                }
            }
            arg => {
                if positionals.is_empty() && arg.starts_with('-') {
                    return CliAction::InvalidArg(arg.to_string());
                }
                positionals.push(arg.to_string());
            }
        }
        i += 1;
    }

    if positionals.len() >= 2
        && !secret_mode
        && !continue_latest
        && !open_sessions
        && resume_id.is_none()
        && permission_mode == PermissionMode::Auto
    {
        return CliAction::OneShot {
            target: positionals[0].clone(),
            prompt: positionals[1..].join(" "),
        };
    }

    CliAction::Tui {
        target: positionals.into_iter().next(),
        secret_mode,
        continue_latest,
        open_sessions,
        resume_id,
        disable_update_check,
        permission_mode,
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let action = parse_args(&args);

    match action {
        CliAction::Help => {
            print_help();
            return;
        }
        CliAction::Version => {
            println!("g-code v{}", g_code_tui::version());
            return;
        }
        CliAction::InvalidArg(flag) => {
            eprintln!("Unknown option '{flag}'. Run `g-code --help` for usage.");
            std::process::exit(2);
        }
        CliAction::Uninstall => {
            let paths = AppPaths::detect();
            match installer::uninstall_self(&paths) {
                Ok(()) => println!("Uninstalled g-code from {}.", paths.install_dir.display()),
                Err(err) => {
                    eprintln!("Uninstall failed: {err}");
                    std::process::exit(1);
                }
            }
            return;
        }
        _ => {}
    }

    let paths = AppPaths::detect();
    installer::cleanup_stale_old_binary(&paths);

    if matches!(action, CliAction::Update) {
        let code = run_cli_update(&paths).await;
        std::process::exit(code);
    }

    let installed_now = if matches!(action, CliAction::Tui { .. }) {
        installer::maybe_prompt_first_boot_install(&paths)
    } else {
        false
    };

    if matches!(action, CliAction::Install) {
        match installer::install_self(&paths) {
            Ok(outcome) => {
                if outcome.replaced_existing {
                    println!(
                        "Replaced existing g-code binary at {}",
                        outcome.dest.display()
                    );
                } else {
                    println!("Installed g-code to {}", outcome.dest.display());
                }
                if outcome.path_updated {
                    println!("Added to User PATH. New terminals can run `g-code` from anywhere.");
                } else {
                    println!(
                        "PATH already includes '{}' (skipped PATH update).",
                        outcome
                            .dest
                            .parent()
                            .unwrap_or(&paths.install_dir)
                            .display()
                    );
                }
                println!("Run `g-code setup` or `g-code` from any new terminal.");
            }
            Err(err) => {
                eprintln!("Install failed: {err}");
                std::process::exit(1);
            }
        }
        let cfg = AppConfig::load_from_paths(&paths).unwrap_or_default();
        let dotenv = load_dotenv_file(Path::new(".env"));
        let auth = AuthStore::load(&paths.auth_file()).unwrap_or_default();
        if cfg.has_any_configured_key(&dotenv, &auth) {
            return;
        }
        let opts = TuiLaunchOptions {
            open_setup_on_start: true,
            ..Default::default()
        };
        if let Err(err) = g_code_tui::run_tui(cfg, dotenv, auth, paths, opts).await {
            eprintln!("TUI error: {err}");
            std::process::exit(1);
        }
        return;
    }

    let config = AppConfig::load_from_paths(&paths).unwrap_or_else(|err| {
        eprintln!("Warning: failed to read global config.toml ({err}); using defaults.");
        AppConfig::default()
    });
    let dotenv = load_dotenv_file(Path::new(".env"));
    let auth = AuthStore::load(&paths.auth_file()).unwrap_or_default();

    match action {
        CliAction::Doctor => {
            let code = doctor::run_doctor(&config, &dotenv, &auth, &paths).await;
            std::process::exit(code);
        }
        CliAction::Setup => {
            let opts = TuiLaunchOptions {
                open_setup_on_start: true,
                ..Default::default()
            };
            if let Err(err) = g_code_tui::run_tui(config, dotenv, auth, paths, opts).await {
                eprintln!("TUI error: {err}");
                std::process::exit(1);
            }
        }
        CliAction::Tui {
            target,
            secret_mode,
            continue_latest,
            open_sessions,
            resume_id,
            disable_update_check,
            permission_mode,
        } => {
            let no_keys = !config.has_any_configured_key(&dotenv, &auth);
            let opts = TuiLaunchOptions {
                initial_target: target,
                secret_mode,
                continue_latest,
                open_sessions_on_start: open_sessions,
                resume_session_id: resume_id,
                open_setup_on_start: installed_now || no_keys,
                disable_update_check,
                permission_mode,
            };
            if let Err(err) = g_code_tui::run_tui(config, dotenv, auth, paths, opts).await {
                eprintln!("TUI error: {err}");
                std::process::exit(1);
            }
        }
        CliAction::OneShot { target, prompt } => {
            run_one_shot(&config, &dotenv, &auth, &target, prompt).await;
        }
        CliAction::Help
        | CliAction::Version
        | CliAction::InvalidArg(_)
        | CliAction::Install
        | CliAction::Uninstall
        | CliAction::Update => {}
    }
}

async fn run_one_shot(
    config: &AppConfig,
    dotenv: &std::collections::BTreeMap<String, String>,
    auth: &AuthStore,
    target: &str,
    prompt: String,
) {
    let (name, profile, model) = match config.resolve_target(Some(target)) {
        Ok(resolved) => resolved,
        Err(err) => {
            eprintln!("Configuration error: {err}");
            std::process::exit(1);
        }
    };

    let (api_key, _) = match profile.resolve_api_key_with_sources(name, dotenv, auth) {
        Ok(resolved) => resolved,
        Err(err) => {
            eprintln!("{err} (run `g-code setup` to configure)");
            std::process::exit(1);
        }
    };

    let pool = HttpPool::new();
    let provider = build_provider(name, &pool, profile.clone(), api_key);

    let req = CompletionRequest::new(model.clone(), vec![Message::user(prompt)])
        .with_system("You are g-code, a concise Rust coding assistant.");

    let mut stream = match provider.stream_chat(req).await {
        Ok(stream) => stream,
        Err(err) => {
            eprintln!("Request failed: {err}");
            std::process::exit(1);
        }
    };

    let mut acc = StreamAccumulator::new();
    let mut printed_thinking = false;
    let mut printed_text = false;
    let mut usage = None;
    let mut stop_reason = None;

    while let Some(item) = stream.recv().await {
        let event = match item {
            Ok(ev) => ev,
            Err(err) => {
                eprintln!("\nStream error: {err}");
                std::process::exit(1);
            }
        };
        acc.push(&event);

        match event {
            ProviderEvent::ThinkingDelta(delta) => {
                if !printed_thinking {
                    print!("[thinking] ");
                    printed_thinking = true;
                }
                print!("{delta}");
                let _ = std::io::stdout().flush();
            }
            ProviderEvent::TextDelta(delta) => {
                if printed_thinking && !printed_text {
                    println!();
                }
                printed_text = true;
                print!("{delta}");
                let _ = std::io::stdout().flush();
            }
            ProviderEvent::Usage(u) => usage = Some(u),
            ProviderEvent::Done(reason) => stop_reason = Some(reason),
            ProviderEvent::ToolCallStart { name, .. } => {
                println!("\n[tool_call] {name}");
            }
            ProviderEvent::ToolCallArgsDelta { .. } => {}
        }
    }

    println!();
    if let Err(err) = acc.finish() {
        eprintln!("Failed to finalize message: {err}");
        std::process::exit(1);
    }
    if let (Some(u), Some(reason)) = (usage, stop_reason) {
        eprintln!(
            "[{name}:{model} | stop={reason:?} | in={} out={}]",
            u.input_tokens, u.output_tokens
        );
    }
}

fn print_help() {
    println!("g-code v{}", g_code_tui::version());
    println!("Lightweight Rust coding agent CLI & TUI\n");
    println!("Usage:");
    println!("  g-code [OPTIONS] [profile[:model]]     Launch interactive Chat TUI");
    println!("  g-code <COMMAND>                       Run a CLI subcommand");
    println!("  g-code <profile[:model]> <prompt...>   Run one-shot streaming CLI query\n");
    println!("Commands:");
    println!("  setup       Open interactive Provider, Default Model & API Key Setup Wizard");
    println!("  doctor      Check config/data paths, API keys, and live provider connectivity");
    println!("  update      Check GitHub Releases, auto-install newer version, and report result");
    println!("  install     Install/replace g-code.exe and register User PATH if missing");
    println!("  uninstall   Remove installed g-code.exe and clean up User PATH");
    println!("  help        Show this CLI help message\n");
    println!("Options:");
    println!("  -h, --help                 Show this help message and exit");
    println!("  -V, --version              Print version and exit");
    println!(
        "  -c, --continue             Resume the latest saved chat globally (in its directory)"
    );
    println!("  -r, --resume [id]          Open Session Picker or resume a specific session ID");
    println!("      --secret               Secret Mode (stealth theme, no disk history)");
    println!("      --ask                  Prompt before workspace writes/edits and shell commands");
    println!("      --auto                 Auto-approve workspace writes/edits (default; Ask on shell)");
    println!("      --yolo                 Auto-approve all workspace tools & shell commands");
    println!("      --no-update-check      Skip background GitHub release check on startup\n");
    println!("TUI Slash Commands:");
    println!("  /ask /auto /yolo  Switch tool permission policy at any time");
    println!("  /new, /clear   Start a new chat (resets to global default model)");
    println!("  /compact       Summarize older context turns (/compact [focus])");
    println!("  /model         Open searchable Provider + Model switcher (Ctrl+M)");
    println!("  /mcp           Inspect rmcp MCP servers, workspace trust, and tools");
    println!("  /skills        Browse & invoke local/global SKILL.md skills");
    println!("  /image <path>  Attach an image file (or paste via Ctrl+V / drag-drop)");
    println!("  /sessions      Resume or delete saved chats (Ctrl+S)");
    println!("  /services      Inspect, restart, or stop background services");
    println!("  /setup         Configure providers, test keys, or set default model");
    println!("  /secret        Toggle Secret Mode (or /normal / Ctrl+P to exit)");
    println!("  /sound         Toggle notification sounds (/sound [on|off|test|status])");
    println!("  /thinking      Expand or minimize thinking blocks (Ctrl+T)");
    println!("  /whatsnew      Show What's New release notes for this version");
    println!("  /update        Check for a newer release, install it, and restart");
    println!("  /help          Open Options & Shortcuts dialog (Ctrl+H / F1)");
    println!("  /exit, /quit   Exit g-code (Ctrl+C)\n");
    println!("Examples:");
    println!("  g-code");
    println!("  g-code -c");
    println!("  g-code --secret");
    println!("  g-code openrouter \"Explain ownership in Rust\"");
}

async fn run_cli_update(paths: &AppPaths) -> i32 {
    let current = g_code_tui::version();
    println!("Checking GitHub Releases for updates (current v{current})...");
    let pool = HttpPool::new();
    match check_for_update(&pool, DEFAULT_RELEASE_REPO, current).await {
        Ok(UpdateCheckResult::UpToDate) => {
            println!("g-code v{current} is already up to date.");
            0
        }
        Ok(UpdateCheckResult::UpdateAvailable(release)) => {
            println!(
                "New release available: {} (current v{current}) — {}",
                release.tag_name, release.html_url
            );
            println!(
                "Downloading {} ({} bytes)...",
                release.asset_name, release.asset_size
            );
            let tmp_path = std::env::temp_dir().join(format!(
                "g-code-cli-update-{}-{}",
                std::process::id(),
                release.asset_name
            ));
            if let Err(err) = download_and_verify_release(&pool, &release, &tmp_path, current).await
            {
                let _ = std::fs::remove_file(&tmp_path);
                eprintln!("Update download failed: {err}");
                return 1;
            }
            let install_res = installer::install_downloaded_binary(&tmp_path, paths);
            let _ = std::fs::remove_file(&tmp_path);
            match install_res {
                Ok(dest) => {
                    let _ = save_release_notes_after_update(
                        &paths.pending_release_notes_file(),
                        &paths.last_release_notes_file(),
                        current,
                        &release,
                    );
                    println!(
                        "Updated g-code to {} at {}.",
                        release.tag_name,
                        dest.display()
                    );
                    println!("Run `g-code --version` to verify.");
                    0
                }
                Err(err) => {
                    eprintln!("Update install failed: {err}");
                    1
                }
            }
        }
        Err(err) => {
            eprintln!("Update check failed: {err}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_subcommands_flags_and_oneshot_queries() {
        assert_eq!(parse_args(&["--help".into()]), CliAction::Help);
        assert_eq!(parse_args(&["-h".into()]), CliAction::Help);
        assert_eq!(parse_args(&["help".into()]), CliAction::Help);
        assert_eq!(
            parse_args(&["setup".into(), "--help".into()]),
            CliAction::Help
        );
        assert_eq!(parse_args(&["--version".into()]), CliAction::Version);
        assert_eq!(parse_args(&["doctor".into()]), CliAction::Doctor);
        assert_eq!(parse_args(&["update".into()]), CliAction::Update);
        assert_eq!(parse_args(&["setup".into()]), CliAction::Setup);
        assert_eq!(parse_args(&["install".into()]), CliAction::Install);
        assert_eq!(
            parse_args(&[
                "--secret".into(),
                "-c".into(),
                "--no-update-check".into(),
                "--auto".into(),
            ]),
            CliAction::Tui {
                target: None,
                secret_mode: true,
                continue_latest: true,
                open_sessions: false,
                resume_id: None,
                disable_update_check: true,
                permission_mode: PermissionMode::Auto,
            }
        );
        assert_eq!(
            parse_args(&["-r".into(), "--yolo".into()]),
            CliAction::Tui {
                target: None,
                secret_mode: false,
                continue_latest: false,
                open_sessions: true,
                resume_id: None,
                disable_update_check: false,
                permission_mode: PermissionMode::Yolo,
            }
        );
        assert_eq!(
            parse_args(&["nvidia".into(), "hello".into(), "rust".into()]),
            CliAction::OneShot {
                target: "nvidia".into(),
                prompt: "hello rust".into(),
            }
        );
        assert_eq!(
            parse_args(&["--unknown-flag".into()]),
            CliAction::InvalidArg("--unknown-flag".into())
        );
    }
}
