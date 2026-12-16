#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

use anyhow::{anyhow, Context, Result};
use cp_types::{CoreCommand, WindowSavedState};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const DISPLAY_VERSION: &str = env!("CP_DISPLAY_VERSION");
const UPSTREAM_VERSION: &str = env!("CP_UPSTREAM_VERSION");
const RELEASE_REPO: &str = env!("CP_RELEASE_REPO");

#[derive(Debug, Default)]
struct CliOptions {
    force_portable: bool,
    force_silent: bool,
    check_config: bool,
    replace_running: bool,
    data_dir: Option<PathBuf>,
    deep_link_subscription: Option<(String, String)>,
}

fn print_version() {
    println!(
        "Clash Party Rust Native v{} (upstream {})",
        DISPLAY_VERSION, UPSTREAM_VERSION
    );
}

fn print_help() {
    println!(
        "Clash Party Rust Native v{} (upstream {})\n\
         Repository: https://github.com/{}\n\n\
         USAGE:\n\
         \x20   clash-party [OPTIONS] [DEEP_LINK_URL]\n\n\
         OPTIONS:\n\
         \x20   -V, --version        Print four-part version information and exit\n\
         \x20   -h, --help           Print this help message and exit\n\
         \x20       --portable       Force portable mode (<exe_dir>/data)\n\
         \x20       --minimized      Start silently hidden in the system tray\n\
         \x20       --silent            Alias for --minimized\n\
         \x20       --data-dir <PATH>   Use explicit data directory (preserved across elevated restarts)\n\
         \x20       --replace-running   Wait for an exiting instance to release the data lock and take over\n\
         \x20       --check-config      Validate and compile runtime Mihomo config, print path, and exit",
        DISPLAY_VERSION, UPSTREAM_VERSION, RELEASE_REPO
    );
}

/// Decodes RFC 3986 `%XX` percent-encoded octets WITHOUT turning `+` into ASCII space,
/// preserving Base64/signature `+` tokens in subscription URLs.
fn percent_decode_rfc3986(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%' && idx + 2 < bytes.len() {
            let hi = (bytes[idx + 1] as char).to_digit(16);
            let lo = (bytes[idx + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                idx += 3;
                continue;
            }
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_deep_link_url(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    let parsed = url::Url::parse(trimmed).ok()?;

    if !parsed.scheme().eq_ignore_ascii_case("clash")
        && !parsed.scheme().eq_ignore_ascii_case("mihomo")
    {
        return None;
    }

    let action_ok = match parsed.host_str() {
        Some(host) if !host.is_empty() => {
            host.eq_ignore_ascii_case("install-config")
                && parsed.path().trim_matches('/').is_empty()
        }
        _ => {
            let mut segments = parsed.path().split('/').filter(|seg| !seg.is_empty());
            matches!(segments.next(), Some(first) if first.eq_ignore_ascii_case("install-config"))
                && segments.next().is_none()
        }
    };
    if !action_ok {
        return None;
    }

    let query = parsed.query()?;
    let mut sub_url: Option<String> = None;
    let mut sub_name: Option<String> = None;

    for pair in query.split('&') {
        let Some((raw_k, raw_v)) = pair.split_once('=') else {
            continue;
        };
        let key = percent_decode_rfc3986(raw_k.trim());
        match key.as_str() {
            "url" => {
                let decoded = percent_decode_rfc3986(raw_v.trim());
                let clean = decoded.trim();
                if !clean.is_empty() {
                    sub_url = Some(clean.to_string());
                }
            }
            "name" => {
                let decoded = percent_decode_rfc3986(raw_v.trim());
                let clean = decoded.trim();
                if !clean.is_empty() {
                    sub_name = Some(clean.to_string());
                }
            }
            _ => {}
        }
    }

    let url = sub_url?;
    let name = sub_name.unwrap_or_else(|| "Imported Subscription".to_string());
    Some((name, url))
}

enum CliParseOutcome {
    Options(CliOptions),
    ShowVersion,
    ShowHelp,
}

fn parse_cli_args_from<I>(args: I) -> std::result::Result<CliParseOutcome, String>
where
    I: IntoIterator<Item = String>,
{
    let mut opts = CliOptions::default();
    let mut iter = args.into_iter();

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--version" | "-V" => return Ok(CliParseOutcome::ShowVersion),
            "--help" | "-h" => return Ok(CliParseOutcome::ShowHelp),
            "--portable" => {
                opts.force_portable = true;
            }
            "--minimized" | "--silent" => {
                opts.force_silent = true;
            }
            "--check-config" => {
                opts.check_config = true;
            }
            "--replace-running" => {
                opts.replace_running = true;
            }
            "--data-dir" => {
                let raw_dir = iter
                    .next()
                    .ok_or_else(|| "Missing path argument for '--data-dir'".to_string())?;
                if raw_dir.trim().is_empty() {
                    return Err("Path argument for '--data-dir' must not be empty".to_string());
                }
                opts.data_dir = Some(PathBuf::from(raw_dir));
            }
            other if other.starts_with("--data-dir=") => {
                let raw_dir = &other["--data-dir=".len()..];
                if raw_dir.trim().is_empty() {
                    return Err("Path argument for '--data-dir=' must not be empty".to_string());
                }
                opts.data_dir = Some(PathBuf::from(raw_dir));
            }
            other if other.starts_with("-psn_") => {
                // Ignore macOS LaunchServices process serial number flag
            }
            other if other.starts_with('-') => {
                return Err(format!(
                    "Unknown option '{other}'. Run with --help for usage."
                ));
            }
            other => {
                if let Some(sub) = parse_deep_link_url(other) {
                    opts.deep_link_subscription = Some(sub);
                }
            }
        }
    }

    Ok(CliParseOutcome::Options(opts))
}

fn parse_cli_args() -> CliOptions {
    match parse_cli_args_from(std::env::args().skip(1)) {
        Ok(CliParseOutcome::Options(opts)) => opts,
        Ok(CliParseOutcome::ShowVersion) => {
            print_version();
            std::process::exit(0);
        }
        Ok(CliParseOutcome::ShowHelp) => {
            print_help();
            std::process::exit(0);
        }
        Err(msg) => {
            eprintln!("{msg}");
            std::process::exit(2);
        }
    }
}

fn resolve_effective_data_dir(cli: &CliOptions) -> (PathBuf, bool) {
    match cli.data_dir.as_ref() {
        Some(explicit_dir) => {
            let abs_dir = if explicit_dir.is_relative() {
                std::env::current_dir()
                    .map(|cwd| cwd.join(explicit_dir))
                    .unwrap_or_else(|_| explicit_dir.clone())
            } else {
                explicit_dir.clone()
            };
            let is_portable = cli.force_portable || abs_dir.join("PORTABLE").exists();
            (abs_dir, is_portable)
        }
        None => cp_core::resolve_data_dir(cli.force_portable),
    }
}

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));

    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_writer(std::io::stderr)
        .try_init();
}

fn load_fallback_embedded_icon() -> Option<(Vec<u8>, u32, u32)> {
    const EMBEDDED_ICO: &[u8] = include_bytes!("../../../../build/icon.ico");
    let img = image::load_from_memory(EMBEDDED_ICO).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some((img.into_raw(), width, height))
}

#[cfg(target_os = "linux")]
fn ensure_linux_gtk_and_indicator_ready() -> Result<()> {
    const CANDIDATES: &[&str] = &[
        "libayatana-appindicator3.so.1",
        "libappindicator3.so.1",
        "libayatana-appindicator3.so",
        "libappindicator3.so",
    ];

    let mut indicator_loaded = false;
    for candidate in CANDIDATES {
        // SAFETY: Pre-probes whether an AppIndicator shared library is installed on the host
        // before `libappindicator-sys`'s `Lazy::new` attempts initialization (which otherwise
        // panics/aborts when missing). `mem::forget` keeps GType registrations resident.
        if let Ok(lib) = unsafe { libloading::Library::new(candidate) } {
            std::mem::forget(lib);
            indicator_loaded = true;
            break;
        }
    }

    if !indicator_loaded {
        anyhow::bail!(
            "missing libayatana-appindicator3 / libappindicator3 shared library for Linux system tray"
        );
    }

    gtk::init().context("gtk::init() failed on Linux display")?;
    Ok(())
}

/// Lightweight root `eframe::App` shell bridging `ClashPartyNativeApp`, `SystemTrayController`,
/// window geometry persistence, and clean `CoreCommand::Shutdown` dispatch.
struct ClashPartyAppShell {
    inner: cp_ui::ClashPartyNativeApp,
    core: cp_core::CoreHandle,
    tray: Option<cp_ui::tray::SystemTrayController>,
    data_dir: PathBuf,
    last_window_state: WindowSavedState,
    ui_hibernating: Arc<AtomicBool>,
    quit_dispatched: bool,
    shutdown_completed: bool,
}

impl ClashPartyAppShell {
    fn capture_viewport_geometry(&mut self, ctx: &egui::Context) {
        ctx.input(|input| {
            let vp = input.viewport();
            let is_minimized = vp.minimized.unwrap_or(false);
            if is_minimized {
                return;
            }

            let is_maximized = vp.maximized.unwrap_or(self.last_window_state.is_maximized);
            self.last_window_state.is_maximized = is_maximized;

            if !is_maximized {
                if let Some(inner_rect) = vp.inner_rect {
                    let w = inner_rect.width().round();
                    let h = inner_rect.height().round();
                    if w >= 400.0 && h >= 300.0 {
                        self.last_window_state.width = w as u32;
                        self.last_window_state.height = h as u32;
                    }
                }
                if let Some(outer_rect) = vp.outer_rect {
                    let x = outer_rect.min.x.round();
                    let y = outer_rect.min.y.round();
                    // Filter out off-screen Win32 minimized coordinates (-32000, -32000)
                    if x > -16_000.0 && y > -16_000.0 {
                        self.last_window_state.x = Some(x as i32);
                        self.last_window_state.y = Some(y as i32);
                    }
                }
            }
        });
    }

    fn perform_shutdown(&mut self) {
        if self.shutdown_completed {
            return;
        }
        self.shutdown_completed = true;

        // Remove OS tray icon promptly
        self.tray = None;

        if let Err(err) = cp_core::save_window_state(&self.data_dir, &self.last_window_state) {
            tracing::warn!(
                path = %self.data_dir.display(),
                error = %err,
                "failed to persist window geometry on exit"
            );
        }

        let _ = self.core.cmd_tx.send(CoreCommand::Shutdown);
    }
}

impl Drop for ClashPartyAppShell {
    fn drop(&mut self) {
        self.perform_shutdown();
    }
}

impl eframe::App for ClashPartyAppShell {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        #[cfg(target_os = "linux")]
        if self.tray.is_some() && gtk::is_initialized_main_thread() {
            while gtk::events_pending() {
                let _ = gtk::main_iteration_do(false);
            }
        }

        eframe::App::update(&mut self.inner, ctx, frame);

        if !self.ui_hibernating.load(Ordering::Acquire) {
            self.capture_viewport_geometry(ctx);
        }

        let quit_requested = {
            let snap = self.core.snapshot.read();
            if let Some(tray) = self.tray.as_mut() {
                tray.sync_from_snapshot(&snap);
            }
            snap.quit_requested
        };

        if quit_requested && !self.quit_dispatched {
            self.quit_dispatched = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        #[cfg(target_os = "linux")]
        if self.tray.is_some() && !self.quit_dispatched {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        eframe::App::clear_color(&self.inner, visuals)
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        eframe::App::raw_input_hook(&mut self.inner, ctx, raw_input);
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        eframe::App::on_exit(&mut self.inner, gl);
        self.perform_shutdown();
    }
}

fn run_app(startup_instant: Instant, cli: CliOptions) -> Result<()> {
    init_tracing();

    if cli.check_config {
        let (data_dir, is_portable) = resolve_effective_data_dir(&cli);
        let compiled_path =
            cp_core::check_and_compile_runtime_config(&data_dir).with_context(|| {
                format!(
                    "failed to validate and compile runtime configuration under {}",
                    data_dir.display()
                )
            })?;
        tracing::info!(
            data_dir = %data_dir.display(),
            is_portable,
            output = %compiled_path.display(),
            "runtime configuration synthesis verified"
        );
        println!("{}", compiled_path.display());
        return Ok(());
    }

    let (data_dir, is_portable) = resolve_effective_data_dir(&cli);

    // Per-data-directory single-instance guard & deep-link / focus handoff:
    // Ensures secondary launches (including `clash://install-config?...` protocol invocations)
    // forward to the active controller instead of creating a split-brain YAML cache.
    let mut primary_instance_guard = match cp_core::acquire_or_handoff(
        &data_dir,
        cp_core::InstanceHandoffPayload {
            wake: !cli.force_silent,
            deep_link: cli.deep_link_subscription.clone(),
            replace_running: cli.replace_running,
        },
    )? {
        cp_core::InstanceAcquireOutcome::Primary(guard) => guard,
        cp_core::InstanceAcquireOutcome::ForwardedToRunning => {
            tracing::info!(
                data_dir = %data_dir.display(),
                "handed off launch arguments to existing Clash Party instance"
            );
            return Ok(());
        }
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("cp-core-worker")
        .build()
        .context("failed to build Tokio multi-thread runtime")?;
    let _rt_guard = rt.enter();

    type WakeProbe = Box<dyn Fn() -> bool + Send + Sync>;

    let egui_ctx_slot: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));
    let ui_hibernating = Arc::new(AtomicBool::new(cli.force_silent));
    let wake_probe_slot: Arc<OnceLock<WakeProbe>> = Arc::new(OnceLock::new());

    let telemetry_repaint_notify: Arc<dyn Fn() + Send + Sync> = {
        let slot = Arc::clone(&egui_ctx_slot);
        let hibernating = Arc::clone(&ui_hibernating);
        let probe_slot = Arc::clone(&wake_probe_slot);
        Arc::new(move || {
            if hibernating.load(Ordering::Acquire) {
                let should_wake = probe_slot.get().is_some_and(|probe| probe());
                if !should_wake {
                    return;
                }
                hibernating.store(false, Ordering::Release);
            }
            if let Ok(guard) = slot.lock() {
                if let Some(ctx) = guard.as_ref() {
                    ctx.request_repaint();
                }
            }
        })
    };

    let tray_wake_notify: Arc<dyn Fn() + Send + Sync> = {
        let slot = Arc::clone(&egui_ctx_slot);
        let hibernating = Arc::clone(&ui_hibernating);
        Arc::new(move || {
            hibernating.store(false, Ordering::Release);
            if let Ok(guard) = slot.lock() {
                if let Some(ctx) = guard.as_ref() {
                    ctx.request_repaint();
                }
            }
        })
    };

    let core_opts = cp_core::CoreInitOptions {
        display_version: DISPLAY_VERSION.to_string(),
        upstream_version: UPSTREAM_VERSION.to_string(),
        force_portable: is_portable,
        startup_instant,
        data_dir_override: Some(data_dir.clone()),
        allow_external_attach: true,
    };

    let core = rt
        .block_on(cp_core::start_core_runtime(
            core_opts,
            Arc::clone(&telemetry_repaint_notify),
        ))
        .context("failed to initialize Clash Party core runtime")?;

    primary_instance_guard
        .spawn_handoff_server(
            core.cmd_tx.clone(),
            core.snapshot.clone(),
            Arc::clone(&tray_wake_notify),
        )
        .context("failed to start single-instance handoff server")?;

    {
        let snap_for_probe = Arc::clone(&core.snapshot);
        let _ = wake_probe_slot.set(Box::new(move || {
            let s = snap_for_probe.read();
            s.show_window_requested || s.open_command_palette_requested || s.quit_requested
        }));
    }

    if let Some((name, url)) = cli.deep_link_subscription {
        let _ = core
            .cmd_tx
            .send(CoreCommand::AddRemoteProfile { name, url });
    }

    let saved_win = cp_core::load_window_state(&data_dir);
    let app_cfg = core.snapshot.read().app_config.clone();

    let disable_tray = app_cfg.disable_tray;
    let force_silent = cli.force_silent;
    let initial_visible = !(force_silent || (app_cfg.silent_start && !disable_tray));
    ui_hibernating.store(!initial_visible, Ordering::Release);

    let init_width = (saved_win.width.max(840)) as f32;
    let init_height = (saved_win.height.max(560)) as f32;

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(format!("Clash Party v{DISPLAY_VERSION}"))
        .with_app_id("mihomo-party")
        .with_visible(initial_visible)
        .with_inner_size([init_width, init_height])
        .with_min_inner_size([840.0, 560.0])
        .with_maximized(saved_win.is_maximized);

    if let (Some(x), Some(y)) = (saved_win.x, saved_win.y) {
        if x > -16_000 && y > -16_000 {
            viewport = viewport.with_position([x as f32, y as f32]);
        }
    }

    if let Some((rgba, width, height)) =
        cp_ui::load_app_icon_rgba().or_else(load_fallback_embedded_icon)
    {
        viewport = viewport.with_icon(Arc::new(egui::IconData {
            rgba,
            width,
            height,
        }));
    }

    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let shutdown_tx = core.cmd_tx.clone();
    let mut shutdown_done_rx = core.shutdown_done_rx.clone();
    let emergency_cleanup = core.emergency_cleanup.clone();
    let slot_for_creator = Arc::clone(&egui_ctx_slot);
    let hibernating_for_creator = Arc::clone(&ui_hibernating);

    let run_res = eframe::run_native(
        "Clash Party",
        native_options,
        Box::new(move |cc| {
            if let Ok(mut guard) = slot_for_creator.lock() {
                *guard = Some(cc.egui_ctx.clone());
            }

            let mut initial_hidden = !initial_visible;

            #[cfg(target_os = "linux")]
            let can_init_tray = if !disable_tray {
                match ensure_linux_gtk_and_indicator_ready() {
                    Ok(()) => true,
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            "Linux GTK / AppIndicator initialization unavailable; continuing in window-only mode"
                        );
                        false
                    }
                }
            } else {
                false
            };

            #[cfg(not(target_os = "linux"))]
            let can_init_tray = !disable_tray;

            let tray = if !disable_tray {
                if can_init_tray {
                    match cp_ui::tray::init_system_tray(
                        core.snapshot.clone(),
                        core.cmd_tx.clone(),
                        tray_wake_notify,
                    ) {
                        Ok(mut controller) => {
                            let snap = core.snapshot.read();
                            controller.sync_from_snapshot(&snap);
                            Some(controller)
                        }
                        Err(err) => {
                            tracing::warn!(
                                error = %err,
                                "system tray initialization failed; continuing without tray"
                            );
                            if !initial_visible {
                                cc.egui_ctx
                                    .send_viewport_cmd(egui::ViewportCommand::Visible(true));
                                initial_hidden = false;
                                hibernating_for_creator.store(false, Ordering::Release);
                            }
                            None
                        }
                    }
                } else {
                    if !initial_visible {
                        cc.egui_ctx
                            .send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        initial_hidden = false;
                        hibernating_for_creator.store(false, Ordering::Release);
                    }
                    None
                }
            } else {
                None
            };

            let tray_available = tray.is_some();
            if !tray_available && initial_hidden {
                cc.egui_ctx
                    .send_viewport_cmd(egui::ViewportCommand::Visible(true));
                initial_hidden = false;
                hibernating_for_creator.store(false, Ordering::Release);
            }

            let inner = cp_ui::ClashPartyNativeApp::new(
                cc,
                core.snapshot.clone(),
                core.cmd_tx.clone(),
                data_dir.clone(),
                tray_available,
                initial_hidden,
                Arc::clone(&hibernating_for_creator),
            );

            Ok(Box::new(ClashPartyAppShell {
                inner,
                core,
                tray,
                data_dir,
                last_window_state: saved_win,
                ui_hibernating: hibernating_for_creator,
                quit_dispatched: false,
                shutdown_completed: false,
            }))
        }),
    )
    .map_err(|err| anyhow!("eframe native window loop terminated with error: {err}"));

    if let Ok(mut guard) = egui_ctx_slot.lock() {
        *guard = None;
    }
    let _ = shutdown_tx.send(CoreCommand::Shutdown);
    let completed_cleanly = rt.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(6),
            shutdown_done_rx.wait_for(|done| *done),
        )
        .await
        .is_ok_and(|res| res.is_ok())
    });
    if !completed_cleanly {
        tracing::warn!(
            "core runtime shutdown did not complete cleanly; running synchronous emergency proxy cleanup"
        );
    }
    emergency_cleanup.run_if_needed();

    run_res
}

fn main() {
    let startup_instant = Instant::now();
    let cli = parse_cli_args();

    if let Err(err) = run_app(startup_instant, cli) {
        eprintln!("Error: {err:#}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_link_parses_rfc3986_and_preserves_plus_in_tokens() {
        let (name, sub_url) = parse_deep_link_url(
            "CLASH://install-config?url=https%3A%2F%2Fsub.example.com%2Fapi%3Fsig%3Dab+cd%2Bef%3D%3D&name=My%20Airport+Pro#frag",
        )
        .expect("valid clash install-config deep link");
        assert_eq!(name, "My Airport+Pro");
        assert_eq!(sub_url, "https://sub.example.com/api?sig=ab+cd+ef==");

        let (name2, sub_url2) = parse_deep_link_url(
            "MiHoMo:///install-config?url=https%3A%2F%2Fexample.org%2Fclash.yaml",
        )
        .expect("triple-slash path install-config deep link");
        assert_eq!(name2, "Imported Subscription");
        assert_eq!(sub_url2, "https://example.org/clash.yaml");

        let (name3, sub_url3) = parse_deep_link_url(
            "clash:install-config?url=https%3A%2F%2Fexample.org%2Fsub&name=%E6%9C%BA%E5%9C%BA",
        )
        .expect("opaque-path install-config deep link");
        assert_eq!(name3, "机场");
        assert_eq!(sub_url3, "https://example.org/sub");
    }

    #[test]
    fn deep_link_rejects_install_plugin_and_unknown_actions() {
        assert!(parse_deep_link_url(
            "clash://install-plugin?url=https%3A%2F%2Fexample.com%2Fevil.js"
        )
        .is_none());
        assert!(parse_deep_link_url(
            "mihomo:///install-plugin?url=https%3A%2F%2Fexample.com%2Fevil.js"
        )
        .is_none());
        assert!(
            parse_deep_link_url("https://install-config?url=https%3A%2F%2Fexample.com").is_none()
        );
        assert!(parse_deep_link_url("clash://install-config?name=MissingUrl").is_none());
    }

    #[test]
    fn cli_parser_preserves_explicit_data_dir_across_elevated_relaunch() {
        let parsed = parse_cli_args_from(vec![
            "--minimized".to_string(),
            "--replace-running".to_string(),
            "--data-dir".to_string(),
            "/Users/alice/Library/Application Support/mihomo-party".to_string(),
        ])
        .expect("parse elevated relaunch flags");
        let CliParseOutcome::Options(opts) = parsed else {
            panic!("expected Options outcome");
        };
        assert!(opts.force_silent);
        assert!(opts.replace_running);
        assert_eq!(
            opts.data_dir,
            Some(PathBuf::from(
                "/Users/alice/Library/Application Support/mihomo-party"
            ))
        );

        assert!(parse_cli_args_from(vec!["--data-dir".to_string()]).is_err());
        assert!(parse_cli_args_from(vec!["--data-dir=".to_string()]).is_err());

        let rel_parsed = parse_cli_args_from(vec!["--data-dir=./rel-data-test".to_string()])
            .expect("parse relative --data-dir");
        let CliParseOutcome::Options(rel_opts) = rel_parsed else {
            panic!("expected Options outcome");
        };
        let (resolved_rel, _) = resolve_effective_data_dir(&rel_opts);
        assert!(
            resolved_rel.is_absolute(),
            "relative --data-dir must be absolutized against CWD, got {}",
            resolved_rel.display()
        );
    }
}
