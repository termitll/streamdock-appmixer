#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod app;
mod audio;
mod logging;
mod media;
mod sdk;
mod state;
mod ui;

use app::AppController;
use audio::{AudioBackend, AudioTarget};
use media::MediaBackend;
use sdk::args::{LaunchMode, PluginArgs, TestAudioArgs, parse_launch_args};
use sdk::client::{SdkSender, run_ws_loop};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;

#[tokio::main]
async fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args_os()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    let is_cli_mode = raw_args
        .iter()
        .any(|a| a == "--test-audio" || a == "--help" || a == "-h");

    #[cfg(windows)]
    if is_cli_mode {
        audio::windows::attach_parent_console();
    }

    let log_dir = logging::resolve_log_dir();
    let log_cfg = match logging::init_logging(&log_dir, is_cli_mode) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("logging init error: {err}");
            return ExitCode::FAILURE;
        }
    };

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        log_file = %log_cfg.log_file.display(),
        debug_raw_ws = log_cfg.debug_raw_ws,
        args = ?raw_args,
        "streamdock-appmixer starting"
    );

    match parse_launch_args(std::env::args_os()) {
        Ok(LaunchMode::Help) => {
            println!("streamdock-appmixer {}", env!("CARGO_PKG_VERSION"));
            println!("Launched automatically by Stream Dock with:");
            println!("  -port <port> -pluginUUID <uuid> -registerEvent <event> -info <json>");
            println!("Diagnostic options:");
            println!("  --test-audio [--target <master|active_window|app.exe>] [--delta <float>] [--toggle-mute]");
            ExitCode::SUCCESS
        }
        Ok(LaunchMode::TestAudio(test_args)) => run_test_audio(test_args).await,
        Ok(LaunchMode::Plugin(args)) => run_plugin(*args, log_cfg.debug_raw_ws).await,
        Err(err) => {
            tracing::error!(error = %err, args = ?raw_args, "failed to parse launch arguments");
            eprintln!("Argument error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run_test_audio(args: TestAudioArgs) -> ExitCode {
    #[cfg(not(windows))]
    {
        let _ = args;
        eprintln!("--test-audio is only supported on Windows");
        return ExitCode::FAILURE;
    }

    #[cfg(windows)]
    {
        let backend = match audio::windows::WindowsAudioBackend::new() {
            Ok(b) => b,
            Err(err) => {
                eprintln!("Failed to initialize Windows audio backend: {err}");
                return ExitCode::FAILURE;
            }
        };

        println!("=== Master Output ===");
        match backend.get_state(AudioTarget::Master).await {
            Ok(state) => println!(
                "  {} | volume: {}% ({:.4}) | muted: {}",
                state.target_label,
                state.percent(),
                state.volume,
                state.muted
            ),
            Err(err) => println!("  error: {err}"),
        }

        println!("\n=== Active Window ===");
        match backend.get_state(AudioTarget::ActiveWindow).await {
            Ok(state) => println!(
                "  {} ({:?}) | volume: {}% ({:.4}) | muted: {}",
                state.target_label,
                state.resolved_process,
                state.percent(),
                state.volume,
                state.muted
            ),
            Err(err) => println!("  no matching audio session ({err})"),
        }

        println!("\n=== Audio Sessions ===");
        match backend.list_sessions().await {
            Ok(sessions) if sessions.is_empty() => {
                println!("  (no active or inactive app audio sessions found)");
            }
            Ok(sessions) => {
                println!(
                    "  {:<28} {:>6} {:>7} {:>9} {:>8}  Display Name",
                    "Process", "Vol", "Muted", "State", "Streams"
                );
                println!("  {}", "-".repeat(78));
                for s in sessions {
                    let state_str = if s.is_active { "active" } else { "inactive" };
                    let disp = s.display_name.as_deref().unwrap_or("-");
                    println!(
                        "  {:<28} {:>5}% {:>7} {:>9} {:>8}  {}",
                        s.process_name,
                        s.volume_percent,
                        s.muted,
                        state_str,
                        s.session_count,
                        disp
                    );
                }
            }
            Err(err) => println!("  error listing sessions: {err}"),
        }

        println!("\n=== Media Sessions (SMTC) ===");
        match media::windows::WindowsMediaBackend::new() {
            Ok(media_backend) => match media_backend.list_sessions().await {
                Ok(sessions) if sessions.is_empty() => {
                    println!("  (no active SMTC media sessions found)");
                }
                Ok(sessions) => {
                    for s in sessions {
                        println!(
                            "  {} [{:?}] | seek={} | {:?}s/{:?}s | title={:?} | artist={:?}",
                            s.source_id,
                            s.status,
                            s.can_seek,
                            s.position_secs,
                            s.duration_secs,
                            s.title,
                            s.artist
                        );
                    }
                }
                Err(err) => println!("  error listing media sessions: {err}"),
            },
            Err(err) => println!("  error initializing media backend: {err}"),
        }

        if let Some(target_raw) = args.target {
            let target = AudioTarget::parse(&target_raw);
            println!("\n=== Target Action: {} ===", target.as_key());
            match backend.get_state(target.clone()).await {
                Ok(before) => println!(
                    "  before: volume={}%, muted={}",
                    before.percent(),
                    before.muted
                ),
                Err(err) => println!("  before error: {err}"),
            }
            if let Some(delta) = args.delta {
                match backend.adjust_volume(target.clone(), delta).await {
                    Ok(after) => println!(
                        "  after adjust ({delta:+.3}): volume={}%, muted={}",
                        after.percent(),
                        after.muted
                    ),
                    Err(err) => println!("  adjust error: {err}"),
                }
            }
            if args.toggle_mute {
                match backend.toggle_mute(target).await {
                    Ok(after) => println!(
                        "  after toggle_mute: volume={}%, muted={}",
                        after.percent(),
                        after.muted
                    ),
                    Err(err) => println!("  toggle_mute error: {err}"),
                }
            }
        }

        ExitCode::SUCCESS
    }
}

async fn run_plugin(args: PluginArgs, debug_raw_ws: bool) -> ExitCode {
    #[cfg(not(windows))]
    {
        let _ = (args, debug_raw_ws);
        tracing::error!("Windows backends are required");
        return ExitCode::FAILURE;
    }

    #[cfg(windows)]
    {
        tracing::info!(
            port = args.port,
            plugin_uuid = %args.plugin_uuid,
            register_event = %args.register_event,
            host_app = ?args.info.as_ref().and_then(|i| i.application.as_ref()),
            "starting App Volume Mixer & Media Control plugin"
        );

        let audio_backend = match audio::windows::WindowsAudioBackend::new() {
            Ok(b) => Arc::new(b),
            Err(err) => {
                tracing::error!(error = %err, "failed to initialize Windows Core Audio backend");
                return ExitCode::FAILURE;
            }
        };

        let media_backend = match media::windows::WindowsMediaBackend::new() {
            Ok(b) => Arc::new(b),
            Err(err) => {
                tracing::error!(error = %err, "failed to initialize Windows SMTC media backend");
                return ExitCode::FAILURE;
            }
        };

        let controller = Arc::new(AppController::new(audio_backend, media_backend));
        let (ready_tx, ready_rx) = oneshot::channel::<SdkSender>();

        let refresh_controller = Arc::clone(&controller);
        let refresh_handle = tokio::spawn(async move {
            let Ok(sender) = ready_rx.await else {
                return;
            };
            let mut interval = tokio::time::interval(Duration::from_millis(1500));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                refresh_controller.refresh_visible_contexts(&sender).await;
            }
        });

        let exit_code = tokio::select! {
            res = run_ws_loop(&args, debug_raw_ws, Some(ready_tx), |ev, sender| {
                let ctrl = Arc::clone(&controller);
                async move {
                    ctrl.handle_event(ev, sender).await;
                }
            }) => {
                match res {
                    Ok(()) => {
                        tracing::info!("plugin exited cleanly");
                        ExitCode::SUCCESS
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "WebSocket client terminated with error");
                        ExitCode::FAILURE
                    }
                }
            }
            sig = tokio::signal::ctrl_c() => {
                match sig {
                    Ok(()) => tracing::info!("received Ctrl+C shutdown signal"),
                    Err(err) => tracing::warn!(error = %err, "ctrl_c listener error"),
                }
                ExitCode::SUCCESS
            }
        };

        refresh_handle.abort();
        let _ = refresh_handle.await;
        exit_code
    }
}
