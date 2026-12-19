//! `g-code doctor` CLI diagnostic check for paths, keys, and live provider reachability.

use std::collections::BTreeMap;
use std::fs;
use std::time::Instant;

use g_code_core::{
    AppConfig, AppPaths, AuthStore, HttpPool, McpManager, McpServerStatus, McpTrustStore,
    WebSearchConfig, browser_mcp_presets, command_exists_on_path, list_provider_models,
};

/// Runs diagnostics on installation paths, API keys, and live provider connectivity.
pub async fn run_doctor(
    config: &AppConfig,
    dotenv: &BTreeMap<String, String>,
    auth: &AuthStore,
    paths: &AppPaths,
) -> i32 {
    println!("g-code doctor v{}\n", env!("CARGO_PKG_VERSION"));

    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "<unknown>".into());
    println!("Binary      : {exe}");

    let in_path = crate::installer::path_contains_dir(
        &std::env::var("PATH").unwrap_or_default(),
        &paths.install_dir,
    );
    println!(
        "Install dir : {} ({})",
        paths.install_dir.display(),
        if in_path { "on PATH" } else { "not in PATH" }
    );

    let cfg_path = paths.config_file();
    println!(
        "Config file : {} ({})",
        cfg_path.display(),
        if cfg_path.exists() {
            "found"
        } else {
            "using built-in defaults"
        }
    );

    let auth_path = paths.auth_file();
    println!(
        "Auth store  : {} ({} key(s))",
        auth_path.display(),
        auth.keys.len()
    );

    let sess_dir = paths.sessions_dir();
    let sess_status = check_sessions_dir(&sess_dir);
    println!("Sessions dir: {} ({sess_status})", sess_dir.display());

    println!("\nProviders:");
    let pool = HttpPool::new();
    let mut working_providers = 0usize;

    for (name, profile) in &config.profiles {
        let default_tag = if config.default_profile == *name {
            " (default)"
        } else {
            ""
        };

        match profile.resolve_api_key_with_sources(name, dotenv, auth) {
            Ok((key, source)) => {
                let started = Instant::now();
                match list_provider_models(name, &pool, profile.clone(), key).await {
                    Ok(models) => {
                        working_providers += 1;
                        let ms = started.elapsed().as_millis();
                        println!(
                            "  ✓ {name:<12} key={} | {} models | {}ms{default_tag}",
                            source.label(),
                            models.len(),
                            ms
                        );
                    }
                    Err(err) => {
                        println!(
                            "  ✗ {name:<12} key={} | check failed: {err}{default_tag}",
                            source.label()
                        );
                    }
                }
            }
            Err(_) => {
                println!(
                    "  · {name:<12} missing key ({}){default_tag}",
                    profile.api_key_env
                );
            }
        }
    }

    let mcp_cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let trust = McpTrustStore::load(&paths.trusted_mcp_file());
    let mcp = McpManager::new();
    mcp.configure_and_connect(&mcp_cwd, config, dotenv, &trust)
        .await;
    let mcp_snaps = mcp.snapshots().await;
    println!("\nMCP Servers ({} configured):", mcp_snaps.len());
    if mcp_snaps.is_empty() {
        println!("  · none configured (use [mcp.servers] in config.toml or .mcp.json)");
    } else {
        for srv in &mcp_snaps {
            let icon = match &srv.status {
                McpServerStatus::Connected { .. } => "✓",
                McpServerStatus::NeedsTrust | McpServerStatus::Disabled => "·",
                _ => "✗",
            };
            println!(
                "  {icon} {:<14} [{}] ({})",
                srv.name,
                srv.status.label(),
                srv.source.label()
            );
        }
    }
    mcp.shutdown_all().await;

    let web_cfg = WebSearchConfig::resolve_with_settings(&config.web_search, dotenv, auth);
    println!("\nWeb Search  : active backend = {}", web_cfg.active_backend_label());
    let browser_status: Vec<String> = browser_mcp_presets()
        .into_iter()
        .map(|p| {
            let ok = command_exists_on_path(p.prerequisite_cmd);
            format!(
                "{}({})",
                p.id,
                if ok { "ready" } else { "not on PATH" }
            )
        })
        .collect();
    println!("Browser MCP : {}", browser_status.join(", "));

    println!();
    if working_providers > 0 {
        println!("Result: OK ({working_providers} working provider(s)).");
        0
    } else {
        println!("Result: No working provider verified. Run `g-code setup` to configure a key.");
        1
    }
}

fn check_sessions_dir(dir: &std::path::Path) -> String {
    if !dir.exists() {
        return "not created yet (will create on first chat)".into();
    }
    let count = fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(Result::ok)
                .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("jsonl"))
                .count()
        })
        .unwrap_or(0);
    format!("{count} saved chat(s)")
}
