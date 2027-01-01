#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

use anyhow::{anyhow, Context, Result};
use cp_types::{CoreCommand, WindowController, WindowSavedState};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const DISPLAY_VERSION: &str = env!("CP_DISPLAY_VERSION");
const UPSTREAM_VERSION: &str = env!("CP_UPSTREAM_VERSION");
const RELEASE_REPO: &str = match option_env!("CP_RELEASE_REPO") {
    Some(v) if !v.is_empty() => v,
    _ => "nix18/clash-macaron",
};
const DELAYED_TRIM_FIRST_MS: u64 = 450;
const DELAYED_TRIM_SECOND_DELTA_MS: u64 = 1_550;
#[cfg(windows)]
const HIDDEN_FLUSH_FIRST_MS: u64 = 80;
#[cfg(windows)]
const HIDDEN_FLUSH_SECOND_DELTA_MS: u64 = 100;

#[derive(Debug, Default)]
struct CliOptions {
    force_portable: bool,
    force_silent: bool,
    check_config: bool,
    replace_running: bool,
    data_dir: Option<PathBuf>,
    deep_link_subscription: Option<(String, String)>,
    widget_action: Option<cp_types::WidgetAction>,
}

fn print_version() {
    println!(
        "Clash Macaron v{} (upstream {})",
        DISPLAY_VERSION, UPSTREAM_VERSION
    );
}

fn print_help() {
    println!(
        "Clash Macaron v{} (upstream {})\n\
         Repository: https://github.com/{}\n\n\
         USAGE:\n\
         \x20   clash-macaron [OPTIONS] [DEEP_LINK_URL]\n\n\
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

fn parse_deep_link_url(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    let (name, url) = cp_types::parse_subscription_deep_link(trimmed).or_else(|| {
        if !trimmed.contains("://") {
            let (scheme, rest) = trimmed.split_once(':')?;
            let normalized = format!("{scheme}://{rest}");
            cp_types::parse_subscription_deep_link(&normalized)
        } else {
            None
        }
    })?;
    let resolved_name = name.unwrap_or_else(|| "Imported Subscription".to_string());
    Some((resolved_name, url))
}

#[cfg(any(target_os = "macos", test))]
fn is_valid_saved_window_position_for_macos(x: i32, y: i32) -> bool {
    (-4_000..=16_000).contains(&x) && (0..=8_000).contains(&y)
}

fn is_valid_saved_window_position(x: i32, y: i32) -> bool {
    #[cfg(target_os = "macos")]
    {
        is_valid_saved_window_position_for_macos(x, y)
    }
    #[cfg(not(target_os = "macos"))]
    {
        x > -16_000 && y > -16_000
    }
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
                if let Some(action) = cp_core::widget_bridge::parse_widget_action_url(other) {
                    opts.widget_action = Some(action);
                } else if let Some(sub) = parse_deep_link_url(other) {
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

fn compute_initial_window_visible(
    force_silent: bool,
    replace_running: bool,
    silent_start: bool,
    disable_tray: bool,
) -> bool {
    !force_silent && (replace_running || !silent_start || disable_tray)
}

fn compute_handoff_wake(cli: &CliOptions) -> bool {
    if let Some(ref action) = cli.widget_action {
        if cli.deep_link_subscription.is_some() {
            !cli.force_silent || action.wakes_main_window()
        } else {
            action.wakes_main_window()
        }
    } else {
        !cli.force_silent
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

/// Converts UNIX epoch seconds into `(year, month, day)` using Howard Hinnant's civil calendar formula.
fn civil_ymd_from_unix_secs(unix_secs: u64) -> (i32, u32, u32) {
    let z = (unix_secs / 86_400) as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + i64::from(m <= 2)) as i32;
    (year, m, d)
}

fn current_log_date_string() -> String {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;
        // SAFETY: `st` is stack-allocated and zero-initialized for `GetLocalTime`.
        unsafe {
            let mut st: SYSTEMTIME = std::mem::zeroed();
            GetLocalTime(&mut st);
            if st.wYear >= 2024 {
                return format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay);
            }
        }
    }

    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (y, m, d) = civil_ymd_from_unix_secs(secs);
    format!("{y:04}-{m:02}-{d:02}")
}

fn detect_disable_app_log_in_yaml(raw_yaml: &str) -> bool {
    for line in raw_yaml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') || trimmed.is_empty() {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim() == "disableAppLog" {
                let val = v.split('#').next().unwrap_or("").trim();
                return val.eq_ignore_ascii_case("true");
            }
        }
    }
    false
}

fn read_disable_app_log_flag(data_dir: &Path) -> bool {
    let cfg_path = data_dir.join("config.yaml");
    fs::read_to_string(cfg_path)
        .map(|raw| detect_disable_app_log_in_yaml(&raw))
        .unwrap_or(false)
}

#[derive(Clone)]
struct TeeLogMakeWriter {
    file: Option<Arc<Mutex<File>>>,
}

struct TeeLogWriter {
    file: Option<Arc<Mutex<File>>>,
}

impl Write for TeeLogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = std::io::stderr().write_all(buf);
        if let Some(ref shared_file) = self.file {
            if let Ok(mut guard) = shared_file.lock() {
                let _ = guard.write_all(buf);
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let _ = std::io::stderr().flush();
        if let Some(ref shared_file) = self.file {
            if let Ok(mut guard) = shared_file.lock() {
                let _ = guard.flush();
            }
        }
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for TeeLogMakeWriter {
    type Writer = TeeLogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        TeeLogWriter {
            file: self.file.clone(),
        }
    }
}

fn init_tracing(data_dir: &Path, disable_file_log: bool) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));

    let file = if disable_file_log {
        None
    } else {
        let logs_dir = data_dir.join("logs");
        let _ = fs::create_dir_all(&logs_dir);
        let log_name = format!("clash-macaron-{}.log", current_log_date_string());
        let log_path = logs_dir.join(log_name);
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path)
            .ok()
            .map(|f| Arc::new(Mutex::new(f)))
    };

    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_ansi(false)
        .with_writer(TeeLogMakeWriter { file })
        .try_init();
}

fn load_fallback_embedded_icon() -> Option<(Vec<u8>, u32, u32)> {
    const EMBEDDED_ICO: &[u8] = include_bytes!("../../../assets/icons/icon.ico");
    let img = image::load_from_memory(EMBEDDED_ICO).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some((img.into_raw(), width, height))
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn should_execute_delayed_trim(
    trim_generation: &AtomicU64,
    main_window_hidden: &AtomicBool,
    hwnd_raw: &AtomicIsize,
    expected_gen: u64,
) -> bool {
    let suppressed = main_window_hidden.load(Ordering::Acquire)
        || is_hwnd_iconic(hwnd_raw.load(Ordering::Acquire));
    trim_generation.load(Ordering::Acquire) == expected_gen && suppressed
}

async fn run_delayed_trim_sequence<F: FnMut() + Send>(
    trim_generation: Arc<AtomicU64>,
    main_window_hidden: Arc<AtomicBool>,
    hwnd_raw: Arc<AtomicIsize>,
    expected_gen: u64,
    first_delay: Duration,
    second_delay: Duration,
    mut trim_fn: F,
) {
    tokio::time::sleep(first_delay).await;
    if !should_execute_delayed_trim(
        &trim_generation,
        &main_window_hidden,
        &hwnd_raw,
        expected_gen,
    ) {
        return;
    }
    trim_fn();

    tokio::time::sleep(second_delay).await;
    if !should_execute_delayed_trim(
        &trim_generation,
        &main_window_hidden,
        &hwnd_raw,
        expected_gen,
    ) {
        return;
    }
    trim_fn();
}

#[cfg(windows)]
fn is_hwnd_iconic(hwnd_raw: isize) -> bool {
    if hwnd_raw == 0 {
        return false;
    }
    // SAFETY: Thread-safe read-only Win32 query of minimized (`WS_MINIMIZE`) state.
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::IsIconic(
            hwnd_raw as windows_sys::Win32::Foundation::HWND,
        ) != 0
    }
}

#[cfg(not(windows))]
fn is_hwnd_iconic(_hwnd_raw: isize) -> bool {
    false
}

#[cfg(windows)]
fn should_execute_hidden_flush(
    trim_generation: &AtomicU64,
    main_window_hidden: &AtomicBool,
    hwnd_raw: &AtomicIsize,
    ui_hibernating: &AtomicBool,
    expected_gen: u64,
    require_hibernating: bool,
) -> bool {
    let suppressed = main_window_hidden.load(Ordering::Acquire)
        || is_hwnd_iconic(hwnd_raw.load(Ordering::Acquire));
    trim_generation.load(Ordering::Acquire) == expected_gen
        && suppressed
        && (!require_hibernating || ui_hibernating.load(Ordering::Acquire))
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
async fn run_hidden_flush_sequence<F: FnMut() + Send>(
    trim_generation: Arc<AtomicU64>,
    main_window_hidden: Arc<AtomicBool>,
    hwnd_raw: Arc<AtomicIsize>,
    ui_hibernating: Arc<AtomicBool>,
    expected_gen: u64,
    require_hibernating: bool,
    first_delay: Duration,
    second_delay: Duration,
    mut flush_fn: F,
) {
    tokio::time::sleep(first_delay).await;
    if !should_execute_hidden_flush(
        &trim_generation,
        &main_window_hidden,
        &hwnd_raw,
        &ui_hibernating,
        expected_gen,
        require_hibernating,
    ) {
        return;
    }
    flush_fn();

    tokio::time::sleep(second_delay).await;
    if !should_execute_hidden_flush(
        &trim_generation,
        &main_window_hidden,
        &hwnd_raw,
        &ui_hibernating,
        expected_gen,
        require_hibernating,
    ) {
        return;
    }
    flush_fn();
}

#[cfg(windows)]
fn post_hidden_root_paint(hwnd_raw: isize) -> bool {
    if hwnd_raw == 0 {
        return false;
    }
    let hwnd = hwnd_raw as windows_sys::Win32::Foundation::HWND;
    // SAFETY: Queues an explicit non-blocking `WM_PAINT` directly to the owning UI thread's
    // message queue (`QS_POSTMESSAGE`), bypassing Win32's `QS_PAINT` visibility gate (`RedrawWindow`
    // is ignored while `SW_HIDE`). `winit`'s `WM_PAINT` handler emits `WindowEvent::RedrawRequested`
    // without showing or focusing the hidden main window (zero visual flash).
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_PAINT};
        PostMessageW(hwnd, WM_PAINT, 0, 0) != 0
    }
}

#[cfg(windows)]
static ROOT_MINIMIZE_ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
#[cfg(windows)]
static ROOT_MINIMIZE_WAKER: OnceLock<Mutex<Option<std::sync::Weak<NativeWindowWaker>>>> =
    OnceLock::new();

#[cfg(windows)]
unsafe extern "system" fn root_minimize_subclass_wnd_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, DefWindowProcW, WM_NCDESTROY, WM_SIZE, WNDPROC,
    };

    let orig_raw = ROOT_MINIMIZE_ORIG_WNDPROC.load(Ordering::Acquire);
    let orig_proc: WNDPROC = if orig_raw != 0 {
        Some(std::mem::transmute::<
            isize,
            unsafe extern "system" fn(
                windows_sys::Win32::Foundation::HWND,
                u32,
                windows_sys::Win32::Foundation::WPARAM,
                windows_sys::Win32::Foundation::LPARAM,
            ) -> windows_sys::Win32::Foundation::LRESULT,
        >(orig_raw))
    } else {
        None
    };

    if msg == WM_NCDESTROY {
        if orig_raw != 0 {
            #[cfg(target_pointer_width = "64")]
            {
                let _ = windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                    hwnd,
                    windows_sys::Win32::UI::WindowsAndMessaging::GWLP_WNDPROC,
                    orig_raw,
                );
            }
            #[cfg(target_pointer_width = "32")]
            {
                let _ = windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongW(
                    hwnd,
                    windows_sys::Win32::UI::WindowsAndMessaging::GWLP_WNDPROC,
                    orig_raw as i32,
                );
            }
            ROOT_MINIMIZE_ORIG_WNDPROC.store(0, Ordering::Release);
        }
        if let Some(slot) = ROOT_MINIMIZE_WAKER.get() {
            if let Ok(mut guard) = slot.lock() {
                *guard = None;
            }
        }
    }

    let result = if let Some(prev) = orig_proc {
        CallWindowProcW(Some(prev), hwnd, msg, wparam, lparam)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    };

    // `WM_SIZE(SIZE_MINIMIZED)` is a non-queued (sent) message delivered directly to `WndProc`
    // (bypassing `PeekMessageW` / `with_msg_hook`). Intercept it right after `winit` updates
    // iconic state so any pending `WaitUntil` repaint timer or `RepaintNext` from `Resized(0, 0)`
    // is immediately collapsed and drained via `WM_PAINT` back into `ControlFlow::Wait`.
    if msg == WM_SIZE && wparam == WIN32_SIZE_MINIMIZED {
        if let Some(waker) = ROOT_MINIMIZE_WAKER
            .get()
            .and_then(|slot| slot.lock().ok())
            .and_then(|guard| guard.as_ref().and_then(std::sync::Weak::upgrade))
        {
            waker.on_win32_minimized();
        }
    }

    result
}

#[cfg(windows)]
fn install_win32_minimize_subclass(hwnd_raw: isize, waker: &Arc<NativeWindowWaker>) {
    if hwnd_raw == 0 {
        return;
    }
    let slot = ROOT_MINIMIZE_WAKER.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(Arc::downgrade(waker));
    }
    if ROOT_MINIMIZE_ORIG_WNDPROC.load(Ordering::Acquire) != 0 {
        return;
    }
    let hwnd = hwnd_raw as windows_sys::Win32::Foundation::HWND;
    let new_proc = root_minimize_subclass_wnd_proc as *const () as isize;
    // SAFETY: Subclasses the process's own main `winit` HWND on the UI thread, preserving the
    // previous `WNDPROC` in `ROOT_MINIMIZE_ORIG_WNDPROC` and restoring it on `WM_NCDESTROY`.
    let prev = unsafe {
        #[cfg(target_pointer_width = "64")]
        {
            windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                hwnd,
                windows_sys::Win32::UI::WindowsAndMessaging::GWLP_WNDPROC,
                new_proc,
            )
        }
        #[cfg(target_pointer_width = "32")]
        {
            windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongW(
                hwnd,
                windows_sys::Win32::UI::WindowsAndMessaging::GWLP_WNDPROC,
                new_proc as i32,
            ) as isize
        }
    };
    if prev != 0 && prev != new_proc {
        ROOT_MINIMIZE_ORIG_WNDPROC.store(prev, Ordering::Release);
    }
}

#[cfg(any(windows, test))]
const WIN32_MSG_PAINT: u32 = 0x000F;
#[cfg(any(windows, test))]
const WIN32_MSG_INPUT: u32 = 0x00FF;
#[cfg(windows)]
const WIN32_SIZE_MINIMIZED: usize = 1;

#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Win32HiddenMsgDecision {
    PassThrough,
    Swallow,
    PostCoalescedPaintAndPassThrough,
}

/// Pure Win32 `msg_hook` decision engine preventing `eframe 0.31` / `winit 0.30` from latching
/// permanently into `ControlFlow::Poll` (100% of 1 core) when the root HWND is hidden (`SW_HIDE`)
/// or minimized (`IsIconic`):
/// - Swallows `WM_INPUT` (raw mouse motion; caller runs `DefWindowProcW` for `RIM_INPUT` cleanup)
///   while no `eframe` window is visible, avoiding `eframe`'s initial `focused_viewport: Some(ROOT)`
///   + `DeviceEvent::MouseMotion` trap.
/// - Pairs any `Winit::WakeupMsg` (`UserEvent::RequestRepaint`) received while suppressed with a
///   single coalesced `WM_PAINT` so `eframe` immediately drains `RedrawRequested` back to `Wait`.
#[cfg(any(windows, test))]
#[allow(clippy::too_many_arguments)]
fn decide_win32_hidden_msg(
    msg_id: u32,
    msg_hwnd: isize,
    root_hwnd: isize,
    root_suppressed: bool,
    update_window_open: bool,
    winit_wakeup_msg_id: u32,
    hidden_paint_queued: &AtomicBool,
) -> Win32HiddenMsgDecision {
    if root_hwnd == 0 {
        return Win32HiddenMsgDecision::PassThrough;
    }
    if msg_id == WIN32_MSG_PAINT && msg_hwnd == root_hwnd {
        hidden_paint_queued.store(false, Ordering::Release);
        return Win32HiddenMsgDecision::PassThrough;
    }
    if !root_suppressed || update_window_open {
        return Win32HiddenMsgDecision::PassThrough;
    }
    if msg_id == WIN32_MSG_INPUT {
        return Win32HiddenMsgDecision::Swallow;
    }
    if winit_wakeup_msg_id != 0
        && msg_id == winit_wakeup_msg_id
        && !hidden_paint_queued.swap(true, Ordering::AcqRel)
    {
        return Win32HiddenMsgDecision::PostCoalescedPaintAndPassThrough;
    }
    Win32HiddenMsgDecision::PassThrough
}

#[cfg(windows)]
fn set_dwm_window_corner_preference(hwnd_raw: isize, preference: u32) {
    if hwnd_raw == 0 {
        return;
    }

    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::LibraryLoader::{
        GetModuleHandleW, GetProcAddress, LoadLibraryW,
    };

    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMAPI_DLL_W: &[u16] = &[
        b'd' as u16,
        b'w' as u16,
        b'm' as u16,
        b'a' as u16,
        b'p' as u16,
        b'i' as u16,
        b'.' as u16,
        b'd' as u16,
        b'l' as u16,
        b'l' as u16,
        0,
    ];
    const PROC_NAME: &[u8] = b"DwmSetWindowAttribute\0";

    type DwmSetWindowAttributeFn = unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> i32;

    static DWM_SET_WINDOW_ATTRIBUTE: OnceLock<Option<DwmSetWindowAttributeFn>> = OnceLock::new();

    let func = *DWM_SET_WINDOW_ATTRIBUTE.get_or_init(|| {
        // SAFETY: Dynamically resolves `DwmSetWindowAttribute` from `dwmapi.dll` once per
        // process so Windows 10 or older systems degrade cleanly without extra crate dependencies.
        unsafe {
            let mut module = GetModuleHandleW(DWMAPI_DLL_W.as_ptr());
            if module.is_null() {
                module = LoadLibraryW(DWMAPI_DLL_W.as_ptr());
            }
            if module.is_null() {
                return None;
            }
            let proc_addr = GetProcAddress(module, PROC_NAME.as_ptr())?;
            Some(std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                DwmSetWindowAttributeFn,
            >(proc_addr))
        }
    });

    if let Some(dwm_set_window_attribute) = func {
        // SAFETY: `hwnd_raw` is a live Win32 window handle; `preference` is a 4-byte `u32`
        // matching `DWMWA_WINDOW_CORNER_PREFERENCE` (`33`). Errors on Windows 10 or older
        // are silently ignored.
        unsafe {
            let _ = dwm_set_window_attribute(
                hwnd_raw as HWND,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&preference as *const u32).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
}

#[cfg(windows)]
fn apply_win11_rounded_corners(hwnd_raw: isize) {
    const DWMWCP_ROUND: u32 = 2;
    set_dwm_window_corner_preference(hwnd_raw, DWMWCP_ROUND);
}

#[cfg(windows)]
mod windows_display_metrics {
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
    };
    use windows_sys::Win32::UI::HiDpi::{
        GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow, MDT_EFFECTIVE_DPI,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    /// Queries physical resolution `(width, height)` and OS DPI scale (`dpi / 96.0`) for the
    /// primary monitor.
    pub(super) fn query_primary_display_metrics(main_hwnd_raw: isize) -> Option<(u32, u32, f32)> {
        // SAFETY: Read-only thread-safe Win32 display/DPI queries.
        unsafe {
            let primary_mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            let mut phys_w = GetSystemMetrics(SM_CXSCREEN).max(0) as u32;
            let mut phys_h = GetSystemMetrics(SM_CYSCREEN).max(0) as u32;
            let mut dpi: u32 = 0;

            if !primary_mon.is_null() {
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    rcMonitor: RECT {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0,
                    },
                    rcWork: RECT {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0,
                    },
                    dwFlags: 0,
                };
                if GetMonitorInfoW(primary_mon, &mut mi) != 0 {
                    let mw = (mi.rcMonitor.right - mi.rcMonitor.left).max(0) as u32;
                    let mh = (mi.rcMonitor.bottom - mi.rcMonitor.top).max(0) as u32;
                    if mw > 0 && mh > 0 {
                        phys_w = mw;
                        phys_h = mh;
                    }
                }
                let mut dx: u32 = 0;
                let mut dy: u32 = 0;
                if GetDpiForMonitor(primary_mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) == 0 && dx > 0
                {
                    dpi = dx;
                }
            }
            if dpi == 0 && main_hwnd_raw != 0 {
                let d = GetDpiForWindow(main_hwnd_raw as HWND);
                if d > 0 {
                    dpi = d;
                }
            }
            if dpi == 0 {
                let d = GetDpiForSystem();
                dpi = if d > 0 { d } else { 96 };
            }

            if phys_w == 0 || phys_h == 0 {
                return None;
            }
            let os_scale = (dpi as f32 / 96.0).clamp(1.0, 4.0);
            Some((phys_w, phys_h, os_scale))
        }
    }
}

#[cfg(target_os = "macos")]
mod macos_native {
    use super::{parse_deep_link_url, WindowController};
    use cp_types::{CoreCommand, DESKTOP_WIDGET_WINDOW_TITLE, FLOATING_PILL_WINDOW_TITLE};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::ffi::{c_char, c_int, c_void, CStr, CString};
    use std::ptr;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicPtr, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};
    use tokio::sync::mpsc;

    #[cfg(target_arch = "aarch64")]
    type ObjcBool = bool;
    #[cfg(not(target_arch = "aarch64"))]
    type ObjcBool = i8;

    #[cfg(target_arch = "aarch64")]
    const OBJC_YES: ObjcBool = true;
    #[cfg(not(target_arch = "aarch64"))]
    const OBJC_YES: ObjcBool = 1;

    #[cfg(target_arch = "aarch64")]
    const OBJC_NO: ObjcBool = false;
    #[cfg(not(target_arch = "aarch64"))]
    const OBJC_NO: ObjcBool = 0;

    #[inline]
    fn objc_bool_is_false(v: ObjcBool) -> bool {
        v == OBJC_NO
    }

    const K_CG_DESKTOP_ICON_WINDOW_LEVEL_KEY: i32 = 18;
    const K_CG_FLOATING_WINDOW_LEVEL_KEY: i32 = 5;
    const NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES: usize = 1 << 0;
    const NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY: usize = 1 << 4;
    const NS_WINDOW_COLLECTION_BEHAVIOR_IGNORES_CYCLE: usize = 1 << 6;

    const NS_WINDOW_STYLE_MASK_TITLED: usize = 1 << 0;
    const NS_WINDOW_STYLE_MASK_CLOSABLE: usize = 1 << 1;
    const NS_WINDOW_STYLE_MASK_MINIATURIZABLE: usize = 1 << 2;
    const NS_WINDOW_STYLE_MASK_RESIZABLE: usize = 1 << 3;
    const NS_WINDOW_STYLE_MASK_FULL_SIZE_CONTENT_VIEW: usize = 1 << 15;
    const NS_WINDOW_BASE_CHROME_MASK: usize = NS_WINDOW_STYLE_MASK_TITLED
        | NS_WINDOW_STYLE_MASK_CLOSABLE
        | NS_WINDOW_STYLE_MASK_MINIATURIZABLE
        | NS_WINDOW_STYLE_MASK_RESIZABLE;
    const NS_WINDOW_TITLE_VISIBLE: isize = 0;
    const NS_WINDOW_TITLE_HIDDEN: isize = 1;

    const K_INTERNET_EVENT_CLASS: u32 = 0x4755_524C; // 'GURL'
    const K_AE_GET_URL: u32 = 0x4755_524C; // 'GURL'
    const KEY_DIRECT_OBJECT: u32 = 0x2D2D_2D2D; // '----'
    const URL_DEDUP_WINDOW: Duration = Duration::from_millis(500);

    type MsgSend0 = unsafe extern "C" fn(*mut c_void, *const c_void) -> *mut c_void;
    type MsgSend0Bool = unsafe extern "C" fn(*mut c_void, *const c_void) -> ObjcBool;
    type MsgSend0Isize = unsafe extern "C" fn(*mut c_void, *const c_void) -> isize;
    type MsgSend0Usize = unsafe extern "C" fn(*mut c_void, *const c_void) -> usize;
    type MsgSend0CStr = unsafe extern "C" fn(*mut c_void, *const c_void) -> *const c_char;
    type MsgSend1Ptr = unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void);
    type MsgSend1PtrRetPtr =
        unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void) -> *mut c_void;
    type MsgSend1CStrRetPtr =
        unsafe extern "C" fn(*mut c_void, *const c_void, *const c_char) -> *mut c_void;
    type MsgSend1Isize = unsafe extern "C" fn(*mut c_void, *const c_void, isize) -> ObjcBool;
    type MsgSend1IsizeVoid = unsafe extern "C" fn(*mut c_void, *const c_void, isize);
    type MsgSend1UsizeVoid = unsafe extern "C" fn(*mut c_void, *const c_void, usize);
    type MsgSend1UsizeRetPtr =
        unsafe extern "C" fn(*mut c_void, *const c_void, usize) -> *mut c_void;
    type MsgSend1F64Void = unsafe extern "C" fn(*mut c_void, *const c_void, f64);
    type MsgSend1U32RetPtr = unsafe extern "C" fn(*mut c_void, *const c_void, u32) -> *mut c_void;
    type MsgSend1Bool = unsafe extern "C" fn(*mut c_void, *const c_void, ObjcBool);
    type MsgSend2PtrRetBool =
        unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void, *mut c_void) -> ObjcBool;
    type MsgSend2PtrU32U32Void =
        unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void, *const c_void, u32, u32);
    type MsgSend3PtrSelPtrRetPtr = unsafe extern "C" fn(
        *mut c_void,
        *const c_void,
        *mut c_void,
        *const c_void,
        *mut c_void,
    ) -> *mut c_void;
    type MsgSend3SelPtrPtrRetBool = unsafe extern "C" fn(
        *mut c_void,
        *const c_void,
        *const c_void,
        *mut c_void,
        *mut c_void,
    ) -> ObjcBool;
    type MsgSendVoid = unsafe extern "C" fn(*mut c_void, *const c_void);
    type ReopenImp =
        unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void, ObjcBool) -> ObjcBool;
    type OpenUrlsImp = unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void, *mut c_void);

    #[cfg(target_arch = "aarch64")]
    const REOPEN_METHOD_TYPES: &CStr = c"B@:@B";
    #[cfg(not(target_arch = "aarch64"))]
    const REOPEN_METHOD_TYPES: &CStr = c"c@:@c";
    const OPEN_URLS_METHOD_TYPES: &CStr = c"v@:@@";
    const EDIT_ACTION_METHOD_TYPES: &CStr = c"v@:@";

    enum PendingMacEditEvent {
        Paste(String),
        Copy,
        Cut,
        SelectAll,
    }

    static DOCK_REOPEN_WAKER: OnceLock<Arc<dyn WindowController>> = OnceLock::new();
    static URL_EVENT_CMD_TX: OnceLock<mpsc::UnboundedSender<CoreCommand>> = OnceLock::new();
    static MAIN_NS_WINDOW: AtomicIsize = AtomicIsize::new(0);
    static ORIG_REOPEN_IMP: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
    static ORIG_OPEN_URLS_IMP: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
    static HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);
    static DESIRED_WIDGET_PIN_DESKTOP: AtomicBool = AtomicBool::new(false);
    static DESIRED_USE_WINDOW_FRAME: AtomicBool = AtomicBool::new(false);

    static PENDING_EDIT_EVENTS: Mutex<Vec<PendingMacEditEvent>> = Mutex::new(Vec::new());
    static EDIT_EVENT_EGUI_CTX: Mutex<Option<egui::Context>> = Mutex::new(None);
    static EDIT_MENU_INSTALL_SCHEDULED: AtomicBool = AtomicBool::new(false);
    static EDIT_MENU_TARGET: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());

    static PENDING_MACOS_URLS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static RECENT_MACOS_URL: Mutex<Option<(String, Instant)>> = Mutex::new(None);
    static EARLY_URL_HANDLER_INSTALLED: AtomicBool = AtomicBool::new(false);
    static URL_EVENT_TARGET: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());

    #[repr(C)]
    struct DispatchObject {
        _private: [u8; 0],
    }

    #[link(name = "objc", kind = "dylib")]
    extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn objc_lookUpClass(name: *const c_char) -> *mut c_void;
        fn objc_allocateClassPair(
            superclass: *mut c_void,
            name: *const c_char,
            extra_bytes: usize,
        ) -> *mut c_void;
        fn objc_registerClassPair(cls: *mut c_void);
        fn sel_registerName(name: *const c_char) -> *const c_void;
        fn object_getClass(obj: *mut c_void) -> *mut c_void;
        fn class_getInstanceMethod(cls: *mut c_void, sel: *const c_void) -> *mut c_void;
        fn method_getImplementation(method: *mut c_void) -> *mut c_void;
        fn method_setImplementation(method: *mut c_void, imp: *mut c_void) -> *mut c_void;
        fn class_addMethod(
            cls: *mut c_void,
            sel: *const c_void,
            imp: *mut c_void,
            types: *const c_char,
        ) -> ObjcBool;
        fn objc_msgSend();
    }

    #[link(name = "AppKit", kind = "framework")]
    extern "C" {}

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGWindowLevelForKey(key: i32) -> i32;
    }

    #[link(name = "System", kind = "dylib")]
    extern "C" {
        static _dispatch_main_q: DispatchObject;
        fn pthread_main_np() -> c_int;
        fn dispatch_async_f(
            queue: *mut c_void,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
    }

    pub(super) fn is_hook_installed() -> bool {
        HOOK_INSTALLED.load(Ordering::Acquire)
    }

    pub(super) fn set_main_ns_window(ns_window: isize) {
        MAIN_NS_WINDOW.store(ns_window, Ordering::Release);
    }

    pub(super) fn clear_main_ns_window() {
        MAIN_NS_WINDOW.store(0, Ordering::Release);
    }

    pub(super) fn has_main_ns_window() -> bool {
        MAIN_NS_WINDOW.load(Ordering::Acquire) != 0
    }

    pub(super) fn set_edit_egui_ctx(ctx: egui::Context) {
        if let Ok(mut guard) = EDIT_EVENT_EGUI_CTX.lock() {
            *guard = Some(ctx);
        }
    }

    pub(super) fn clear_edit_egui_ctx() {
        if let Ok(mut guard) = EDIT_EVENT_EGUI_CTX.lock() {
            *guard = None;
        }
    }

    fn push_edit_event(event: PendingMacEditEvent) {
        if let Ok(mut queue) = PENDING_EDIT_EVENTS.lock() {
            queue.push(event);
        }
        if let Ok(guard) = EDIT_EVENT_EGUI_CTX.lock() {
            if let Some(ctx) = guard.as_ref() {
                ctx.request_repaint();
            }
        }
    }

    pub(super) fn drain_pending_edit_events() -> Vec<egui::Event> {
        let pending = match PENDING_EDIT_EVENTS.lock() {
            Ok(mut queue) if !queue.is_empty() => std::mem::take(&mut *queue),
            _ => return Vec::new(),
        };
        let mut out = Vec::with_capacity(pending.len());
        for ev in pending {
            match ev {
                PendingMacEditEvent::Paste(text) => out.push(egui::Event::Paste(text)),
                PendingMacEditEvent::Copy => out.push(egui::Event::Copy),
                PendingMacEditEvent::Cut => out.push(egui::Event::Cut),
                PendingMacEditEvent::SelectAll => out.push(egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: Some(egui::Key::A),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers {
                        mac_cmd: true,
                        command: true,
                        ..egui::Modifiers::NONE
                    },
                }),
            }
        }
        out
    }

    unsafe fn read_nspasteboard_string() -> Option<String> {
        let pb_cls = objc_getClass(c"NSPasteboard".as_ptr());
        let ns_str_cls = objc_getClass(c"NSString".as_ptr());
        if pb_cls.is_null() || ns_str_cls.is_null() {
            return None;
        }
        let msg_send_0 = std::mem::transmute::<*const (), MsgSend0>(objc_msgSend as *const ());
        let msg_send_0_cstr =
            std::mem::transmute::<*const (), MsgSend0CStr>(objc_msgSend as *const ());
        let msg_send_1_cstr_ret_ptr =
            std::mem::transmute::<*const (), MsgSend1CStrRetPtr>(objc_msgSend as *const ());
        let msg_send_1_ptr_ret_ptr =
            std::mem::transmute::<*const (), MsgSend1PtrRetPtr>(objc_msgSend as *const ());

        let pb = msg_send_0(pb_cls, sel_registerName(c"generalPasteboard".as_ptr()));
        if pb.is_null() {
            return None;
        }

        let sel_str_utf8 = sel_registerName(c"stringWithUTF8String:".as_ptr());
        let sel_string_for_type = sel_registerName(c"stringForType:".as_ptr());
        let sel_utf8_string = sel_registerName(c"UTF8String".as_ptr());

        const PASTEBOARD_TYPES: [&CStr; 3] = [
            c"public.utf8-plain-text",
            c"NSStringPboardType",
            c"public.url",
        ];

        for ptype in PASTEBOARD_TYPES {
            let ns_type = msg_send_1_cstr_ret_ptr(ns_str_cls, sel_str_utf8, ptype.as_ptr());
            if ns_type.is_null() {
                continue;
            }
            let ns_val = msg_send_1_ptr_ret_ptr(pb, sel_string_for_type, ns_type);
            if ns_val.is_null() {
                continue;
            }
            let utf8_ptr = msg_send_0_cstr(ns_val, sel_utf8_string);
            if utf8_ptr.is_null() {
                continue;
            }
            let text = CStr::from_ptr(utf8_ptr).to_string_lossy();
            if !text.is_empty() {
                return Some(text.replace("\r\n", "\n"));
            }
        }
        None
    }

    pub(super) fn write_nspasteboard_string(text: &str) {
        if text.is_empty() {
            return;
        }
        let clean = if text.as_bytes().contains(&0) {
            text.replace('\0', "")
        } else {
            text.to_string()
        };
        let Ok(c_text) = CString::new(clean) else {
            return;
        };
        // SAFETY: Invoked on the macOS main thread from `eframe::App::update`.
        // All Objective-C selectors use exact fixed-argument signatures and null-checks.
        unsafe {
            let pb_cls = objc_getClass(c"NSPasteboard".as_ptr());
            let ns_str_cls = objc_getClass(c"NSString".as_ptr());
            if pb_cls.is_null() || ns_str_cls.is_null() {
                return;
            }
            let msg_send_0 = std::mem::transmute::<*const (), MsgSend0>(objc_msgSend as *const ());
            let msg_send_0_isize =
                std::mem::transmute::<*const (), MsgSend0Isize>(objc_msgSend as *const ());
            let msg_send_1_cstr_ret_ptr =
                std::mem::transmute::<*const (), MsgSend1CStrRetPtr>(objc_msgSend as *const ());
            let msg_send_2_ptr_ret_bool =
                std::mem::transmute::<*const (), MsgSend2PtrRetBool>(objc_msgSend as *const ());

            let pb = msg_send_0(pb_cls, sel_registerName(c"generalPasteboard".as_ptr()));
            if pb.is_null() {
                return;
            }
            let sel_str_utf8 = sel_registerName(c"stringWithUTF8String:".as_ptr());
            let ns_value = msg_send_1_cstr_ret_ptr(ns_str_cls, sel_str_utf8, c_text.as_ptr());
            let ns_type = msg_send_1_cstr_ret_ptr(
                ns_str_cls,
                sel_str_utf8,
                c"public.utf8-plain-text".as_ptr(),
            );
            if ns_value.is_null() || ns_type.is_null() {
                return;
            }
            let _ = msg_send_0_isize(pb, sel_registerName(c"clearContents".as_ptr()));
            let _ = msg_send_2_ptr_ret_bool(
                pb,
                sel_registerName(c"setString:forType:".as_ptr()),
                ns_value,
                ns_type,
            );
        }
    }

    unsafe fn forward_edit_to_native_panel_if_key(
        std_selector: &CStr,
        sender: *mut c_void,
    ) -> bool {
        let ns_app_cls = objc_getClass(c"NSApplication".as_ptr());
        if ns_app_cls.is_null() {
            return false;
        }
        let msg_send_0 = std::mem::transmute::<*const (), MsgSend0>(objc_msgSend as *const ());
        let ns_app = msg_send_0(ns_app_cls, sel_registerName(c"sharedApplication".as_ptr()));
        if ns_app.is_null() {
            return false;
        }
        let key_win = msg_send_0(ns_app, sel_registerName(c"keyWindow".as_ptr()));
        let main_win = MAIN_NS_WINDOW.load(Ordering::Acquire) as *mut c_void;
        // When a native macOS sheet/panel (e.g. NSOpenPanel / NSSavePanel) is key, route standard
        // Edit actions through the Cocoa responder chain instead of intercepting them for egui.
        if !key_win.is_null() && !main_win.is_null() && key_win != main_win {
            let msg_send_action = std::mem::transmute::<*const (), MsgSend3SelPtrPtrRetBool>(
                objc_msgSend as *const (),
            );
            let _ = msg_send_action(
                ns_app,
                sel_registerName(c"sendAction:to:from:".as_ptr()),
                sel_registerName(std_selector.as_ptr()),
                ptr::null_mut(),
                sender,
            );
            return true;
        }
        false
    }

    extern "C" fn handle_edit_cut(_this: *mut c_void, _cmd: *const c_void, sender: *mut c_void) {
        // SAFETY: Invoked by AppKit on the macOS main thread.
        if unsafe { forward_edit_to_native_panel_if_key(c"cut:", sender) } {
            return;
        }
        push_edit_event(PendingMacEditEvent::Cut);
    }

    extern "C" fn handle_edit_copy(_this: *mut c_void, _cmd: *const c_void, sender: *mut c_void) {
        // SAFETY: Invoked by AppKit on the macOS main thread.
        if unsafe { forward_edit_to_native_panel_if_key(c"copy:", sender) } {
            return;
        }
        push_edit_event(PendingMacEditEvent::Copy);
    }

    extern "C" fn handle_edit_paste(_this: *mut c_void, _cmd: *const c_void, sender: *mut c_void) {
        // SAFETY: Invoked by AppKit on the macOS main thread when Cmd+V / Edit->Paste triggers.
        if unsafe { forward_edit_to_native_panel_if_key(c"paste:", sender) } {
            return;
        }
        if let Some(text) = unsafe { read_nspasteboard_string() } {
            push_edit_event(PendingMacEditEvent::Paste(text));
        }
    }

    extern "C" fn handle_edit_select_all(
        _this: *mut c_void,
        _cmd: *const c_void,
        sender: *mut c_void,
    ) {
        // SAFETY: Invoked by AppKit on the macOS main thread.
        if unsafe { forward_edit_to_native_panel_if_key(c"selectAll:", sender) } {
            return;
        }
        push_edit_event(PendingMacEditEvent::SelectAll);
    }

    unsafe fn get_or_create_edit_menu_target() -> *mut c_void {
        let existing = EDIT_MENU_TARGET.load(Ordering::Acquire);
        if !existing.is_null() {
            return existing;
        }
        let ns_obj_cls = objc_getClass(c"NSObject".as_ptr());
        if ns_obj_cls.is_null() {
            return ptr::null_mut();
        }
        let cls_name = c"ClashMacaronEditMenuTarget";
        let mut target_cls = objc_lookUpClass(cls_name.as_ptr());
        if target_cls.is_null() {
            target_cls = objc_allocateClassPair(ns_obj_cls, cls_name.as_ptr(), 0);
            if target_cls.is_null() {
                return ptr::null_mut();
            }
            let methods: [(&CStr, *mut c_void); 4] = [
                (c"cpCut:", handle_edit_cut as *const () as *mut c_void),
                (c"cpCopy:", handle_edit_copy as *const () as *mut c_void),
                (c"cpPaste:", handle_edit_paste as *const () as *mut c_void),
                (
                    c"cpSelectAll:",
                    handle_edit_select_all as *const () as *mut c_void,
                ),
            ];
            for (sel_name, imp) in methods {
                let sel = sel_registerName(sel_name.as_ptr());
                let _ = class_addMethod(target_cls, sel, imp, EDIT_ACTION_METHOD_TYPES.as_ptr());
            }
            objc_registerClassPair(target_cls);
        }

        let msg_send_0 = std::mem::transmute::<*const (), MsgSend0>(objc_msgSend as *const ());
        let alloc = msg_send_0(target_cls, sel_registerName(c"alloc".as_ptr()));
        if alloc.is_null() {
            return ptr::null_mut();
        }
        let instance = msg_send_0(alloc, sel_registerName(c"init".as_ptr()));
        if !instance.is_null() {
            EDIT_MENU_TARGET.store(instance, Ordering::Release);
        }
        instance
    }

    unsafe fn install_edit_menu_on_main_thread() {
        let ns_app_cls = objc_getClass(c"NSApplication".as_ptr());
        let ns_menu_cls = objc_getClass(c"NSMenu".as_ptr());
        let ns_menu_item_cls = objc_getClass(c"NSMenuItem".as_ptr());
        let ns_str_cls = objc_getClass(c"NSString".as_ptr());
        if ns_app_cls.is_null()
            || ns_menu_cls.is_null()
            || ns_menu_item_cls.is_null()
            || ns_str_cls.is_null()
        {
            return;
        }

        let msg_send_0 = std::mem::transmute::<*const (), MsgSend0>(objc_msgSend as *const ());
        let msg_send_0_usize =
            std::mem::transmute::<*const (), MsgSend0Usize>(objc_msgSend as *const ());
        let msg_send_0_cstr =
            std::mem::transmute::<*const (), MsgSend0CStr>(objc_msgSend as *const ());
        let msg_send_1_ptr =
            std::mem::transmute::<*const (), MsgSend1Ptr>(objc_msgSend as *const ());
        let msg_send_1_ptr_ret_ptr =
            std::mem::transmute::<*const (), MsgSend1PtrRetPtr>(objc_msgSend as *const ());
        let msg_send_1_cstr_ret_ptr =
            std::mem::transmute::<*const (), MsgSend1CStrRetPtr>(objc_msgSend as *const ());
        let msg_send_1_usize_ret_ptr =
            std::mem::transmute::<*const (), MsgSend1UsizeRetPtr>(objc_msgSend as *const ());
        let msg_send_3_ptr_sel_ptr_ret_ptr =
            std::mem::transmute::<*const (), MsgSend3PtrSelPtrRetPtr>(objc_msgSend as *const ());
        let msg_send_void =
            std::mem::transmute::<*const (), MsgSendVoid>(objc_msgSend as *const ());

        let ns_app = msg_send_0(ns_app_cls, sel_registerName(c"sharedApplication".as_ptr()));
        if ns_app.is_null() {
            return;
        }

        let sel_str_utf8 = sel_registerName(c"stringWithUTF8String:".as_ptr());
        let sel_alloc = sel_registerName(c"alloc".as_ptr());
        let sel_release = sel_registerName(c"release".as_ptr());
        let sel_init_with_title = sel_registerName(c"initWithTitle:".as_ptr());
        let sel_title = sel_registerName(c"title".as_ptr());
        let sel_utf8 = sel_registerName(c"UTF8String".as_ptr());
        let sel_submenu = sel_registerName(c"submenu".as_ptr());

        let empty_str = msg_send_1_cstr_ret_ptr(ns_str_cls, sel_str_utf8, c"".as_ptr());
        let edit_title = msg_send_1_cstr_ret_ptr(ns_str_cls, sel_str_utf8, c"Edit".as_ptr());
        if empty_str.is_null() || edit_title.is_null() {
            return;
        }

        let mut main_menu = msg_send_0(ns_app, sel_registerName(c"mainMenu".as_ptr()));
        if main_menu.is_null() {
            let menu_alloc = msg_send_0(ns_menu_cls, sel_alloc);
            if menu_alloc.is_null() {
                return;
            }
            let created_menu = msg_send_1_ptr_ret_ptr(menu_alloc, sel_init_with_title, empty_str);
            if created_menu.is_null() {
                return;
            }
            msg_send_1_ptr(
                ns_app,
                sel_registerName(c"setMainMenu:".as_ptr()),
                created_menu,
            );
            msg_send_void(created_menu, sel_release);
            main_menu = created_menu;
        }

        let item_array = msg_send_0(main_menu, sel_registerName(c"itemArray".as_ptr()));
        if !item_array.is_null() {
            let sel_count = sel_registerName(c"count".as_ptr());
            let sel_object_at_index = sel_registerName(c"objectAtIndex:".as_ptr());
            let count = msg_send_0_usize(item_array, sel_count);
            for idx in 0..count {
                let item = msg_send_1_usize_ret_ptr(item_array, sel_object_at_index, idx);
                if item.is_null() {
                    continue;
                }
                let title_ns = msg_send_0(item, sel_title);
                if !title_ns.is_null() {
                    let utf8_ptr = msg_send_0_cstr(title_ns, sel_utf8);
                    if !utf8_ptr.is_null() && CStr::from_ptr(utf8_ptr).to_bytes() == b"Edit" {
                        return;
                    }
                }
                let sub = msg_send_0(item, sel_submenu);
                if !sub.is_null() {
                    let sub_title = msg_send_0(sub, sel_title);
                    if !sub_title.is_null() {
                        let utf8_ptr = msg_send_0_cstr(sub_title, sel_utf8);
                        if !utf8_ptr.is_null() && CStr::from_ptr(utf8_ptr).to_bytes() == b"Edit" {
                            return;
                        }
                    }
                }
            }
        }

        let target = get_or_create_edit_menu_target();
        if target.is_null() {
            return;
        }

        let edit_item_alloc = msg_send_0(ns_menu_item_cls, sel_alloc);
        if edit_item_alloc.is_null() {
            return;
        }
        let edit_item = msg_send_3_ptr_sel_ptr_ret_ptr(
            edit_item_alloc,
            sel_registerName(c"initWithTitle:action:keyEquivalent:".as_ptr()),
            edit_title,
            ptr::null(),
            empty_str,
        );
        if edit_item.is_null() {
            return;
        }
        let edit_menu_alloc = msg_send_0(ns_menu_cls, sel_alloc);
        if edit_menu_alloc.is_null() {
            msg_send_void(edit_item, sel_release);
            return;
        }
        let edit_menu = msg_send_1_ptr_ret_ptr(edit_menu_alloc, sel_init_with_title, edit_title);
        if edit_menu.is_null() {
            msg_send_void(edit_item, sel_release);
            return;
        }

        let sel_add_item_with_title =
            sel_registerName(c"addItemWithTitle:action:keyEquivalent:".as_ptr());
        let sel_set_target = sel_registerName(c"setTarget:".as_ptr());

        let entries: [(&CStr, &CStr, &CStr); 4] = [
            (c"Cut", c"cpCut:", c"x"),
            (c"Copy", c"cpCopy:", c"c"),
            (c"Paste", c"cpPaste:", c"v"),
            (c"Select All", c"cpSelectAll:", c"a"),
        ];
        for (label, sel_name, key_eq) in entries {
            let ns_label = msg_send_1_cstr_ret_ptr(ns_str_cls, sel_str_utf8, label.as_ptr());
            let ns_key = msg_send_1_cstr_ret_ptr(ns_str_cls, sel_str_utf8, key_eq.as_ptr());
            if ns_label.is_null() || ns_key.is_null() {
                continue;
            }
            let item = msg_send_3_ptr_sel_ptr_ret_ptr(
                edit_menu,
                sel_add_item_with_title,
                ns_label,
                sel_registerName(sel_name.as_ptr()),
                ns_key,
            );
            if !item.is_null() {
                msg_send_1_ptr(item, sel_set_target, target);
            }
        }

        msg_send_1_ptr(
            edit_item,
            sel_registerName(c"setSubmenu:".as_ptr()),
            edit_menu,
        );
        msg_send_1_ptr(main_menu, sel_registerName(c"addItem:".as_ptr()), edit_item);
        msg_send_void(edit_menu, sel_release);
        msg_send_void(edit_item, sel_release);
        tracing::debug!("installed macOS Edit menu (Cut/Copy/Paste/Select All)");
    }

    extern "C" fn install_edit_menu_trampoline(_ctx: *mut c_void) {
        // SAFETY: Runs on `_dispatch_main_q` after `winit` finishes initializing its default menu.
        unsafe {
            install_edit_menu_on_main_thread();
        }
    }

    /// Defers installation of an AppKit `Edit` menu (`Cmd+X/C/V/A`) bound to our explicit
    /// `ClashMacaronEditMenuTarget` so shortcuts work across all IMEs and bypass `arboard`.
    pub(super) fn install_edit_menu() {
        if EDIT_MENU_INSTALL_SCHEDULED.swap(true, Ordering::AcqRel) {
            return;
        }
        // SAFETY: Schedules one-shot menu installation onto `_dispatch_main_q`.
        unsafe {
            dispatch_async_f(
                ptr::addr_of!(_dispatch_main_q).cast_mut().cast::<c_void>(),
                ptr::null_mut(),
                install_edit_menu_trampoline,
            );
        }
    }

    fn should_dedup_macos_url(trimmed_url: &str) -> bool {
        let now = Instant::now();
        if let Ok(mut guard) = RECENT_MACOS_URL.lock() {
            if let Some((ref prev_url, prev_time)) = *guard {
                if prev_url == trimmed_url
                    && now.saturating_duration_since(prev_time) < URL_DEDUP_WINDOW
                {
                    return true;
                }
            }
            *guard = Some((trimmed_url.to_string(), now));
        }
        false
    }

    fn dispatch_parsed_macos_url(
        raw_url: &str,
        tx: &mpsc::UnboundedSender<CoreCommand>,
        waker: Option<&Arc<dyn WindowController>>,
    ) {
        if let Some(action) = cp_core::widget_bridge::parse_widget_action_url(raw_url) {
            let wakes = action.wakes_main_window();
            let _ = tx.send(CoreCommand::ExecuteWidgetAction(action));
            if wakes {
                if let Some(w) = waker {
                    w.show_and_focus();
                }
            }
        } else if let Some((name, url)) = parse_deep_link_url(raw_url) {
            let _ = tx.send(CoreCommand::AddRemoteProfile { name, url });
            if let Some(w) = waker {
                w.show_and_focus();
            }
        }
    }

    fn dispatch_or_buffer_macos_url(raw_url: &str) {
        let trimmed = raw_url.trim();
        if trimmed.is_empty() || should_dedup_macos_url(trimmed) {
            return;
        }
        if let Some(tx) = URL_EVENT_CMD_TX.get() {
            dispatch_parsed_macos_url(trimmed, tx, DOCK_REOPEN_WAKER.get());
        } else if let Ok(mut pending) = PENDING_MACOS_URLS.lock() {
            pending.push(trimmed.to_string());
        }
    }

    fn flush_pending_macos_urls() {
        let Some(tx) = URL_EVENT_CMD_TX.get() else {
            return;
        };
        let buffered = match PENDING_MACOS_URLS.lock() {
            Ok(mut pending) if !pending.is_empty() => std::mem::take(&mut *pending),
            _ => return,
        };
        let waker = DOCK_REOPEN_WAKER.get();
        for raw_url in buffered {
            dispatch_parsed_macos_url(&raw_url, tx, waker);
        }
    }

    extern "C" fn handle_get_url_event(
        _this: *mut c_void,
        _cmd: *const c_void,
        event: *mut c_void,
        _reply_event: *mut c_void,
    ) {
        if event.is_null() {
            return;
        }
        // SAFETY: Invoked by `NSAppleEventManager` on the macOS main thread with a live
        // `NSAppleEventDescriptor*`. Every Objective-C call uses an exact fixed-argument ABI.
        unsafe {
            let msg_send_0 = std::mem::transmute::<*const (), MsgSend0>(objc_msgSend as *const ());
            let msg_send_0_cstr =
                std::mem::transmute::<*const (), MsgSend0CStr>(objc_msgSend as *const ());
            let msg_send_1_u32_ret_ptr =
                std::mem::transmute::<*const (), MsgSend1U32RetPtr>(objc_msgSend as *const ());

            let desc = msg_send_1_u32_ret_ptr(
                event,
                sel_registerName(c"paramDescriptorForKeyword:".as_ptr()),
                KEY_DIRECT_OBJECT,
            );
            if desc.is_null() {
                return;
            }
            let str_val = msg_send_0(desc, sel_registerName(c"stringValue".as_ptr()));
            if str_val.is_null() {
                return;
            }
            let utf8_ptr = msg_send_0_cstr(str_val, sel_registerName(c"UTF8String".as_ptr()));
            if utf8_ptr.is_null() {
                return;
            }
            if let Ok(raw_url) = CStr::from_ptr(utf8_ptr).to_str() {
                dispatch_or_buffer_macos_url(raw_url);
            }
        }
    }

    /// Installs an early `NSAppleEventManager` (`kInternetEventClass` / `kAEGetURL`) handler
    /// before `eframe::run_native` boots AppKit so cold-launch `clash://install-config?...` URLs
    /// delivered during startup are captured and replayed once the command channel is ready.
    pub(super) fn install_early_url_event_handler() {
        if EARLY_URL_HANDLER_INSTALLED.swap(true, Ordering::AcqRel) {
            return;
        }
        // SAFETY: Invoked once on the macOS main thread before `eframe::run_native`.
        // Allocates a process-lifetime Objective-C target (`ClashMacaronUrlEventTarget`) and
        // registers it on `NSAppleEventManager.sharedAppleEventManager`.
        unsafe {
            let mgr_cls = objc_getClass(c"NSAppleEventManager".as_ptr());
            let ns_obj_cls = objc_getClass(c"NSObject".as_ptr());
            if mgr_cls.is_null() || ns_obj_cls.is_null() {
                EARLY_URL_HANDLER_INSTALLED.store(false, Ordering::Release);
                return;
            }

            let cls_name = c"ClashMacaronUrlEventTarget";
            let mut target_cls = objc_lookUpClass(cls_name.as_ptr());
            if target_cls.is_null() {
                target_cls = objc_allocateClassPair(ns_obj_cls, cls_name.as_ptr(), 0);
                if target_cls.is_null() {
                    EARLY_URL_HANDLER_INSTALLED.store(false, Ordering::Release);
                    return;
                }
                let sel_handle = sel_registerName(c"handleGetURLEvent:withReplyEvent:".as_ptr());
                let imp = handle_get_url_event as *const () as *mut c_void;
                let _ =
                    class_addMethod(target_cls, sel_handle, imp, OPEN_URLS_METHOD_TYPES.as_ptr());
                objc_registerClassPair(target_cls);
            }

            let msg_send_0 = std::mem::transmute::<*const (), MsgSend0>(objc_msgSend as *const ());
            let msg_send_2_ptr_u32_u32 =
                std::mem::transmute::<*const (), MsgSend2PtrU32U32Void>(objc_msgSend as *const ());

            let target = {
                let existing = URL_EVENT_TARGET.load(Ordering::Acquire);
                if !existing.is_null() {
                    existing
                } else {
                    let alloc = msg_send_0(target_cls, sel_registerName(c"alloc".as_ptr()));
                    if alloc.is_null() {
                        EARLY_URL_HANDLER_INSTALLED.store(false, Ordering::Release);
                        return;
                    }
                    let init = msg_send_0(alloc, sel_registerName(c"init".as_ptr()));
                    if init.is_null() {
                        EARLY_URL_HANDLER_INSTALLED.store(false, Ordering::Release);
                        return;
                    }
                    URL_EVENT_TARGET.store(init, Ordering::Release);
                    init
                }
            };

            let mgr = msg_send_0(
                mgr_cls,
                sel_registerName(c"sharedAppleEventManager".as_ptr()),
            );
            if mgr.is_null() {
                EARLY_URL_HANDLER_INSTALLED.store(false, Ordering::Release);
                return;
            }

            let sel_set_handler =
                sel_registerName(c"setEventHandler:andSelector:forEventClass:andEventID:".as_ptr());
            let sel_handle = sel_registerName(c"handleGetURLEvent:withReplyEvent:".as_ptr());
            msg_send_2_ptr_u32_u32(
                mgr,
                sel_set_handler,
                target,
                sel_handle,
                K_INTERNET_EVENT_CLASS,
                K_AE_GET_URL,
            );
            tracing::debug!("installed early macOS NSAppleEventManager kAEGetURL handler");
        }
    }

    /// Extracts the main `NSWindow*` address (`isize`, or `0` if unavailable) from
    /// `eframe::CreationContext` via `raw-window-handle` (`[ns_view window]`).
    pub(super) fn extract_macos_ns_window(cc: &eframe::CreationContext<'_>) -> isize {
        let Ok(wh) = cc.window_handle() else {
            return 0;
        };
        let RawWindowHandle::AppKit(handle) = wh.as_raw() else {
            return 0;
        };
        let ns_view: *mut c_void = handle.ns_view.as_ptr();
        // SAFETY: Invoked on the macOS main thread inside `eframe::run_native`'s creator closure
        // with a live `NSView*`. `objc_msgSend` is transmuted to an exact fixed-argument function
        // pointer (`(id, SEL) -> id`) as required by Apple arm64 and x86_64 calling conventions.
        unsafe {
            let sel_window = sel_registerName(c"window".as_ptr());
            let msg_send_0 = std::mem::transmute::<*const (), MsgSend0>(objc_msgSend as *const ());
            msg_send_0(ns_view, sel_window) as isize
        }
    }

    pub(super) fn query_main_window_visible_on_main_thread() -> Option<bool> {
        let ns_window_raw = MAIN_NS_WINDOW.load(Ordering::Acquire);
        if ns_window_raw == 0 {
            return None;
        }
        // SAFETY: `pthread_main_np()` is thread-safe; we only invoke AppKit `NSWindow` getters
        // on the macOS main thread with a live `MAIN_NS_WINDOW`.
        unsafe {
            if pthread_main_np() == 0 {
                return None;
            }
            let win = ns_window_raw as *mut c_void;
            let msg_send_0_bool =
                std::mem::transmute::<*const (), MsgSend0Bool>(objc_msgSend as *const ());
            let visible = msg_send_0_bool(win, sel_registerName(c"isVisible".as_ptr()));
            let miniaturized = msg_send_0_bool(win, sel_registerName(c"isMiniaturized".as_ptr()));
            Some(!objc_bool_is_false(visible) && objc_bool_is_false(miniaturized))
        }
    }

    extern "C" fn handle_reopen_trampoline(
        this: *mut c_void,
        cmd: *const c_void,
        sender: *mut c_void,
        has_visible_windows: ObjcBool,
    ) -> ObjcBool {
        if let Some(waker) = DOCK_REOPEN_WAKER.get() {
            waker.show_and_focus();
        }
        let orig = ORIG_REOPEN_IMP.load(Ordering::Acquire);
        if !orig.is_null() {
            // SAFETY: `orig` was captured from `method_getImplementation` for
            // `applicationShouldHandleReopen:hasVisibleWindows:` with identical C/ObjC ABI.
            unsafe {
                let orig_fn = std::mem::transmute::<*mut c_void, ReopenImp>(orig);
                orig_fn(this, cmd, sender, has_visible_windows)
            }
        } else {
            OBJC_YES
        }
    }

    extern "C" fn handle_open_urls_trampoline(
        this: *mut c_void,
        cmd: *const c_void,
        application: *mut c_void,
        urls: *mut c_void,
    ) {
        if !urls.is_null() {
            // SAFETY: Invoked by AppKit on the macOS main thread with a live `NSArray<NSURL *>`.
            // All `objc_msgSend` casts use exact fixed-argument signatures and null-check every object.
            unsafe {
                let msg_send_0 =
                    std::mem::transmute::<*const (), MsgSend0>(objc_msgSend as *const ());
                let msg_send_0_usize =
                    std::mem::transmute::<*const (), MsgSend0Usize>(objc_msgSend as *const ());
                let msg_send_0_cstr =
                    std::mem::transmute::<*const (), MsgSend0CStr>(objc_msgSend as *const ());
                let msg_send_1_usize_ret_ptr = std::mem::transmute::<*const (), MsgSend1UsizeRetPtr>(
                    objc_msgSend as *const (),
                );
                let sel_count = sel_registerName(c"count".as_ptr());
                let sel_object_at_index = sel_registerName(c"objectAtIndex:".as_ptr());
                let sel_absolute_string = sel_registerName(c"absoluteString".as_ptr());
                let sel_utf8_string = sel_registerName(c"UTF8String".as_ptr());

                let count = msg_send_0_usize(urls, sel_count);
                for idx in 0..count {
                    let url_obj = msg_send_1_usize_ret_ptr(urls, sel_object_at_index, idx);
                    if url_obj.is_null() {
                        continue;
                    }
                    let abs_str = msg_send_0(url_obj, sel_absolute_string);
                    if abs_str.is_null() {
                        continue;
                    }
                    let utf8_ptr = msg_send_0_cstr(abs_str, sel_utf8_string);
                    if utf8_ptr.is_null() {
                        continue;
                    }
                    let Ok(raw_url) = CStr::from_ptr(utf8_ptr).to_str() else {
                        continue;
                    };
                    dispatch_or_buffer_macos_url(raw_url);
                }
            }
        }

        let orig = ORIG_OPEN_URLS_IMP.load(Ordering::Acquire);
        if !orig.is_null() {
            // SAFETY: `orig` was captured from `method_getImplementation` for
            // `application:openURLs:` with identical C/ObjC ABI.
            unsafe {
                let orig_fn = std::mem::transmute::<*mut c_void, OpenUrlsImp>(orig);
                orig_fn(this, cmd, application, urls);
            }
        }
    }

    extern "C" fn refresh_delegate_conformance_trampoline(_ctx: *mut c_void) {
        // SAFETY: Runs on `_dispatch_main_q` AFTER `applicationDidFinishLaunching:` returns so
        // winit startup notification delivery is never interrupted. Re-queries `[NSApp delegate]`,
        // retains it across `setDelegate:nil` -> `setDelegate:retained`, and releases it cleanly.
        unsafe {
            let ns_app_cls = objc_getClass(c"NSApplication".as_ptr());
            if ns_app_cls.is_null() {
                return;
            }
            let msg_send_0 = std::mem::transmute::<*const (), MsgSend0>(objc_msgSend as *const ());
            let msg_send_1_ptr =
                std::mem::transmute::<*const (), MsgSend1Ptr>(objc_msgSend as *const ());
            let msg_send_void =
                std::mem::transmute::<*const (), MsgSendVoid>(objc_msgSend as *const ());

            let ns_app = msg_send_0(ns_app_cls, sel_registerName(c"sharedApplication".as_ptr()));
            if ns_app.is_null() {
                return;
            }
            let delegate = msg_send_0(ns_app, sel_registerName(c"delegate".as_ptr()));
            if delegate.is_null() {
                return;
            }
            let sel_retain = sel_registerName(c"retain".as_ptr());
            let sel_release = sel_registerName(c"release".as_ptr());
            let sel_set_delegate = sel_registerName(c"setDelegate:".as_ptr());

            let retained = msg_send_0(delegate, sel_retain);
            if retained.is_null() {
                return;
            }
            msg_send_1_ptr(ns_app, sel_set_delegate, ptr::null_mut());
            msg_send_1_ptr(ns_app, sel_set_delegate, retained);
            msg_send_void(retained, sel_release);
        }
    }

    /// Hooks `applicationShouldHandleReopen:hasVisibleWindows:` and `application:openURLs:` on
    /// `winit`'s live `NSApplication` delegate so clicking the Dock icon restores the hidden main
    /// window and custom URL schemes (`clash-macaron://widget/...`, `clash://install-config?...`)
    /// dispatch directly to the running instance.
    pub(super) fn install_dock_reopen_hook(
        waker: Arc<dyn WindowController>,
        cmd_tx: mpsc::UnboundedSender<CoreCommand>,
    ) {
        let _ = DOCK_REOPEN_WAKER.set(waker);
        let _ = URL_EVENT_CMD_TX.set(cmd_tx);
        flush_pending_macos_urls();

        if HOOK_INSTALLED.load(Ordering::Acquire) {
            return;
        }

        // SAFETY: Called once on the macOS main thread after `winit` has created `NSApplication`
        // and installed its delegate. All `objc_msgSend` calls use exact fixed-argument signatures
        // and null-check every returned Objective-C object/class handle.
        unsafe {
            let ns_app_cls = objc_getClass(c"NSApplication".as_ptr());
            if ns_app_cls.is_null() {
                tracing::warn!("macOS NSApplication class unavailable; Dock reopen hook skipped");
                return;
            }
            let msg_send_0 = std::mem::transmute::<*const (), MsgSend0>(objc_msgSend as *const ());
            let sel_shared = sel_registerName(c"sharedApplication".as_ptr());
            let ns_app = msg_send_0(ns_app_cls, sel_shared);
            if ns_app.is_null() {
                tracing::warn!(
                    "macOS shared NSApplication instance unavailable; Dock reopen hook skipped"
                );
                return;
            }
            let sel_delegate = sel_registerName(c"delegate".as_ptr());
            let delegate = msg_send_0(ns_app, sel_delegate);
            if delegate.is_null() {
                tracing::warn!("macOS NSApplication delegate is null; Dock reopen hook skipped");
                return;
            }
            let cls = object_getClass(delegate);
            if cls.is_null() {
                tracing::warn!(
                    "macOS NSApplication delegate class unavailable; Dock reopen hook skipped"
                );
                return;
            }
            if HOOK_INSTALLED.swap(true, Ordering::AcqRel) {
                return;
            }

            let sel_reopen =
                sel_registerName(c"applicationShouldHandleReopen:hasVisibleWindows:".as_ptr());
            let imp_ptr = handle_reopen_trampoline as *const () as *mut c_void;
            let existing = class_getInstanceMethod(cls, sel_reopen);
            if !existing.is_null() {
                let orig = method_getImplementation(existing);
                ORIG_REOPEN_IMP.store(orig, Ordering::Release);
            }
            // Try `class_addMethod` first so inherited superclass methods are never mutated in place.
            let added = class_addMethod(cls, sel_reopen, imp_ptr, REOPEN_METHOD_TYPES.as_ptr());
            if !objc_bool_is_false(added) {
                tracing::debug!("installed macOS Dock reopen hook via class_addMethod");
            } else if !existing.is_null() {
                let _ = method_setImplementation(existing, imp_ptr);
                tracing::debug!("installed macOS Dock reopen hook via method swizzle");
            } else {
                HOOK_INSTALLED.store(false, Ordering::Release);
                tracing::warn!(
                    "class_addMethod failed for applicationShouldHandleReopen:hasVisibleWindows:"
                );
                return;
            }

            let sel_open_urls = sel_registerName(c"application:openURLs:".as_ptr());
            let open_urls_imp = handle_open_urls_trampoline as *const () as *mut c_void;
            let existing_open_urls = class_getInstanceMethod(cls, sel_open_urls);
            if !existing_open_urls.is_null() {
                let orig = method_getImplementation(existing_open_urls);
                ORIG_OPEN_URLS_IMP.store(orig, Ordering::Release);
            }
            let added_open_urls = class_addMethod(
                cls,
                sel_open_urls,
                open_urls_imp,
                OPEN_URLS_METHOD_TYPES.as_ptr(),
            );
            if !objc_bool_is_false(added_open_urls) {
                tracing::debug!("installed macOS application:openURLs: hook via class_addMethod");
            } else if !existing_open_urls.is_null() {
                let _ = method_setImplementation(existing_open_urls, open_urls_imp);
                tracing::debug!("installed macOS application:openURLs: hook via method swizzle");
            } else {
                tracing::warn!("class_addMethod failed for application:openURLs:");
            }

            // Defer AppKit delegate conformance refresh to the next main-queue turn (with explicit
            // retain/release) so `applicationDidFinishLaunching:` finishes cleanly for `winit`.
            dispatch_async_f(
                ptr::addr_of!(_dispatch_main_q).cast_mut().cast::<c_void>(),
                ptr::null_mut(),
                refresh_delegate_conformance_trampoline,
            );
        }
    }

    unsafe fn activate_on_main_thread() {
        let ns_window_raw = MAIN_NS_WINDOW.load(Ordering::Acquire);
        let ns_app_cls = objc_getClass(c"NSApplication".as_ptr());
        if ns_app_cls.is_null() {
            return;
        }
        let msg_send_0 = std::mem::transmute::<*const (), MsgSend0>(objc_msgSend as *const ());
        let msg_send_1_ptr =
            std::mem::transmute::<*const (), MsgSend1Ptr>(objc_msgSend as *const ());
        let msg_send_1_isize =
            std::mem::transmute::<*const (), MsgSend1Isize>(objc_msgSend as *const ());
        let msg_send_1_bool =
            std::mem::transmute::<*const (), MsgSend1Bool>(objc_msgSend as *const ());
        let msg_send_void =
            std::mem::transmute::<*const (), MsgSendVoid>(objc_msgSend as *const ());

        let sel_shared = sel_registerName(c"sharedApplication".as_ptr());
        let ns_app = msg_send_0(ns_app_cls, sel_shared);
        if !ns_app.is_null() {
            // `NSApplicationActivationPolicyRegular = 0` keeps Dock icon active and allows foreground activation.
            let sel_set_policy = sel_registerName(c"setActivationPolicy:".as_ptr());
            let _ = msg_send_1_isize(ns_app, sel_set_policy, 0);

            let sel_unhide = sel_registerName(c"unhide:".as_ptr());
            msg_send_1_ptr(ns_app, sel_unhide, ptr::null_mut());

            let sel_activate = sel_registerName(c"activateIgnoringOtherApps:".as_ptr());
            msg_send_1_bool(ns_app, sel_activate, OBJC_YES);
        }

        if ns_window_raw != 0 {
            let win = ns_window_raw as *mut c_void;
            // If the window ended up off-screen (disconnected external monitor / stale coordinates),
            // pull it cleanly back onto the primary display before ordering it front.
            let screen = msg_send_0(win, sel_registerName(c"screen".as_ptr()));
            if screen.is_null() {
                msg_send_void(win, sel_registerName(c"center".as_ptr()));
            }

            let sel_deminiaturize = sel_registerName(c"deminiaturize:".as_ptr());
            msg_send_1_ptr(win, sel_deminiaturize, ptr::null_mut());

            let sel_make_key = sel_registerName(c"makeKeyAndOrderFront:".as_ptr());
            msg_send_1_ptr(win, sel_make_key, ptr::null_mut());

            let sel_order_front = sel_registerName(c"orderFrontRegardless".as_ptr());
            msg_send_void(win, sel_order_front);
        }
    }

    extern "C" fn activate_dispatch_trampoline(_ctx: *mut c_void) {
        // SAFETY: Invoked on `_dispatch_main_q` (macOS main thread) by `dispatch_async_f`.
        // Re-reads `MAIN_NS_WINDOW` on the main thread so shutdown clearing prevents any UAF.
        unsafe {
            activate_on_main_thread();
        }
    }

    /// Activates the macOS app and orders the main `NSWindow` to the foreground, marshaling onto
    /// the main dispatch queue automatically when invoked from a background thread.
    pub(super) fn activate_and_raise_window() {
        // SAFETY: `pthread_main_np()` is thread-safe on Darwin. When called off the main thread
        // (e.g. from tray click or single-instance IPC listener threads), `dispatch_async_f`
        // safely hops to `_dispatch_main_q`, which re-checks `MAIN_NS_WINDOW` on the main thread.
        unsafe {
            if pthread_main_np() != 0 {
                activate_on_main_thread();
            } else {
                dispatch_async_f(
                    ptr::addr_of!(_dispatch_main_q).cast_mut().cast::<c_void>(),
                    ptr::null_mut(),
                    activate_dispatch_trampoline,
                );
            }
        }
    }

    unsafe fn sync_main_window_chrome_on_main_thread(use_window_frame: bool) {
        let ns_window_raw = MAIN_NS_WINDOW.load(Ordering::Acquire);
        if ns_window_raw == 0 {
            return;
        }
        let win = ns_window_raw as *mut c_void;
        let msg_send_0_usize =
            std::mem::transmute::<*const (), MsgSend0Usize>(objc_msgSend as *const ());
        let msg_send_1_usize_void =
            std::mem::transmute::<*const (), MsgSend1UsizeVoid>(objc_msgSend as *const ());
        let msg_send_1_isize_void =
            std::mem::transmute::<*const (), MsgSend1IsizeVoid>(objc_msgSend as *const ());
        let msg_send_1_usize_ret_ptr =
            std::mem::transmute::<*const (), MsgSend1UsizeRetPtr>(objc_msgSend as *const ());
        let msg_send_1_bool =
            std::mem::transmute::<*const (), MsgSend1Bool>(objc_msgSend as *const ());

        let current_mask = msg_send_0_usize(win, sel_registerName(c"styleMask".as_ptr()));
        let mut next_mask = current_mask | NS_WINDOW_BASE_CHROME_MASK;
        if !use_window_frame {
            next_mask |= NS_WINDOW_STYLE_MASK_FULL_SIZE_CONTENT_VIEW;
        } else {
            next_mask &= !NS_WINDOW_STYLE_MASK_FULL_SIZE_CONTENT_VIEW;
        }
        if next_mask != current_mask {
            msg_send_1_usize_void(win, sel_registerName(c"setStyleMask:".as_ptr()), next_mask);
        }

        let hide_chrome = !use_window_frame;
        let hide_bool = if hide_chrome { OBJC_YES } else { OBJC_NO };
        msg_send_1_bool(
            win,
            sel_registerName(c"setTitlebarAppearsTransparent:".as_ptr()),
            hide_bool,
        );
        msg_send_1_isize_void(
            win,
            sel_registerName(c"setTitleVisibility:".as_ptr()),
            if hide_chrome {
                NS_WINDOW_TITLE_HIDDEN
            } else {
                NS_WINDOW_TITLE_VISIBLE
            },
        );

        let sel_standard_button = sel_registerName(c"standardWindowButton:".as_ptr());
        let sel_set_hidden = sel_registerName(c"setHidden:".as_ptr());
        for button_kind in 0usize..3usize {
            let btn = msg_send_1_usize_ret_ptr(win, sel_standard_button, button_kind);
            if !btn.is_null() {
                msg_send_1_bool(btn, sel_set_hidden, hide_bool);
            }
        }
    }

    extern "C" fn sync_main_window_chrome_dispatch_trampoline(_ctx: *mut c_void) {
        let use_frame = DESIRED_USE_WINDOW_FRAME.load(Ordering::Acquire);
        // SAFETY: Invoked on `_dispatch_main_q` (macOS main thread) by `dispatch_async_f`.
        unsafe {
            sync_main_window_chrome_on_main_thread(use_frame);
        }
    }

    /// Toggles the main `NSWindow`'s native titlebar chrome while always preserving
    /// `NSWindowStyleMaskTitled` so native macOS outer rounded corners and resize handles never disappear.
    pub(super) fn sync_main_window_chrome(use_window_frame: bool) {
        DESIRED_USE_WINDOW_FRAME.store(use_window_frame, Ordering::Release);
        // SAFETY: Marshals AppKit window style mutation onto `_dispatch_main_q` when off main thread.
        unsafe {
            if pthread_main_np() != 0 {
                sync_main_window_chrome_on_main_thread(use_window_frame);
            } else {
                dispatch_async_f(
                    ptr::addr_of!(_dispatch_main_q).cast_mut().cast::<c_void>(),
                    ptr::null_mut(),
                    sync_main_window_chrome_dispatch_trampoline,
                );
            }
        }
    }

    unsafe fn configure_rounded_transparent_ns_window(win: *mut c_void, corner_radius: f64) {
        if win.is_null() {
            return;
        }
        let msg_send_0 = std::mem::transmute::<*const (), MsgSend0>(objc_msgSend as *const ());
        let msg_send_1_bool =
            std::mem::transmute::<*const (), MsgSend1Bool>(objc_msgSend as *const ());
        let msg_send_1_ptr =
            std::mem::transmute::<*const (), MsgSend1Ptr>(objc_msgSend as *const ());
        let msg_send_1_f64_void =
            std::mem::transmute::<*const (), MsgSend1F64Void>(objc_msgSend as *const ());

        let sel_set_opaque = sel_registerName(c"setOpaque:".as_ptr());
        let sel_set_background_color = sel_registerName(c"setBackgroundColor:".as_ptr());
        let sel_set_has_shadow = sel_registerName(c"setHasShadow:".as_ptr());

        msg_send_1_bool(win, sel_set_opaque, OBJC_NO);
        let ns_color_cls = objc_getClass(c"NSColor".as_ptr());
        if !ns_color_cls.is_null() {
            let clear_color = msg_send_0(ns_color_cls, sel_registerName(c"clearColor".as_ptr()));
            if !clear_color.is_null() {
                msg_send_1_ptr(win, sel_set_background_color, clear_color);
            }
        }
        msg_send_1_bool(win, sel_set_has_shadow, OBJC_NO);

        let content_view = msg_send_0(win, sel_registerName(c"contentView".as_ptr()));
        if !content_view.is_null() {
            msg_send_1_bool(
                content_view,
                sel_registerName(c"setWantsLayer:".as_ptr()),
                OBJC_YES,
            );
            let layer = msg_send_0(content_view, sel_registerName(c"layer".as_ptr()));
            if !layer.is_null() {
                msg_send_1_bool(layer, sel_set_opaque, OBJC_NO);
                msg_send_1_ptr(layer, sel_set_background_color, ptr::null_mut());
                msg_send_1_f64_void(
                    layer,
                    sel_registerName(c"setCornerRadius:".as_ptr()),
                    corner_radius,
                );
                msg_send_1_bool(
                    layer,
                    sel_registerName(c"setMasksToBounds:".as_ptr()),
                    OBJC_YES,
                );
            }
        }
    }

    unsafe fn find_secondary_ns_window_by_title(target_title: &str) -> *mut c_void {
        let ns_app_cls = objc_getClass(c"NSApplication".as_ptr());
        if ns_app_cls.is_null() {
            return ptr::null_mut();
        }
        let msg_send_0 = std::mem::transmute::<*const (), MsgSend0>(objc_msgSend as *const ());
        let msg_send_0_usize =
            std::mem::transmute::<*const (), MsgSend0Usize>(objc_msgSend as *const ());
        let msg_send_0_cstr =
            std::mem::transmute::<*const (), MsgSend0CStr>(objc_msgSend as *const ());
        let msg_send_1_usize_ret_ptr =
            std::mem::transmute::<*const (), MsgSend1UsizeRetPtr>(objc_msgSend as *const ());

        let ns_app = msg_send_0(ns_app_cls, sel_registerName(c"sharedApplication".as_ptr()));
        if ns_app.is_null() {
            return ptr::null_mut();
        }
        let windows = msg_send_0(ns_app, sel_registerName(c"windows".as_ptr()));
        if windows.is_null() {
            return ptr::null_mut();
        }

        let sel_count = sel_registerName(c"count".as_ptr());
        let sel_object_at_index = sel_registerName(c"objectAtIndex:".as_ptr());
        let sel_title = sel_registerName(c"title".as_ptr());
        let sel_utf8_string = sel_registerName(c"UTF8String".as_ptr());

        let target_bytes = target_title.as_bytes();
        let main_win = MAIN_NS_WINDOW.load(Ordering::Acquire) as *mut c_void;
        let count = msg_send_0_usize(windows, sel_count);
        for idx in 0..count {
            let win = msg_send_1_usize_ret_ptr(windows, sel_object_at_index, idx);
            if win.is_null() || win == main_win {
                continue;
            }
            let title_ns = msg_send_0(win, sel_title);
            if title_ns.is_null() {
                continue;
            }
            let utf8_ptr = msg_send_0_cstr(title_ns, sel_utf8_string);
            if utf8_ptr.is_null() {
                continue;
            }
            if CStr::from_ptr(utf8_ptr).to_bytes() == target_bytes {
                return win;
            }
        }
        ptr::null_mut()
    }

    unsafe fn sync_desktop_widget_on_main_thread(pin_to_desktop: bool) {
        let win = find_secondary_ns_window_by_title(DESKTOP_WIDGET_WINDOW_TITLE);
        if win.is_null() {
            return;
        }
        let msg_send_1_isize_void =
            std::mem::transmute::<*const (), MsgSend1IsizeVoid>(objc_msgSend as *const ());
        let msg_send_1_usize_void =
            std::mem::transmute::<*const (), MsgSend1UsizeVoid>(objc_msgSend as *const ());

        let level: isize = if pin_to_desktop {
            (CGWindowLevelForKey(K_CG_DESKTOP_ICON_WINDOW_LEVEL_KEY) + 1) as isize
        } else {
            CGWindowLevelForKey(K_CG_FLOATING_WINDOW_LEVEL_KEY) as isize
        };
        let behavior: usize = if pin_to_desktop {
            NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES
                | NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY
                | NS_WINDOW_COLLECTION_BEHAVIOR_IGNORES_CYCLE
        } else {
            NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES
                | NS_WINDOW_COLLECTION_BEHAVIOR_IGNORES_CYCLE
        };

        msg_send_1_isize_void(win, sel_registerName(c"setLevel:".as_ptr()), level);
        msg_send_1_usize_void(
            win,
            sel_registerName(c"setCollectionBehavior:".as_ptr()),
            behavior,
        );
        configure_rounded_transparent_ns_window(win, 22.0);
    }

    extern "C" fn sync_desktop_widget_dispatch_trampoline(_ctx: *mut c_void) {
        let pin = DESIRED_WIDGET_PIN_DESKTOP.load(Ordering::Acquire);
        // SAFETY: Invoked on `_dispatch_main_q` (macOS main thread) by `dispatch_async_f`.
        unsafe {
            sync_desktop_widget_on_main_thread(pin);
        }
    }

    /// Configures the macOS Desktop Widget `NSWindow` (strictly matched by
    /// [`DESKTOP_WIDGET_WINDOW_TITLE`]) to anchor at the desktop wallpaper layer (`pin_to_desktop`)
    /// or float cleanly above windows with CoreAnimation rounded transparent clipping.
    pub(super) fn sync_desktop_widget_window(pin_to_desktop: bool) {
        DESIRED_WIDGET_PIN_DESKTOP.store(pin_to_desktop, Ordering::Release);
        // SAFETY: `pthread_main_np()` is thread-safe on Darwin. Off-main-thread calls hop onto
        // `_dispatch_main_q` and apply the latest `DESIRED_WIDGET_PIN_DESKTOP` value.
        unsafe {
            if pthread_main_np() != 0 {
                sync_desktop_widget_on_main_thread(pin_to_desktop);
            } else {
                dispatch_async_f(
                    ptr::addr_of!(_dispatch_main_q).cast_mut().cast::<c_void>(),
                    ptr::null_mut(),
                    sync_desktop_widget_dispatch_trampoline,
                );
            }
        }
    }

    unsafe fn sync_floating_pill_on_main_thread() {
        let win = find_secondary_ns_window_by_title(FLOATING_PILL_WINDOW_TITLE);
        if !win.is_null() {
            configure_rounded_transparent_ns_window(win, 24.0);
        }
    }

    extern "C" fn sync_floating_pill_dispatch_trampoline(_ctx: *mut c_void) {
        // SAFETY: Invoked on `_dispatch_main_q` (macOS main thread) by `dispatch_async_f`.
        unsafe {
            sync_floating_pill_on_main_thread();
        }
    }

    /// Configures the macOS Floating Traffic Pill `NSWindow` (strictly matched by
    /// [`FLOATING_PILL_WINDOW_TITLE`]) with transparent background and CoreAnimation rounded
    /// layer clipping (`cornerRadius = 24.0`) to eliminate outer black corners.
    pub(super) fn sync_floating_pill_window() {
        // SAFETY: Marshals AppKit floating-pill configuration onto `_dispatch_main_q` when off main thread.
        unsafe {
            if pthread_main_np() != 0 {
                sync_floating_pill_on_main_thread();
            } else {
                dispatch_async_f(
                    ptr::addr_of!(_dispatch_main_q).cast_mut().cast::<c_void>(),
                    ptr::null_mut(),
                    sync_floating_pill_dispatch_trampoline,
                );
            }
        }
    }
}

/// Maps the Windows `AppsUseLightTheme` DWORD (0 = dark, 1 = light) to egui's theme.
#[cfg(any(windows, test))]
fn theme_from_apps_use_light(value: u32) -> egui::Theme {
    if value == 0 {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    }
}

#[cfg(windows)]
fn query_os_system_theme() -> Option<egui::Theme> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

    const KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
    let subkey: Vec<u16> = KEY.encode_utf16().chain(std::iter::once(0)).collect();
    let value: Vec<u16> = "AppsUseLightTheme"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut data: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        )
    };
    (status == 0).then(|| theme_from_apps_use_light(data))
}

#[cfg(not(windows))]
fn query_os_system_theme() -> Option<egui::Theme> {
    None
}

/// `CreationContext::egui_ctx` has no system theme until the first frame; on
/// Windows fall back to the registry so hidden startup paints the right theme.
fn startup_system_theme(ctx: &egui::Context) -> Option<egui::Theme> {
    ctx.system_theme().or_else(query_os_system_theme)
}

/// Thread-safe native OS window & clipboard bridge solving Win32 hidden-window `WM_PAINT`
/// wake deadlocks, close-from-tray hangs, working-set hibernation, and cross-thread clipboard copy.
struct NativeWindowWaker {
    hwnd_raw: Arc<AtomicIsize>,
    egui_ctx: Mutex<Option<egui::Context>>,
    visible_flag: AtomicBool,
    main_window_hidden: Arc<AtomicBool>,
    last_show_ms: AtomicU64,
    ui_hibernating: Arc<AtomicBool>,
    trim_generation: Arc<AtomicU64>,
    cached_system_theme: AtomicU8,
    #[cfg(target_os = "macos")]
    macos_hibernated_shrunk: AtomicBool,
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    tray_sync_pending: AtomicBool,
    last_widget_visible: AtomicBool,
    update_window_open: AtomicBool,
    #[cfg(windows)]
    hidden_paint_queued: AtomicBool,
    widget_ui_scale_bits: AtomicU32,
    rt_handle: Option<tokio::runtime::Handle>,
    snapshot: cp_ui::tray::SharedUiSnapshot,
}

impl NativeWindowWaker {
    fn new(
        initial_visible: bool,
        ui_hibernating: Arc<AtomicBool>,
        snapshot: cp_ui::tray::SharedUiSnapshot,
        rt_handle: Option<tokio::runtime::Handle>,
    ) -> Self {
        Self {
            hwnd_raw: Arc::new(AtomicIsize::new(0)),
            egui_ctx: Mutex::new(None),
            visible_flag: AtomicBool::new(initial_visible),
            main_window_hidden: Arc::new(AtomicBool::new(!initial_visible)),
            last_show_ms: AtomicU64::new(if initial_visible { now_unix_ms() } else { 0 }),
            ui_hibernating,
            trim_generation: Arc::new(AtomicU64::new(0)),
            cached_system_theme: AtomicU8::new(0),
            #[cfg(target_os = "macos")]
            macos_hibernated_shrunk: AtomicBool::new(false),
            #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
            tray_sync_pending: AtomicBool::new(false),
            last_widget_visible: AtomicBool::new(false),
            update_window_open: AtomicBool::new(false),
            #[cfg(windows)]
            hidden_paint_queued: AtomicBool::new(false),
            widget_ui_scale_bits: AtomicU32::new(1.0_f32.to_bits()),
            rt_handle,
            snapshot,
        }
    }

    #[cfg(windows)]
    fn clear_hidden_paint_queued(&self) {
        self.hidden_paint_queued.store(false, Ordering::Release);
    }

    /// On Windows, collapses any future `WaitUntil` repaint deadline stored in `eframe`'s
    /// `windows_next_repaint_times[ROOT]` (e.g. a 1000ms telemetry/toast tick scheduled on the last
    /// visible frame) down to `Instant::now()` via `ctx.request_repaint()` and immediately posts a
    /// coalesced `WM_PAINT` so `eframe` pops the entry and returns cleanly to `ControlFlow::Wait`.
    #[cfg(windows)]
    fn collapse_pending_root_repaint_on_suppress(&self) {
        let raw = self.hwnd_raw.load(Ordering::Acquire);
        if raw == 0 {
            return;
        }
        if let Ok(guard) = self.egui_ctx.lock() {
            if let Some(ctx) = guard.as_ref() {
                ctx.request_repaint();
            }
        }
        if !self.hidden_paint_queued.swap(true, Ordering::AcqRel) && !post_hidden_root_paint(raw) {
            self.hidden_paint_queued.store(false, Ordering::Release);
        }
    }

    /// Called by the Win32 `WndProc` subclass right after `winit` handles a non-queued
    /// `WM_SIZE(SIZE_MINIMIZED)` so any pre-minimize `WaitUntil` deadline or `RepaintNext` from
    /// `Resized(0, 0)` is collapsed and drained back into `ControlFlow::Wait`.
    #[cfg(windows)]
    fn on_win32_minimized(&self) {
        self.collapse_pending_root_repaint_on_suppress();
        let trim_gen = self.trim_generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.schedule_hidden_settle_and_trim(trim_gen, false, false);
    }

    fn is_main_window_hidden(&self) -> bool {
        self.main_window_hidden.load(Ordering::Acquire)
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    fn clear_tray_sync_pending(&self) {
        self.tray_sync_pending.store(false, Ordering::Release);
    }

    fn set_hwnd(&self, hwnd: isize) {
        self.hwnd_raw.store(hwnd, Ordering::Release);
        #[cfg(windows)]
        apply_win11_rounded_corners(hwnd);
    }

    #[cfg(target_os = "macos")]
    fn set_macos_ns_window(&self, ns_window: isize) {
        macos_native::set_main_ns_window(ns_window);
    }

    #[cfg(target_os = "macos")]
    fn clear_macos_ns_window(&self) {
        macos_native::clear_main_ns_window();
    }

    fn set_egui_ctx(&self, ctx: egui::Context) {
        self.cache_system_theme(startup_system_theme(&ctx));
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        self.tray_sync_pending.store(false, Ordering::Release);
        #[cfg(target_os = "macos")]
        macos_native::set_edit_egui_ctx(ctx.clone());
        if let Ok(mut guard) = self.egui_ctx.lock() {
            *guard = Some(ctx);
        }
    }

    fn clear_egui_ctx(&self) {
        #[cfg(target_os = "macos")]
        macos_native::clear_edit_egui_ctx();
        if let Ok(mut guard) = self.egui_ctx.lock() {
            *guard = None;
        }
    }

    fn cache_system_theme(&self, theme: Option<egui::Theme>) {
        let Some(theme) = theme else {
            return;
        };
        let encoded = match theme {
            egui::Theme::Light => 1,
            egui::Theme::Dark => 2,
        };
        self.cached_system_theme.store(encoded, Ordering::Release);
    }

    fn current_system_theme(&self) -> Option<egui::Theme> {
        if !self.ui_hibernating.load(Ordering::Acquire) {
            let live = self
                .egui_ctx
                .lock()
                .ok()
                .and_then(|g| g.as_ref().and_then(egui::Context::system_theme));
            if live.is_some() {
                self.cache_system_theme(live);
                return live;
            }
        }
        match self.cached_system_theme.load(Ordering::Acquire) {
            1 => Some(egui::Theme::Light),
            2 => Some(egui::Theme::Dark),
            _ => {
                let fallback = query_os_system_theme();
                self.cache_system_theme(fallback);
                fallback
            }
        }
    }

    fn schedule_hidden_settle_and_trim(
        &self,
        expected_gen: u64,
        schedule_working_set_trim: bool,
        require_hibernating_for_flush: bool,
    ) {
        let rt = self
            .rt_handle
            .clone()
            .or_else(|| tokio::runtime::Handle::try_current().ok());

        // On Windows, always schedule 2 short hidden `WM_PAINT` settle/flush pulses when a live
        // main HWND is hidden so any pending `egui` `outstanding` repaint (e.g. from `CancelClose`,
        // `Visible(false)`, `Close`, or `FontDefinitions::default()`) drains to `0` and restores
        // `ControlFlow::Wait` (0% CPU) while flushing freed GPU textures before working-set trim.
        #[cfg(windows)]
        if self.hwnd_raw.load(Ordering::Acquire) != 0 {
            let flush_gen = Arc::clone(&self.trim_generation);
            let flush_hidden = Arc::clone(&self.main_window_hidden);
            let flush_hib = Arc::clone(&self.ui_hibernating);
            let hwnd_ref = Arc::clone(&self.hwnd_raw);
            if let Some(handle) = rt.as_ref() {
                let hwnd_for_fn = Arc::clone(&hwnd_ref);
                handle.spawn(run_hidden_flush_sequence(
                    flush_gen,
                    flush_hidden,
                    hwnd_ref,
                    flush_hib,
                    expected_gen,
                    require_hibernating_for_flush,
                    Duration::from_millis(HIDDEN_FLUSH_FIRST_MS),
                    Duration::from_millis(HIDDEN_FLUSH_SECOND_DELTA_MS),
                    move || {
                        let _ = post_hidden_root_paint(hwnd_for_fn.load(Ordering::Acquire));
                    },
                ));
            } else {
                let _ = std::thread::Builder::new()
                    .name("cp-win-flush".to_string())
                    .spawn(move || {
                        std::thread::sleep(Duration::from_millis(HIDDEN_FLUSH_FIRST_MS));
                        if !should_execute_hidden_flush(
                            &flush_gen,
                            &flush_hidden,
                            &hwnd_ref,
                            &flush_hib,
                            expected_gen,
                            require_hibernating_for_flush,
                        ) {
                            return;
                        }
                        let _ = post_hidden_root_paint(hwnd_ref.load(Ordering::Acquire));

                        std::thread::sleep(Duration::from_millis(HIDDEN_FLUSH_SECOND_DELTA_MS));
                        if !should_execute_hidden_flush(
                            &flush_gen,
                            &flush_hidden,
                            &hwnd_ref,
                            &flush_hib,
                            expected_gen,
                            require_hibernating_for_flush,
                        ) {
                            return;
                        }
                        let _ = post_hidden_root_paint(hwnd_ref.load(Ordering::Acquire));
                    });
            }
        }
        #[cfg(not(windows))]
        let _ = require_hibernating_for_flush;

        if !schedule_working_set_trim {
            return;
        }

        let trim_gen = Arc::clone(&self.trim_generation);
        let main_hidden = Arc::clone(&self.main_window_hidden);
        let trim_hwnd = Arc::clone(&self.hwnd_raw);
        if let Some(handle) = rt {
            handle.spawn(run_delayed_trim_sequence(
                trim_gen,
                main_hidden,
                trim_hwnd,
                expected_gen,
                Duration::from_millis(DELAYED_TRIM_FIRST_MS),
                Duration::from_millis(DELAYED_TRIM_SECOND_DELTA_MS),
                cp_core::platform::trim_current_process_working_set,
            ));
        } else {
            let _ = std::thread::Builder::new()
                .name("cp-ws-trim".to_string())
                .spawn(move || {
                    std::thread::sleep(Duration::from_millis(DELAYED_TRIM_FIRST_MS));
                    if !should_execute_delayed_trim(
                        &trim_gen,
                        &main_hidden,
                        &trim_hwnd,
                        expected_gen,
                    ) {
                        return;
                    }
                    cp_core::platform::trim_current_process_working_set();

                    std::thread::sleep(Duration::from_millis(DELAYED_TRIM_SECOND_DELTA_MS));
                    if !should_execute_delayed_trim(
                        &trim_gen,
                        &main_hidden,
                        &trim_hwnd,
                        expected_gen,
                    ) {
                        return;
                    }
                    cp_core::platform::trim_current_process_working_set();
                });
        }
    }
}

impl WindowController for NativeWindowWaker {
    fn show_and_focus(&self) {
        self.ui_hibernating.store(false, Ordering::Release);
        self.trim_generation.fetch_add(1, Ordering::AcqRel);
        self.visible_flag.store(true, Ordering::Release);
        self.main_window_hidden.store(false, Ordering::Release);
        #[cfg(windows)]
        self.clear_hidden_paint_queued();
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        self.tray_sync_pending.store(false, Ordering::Release);
        self.last_show_ms.store(now_unix_ms(), Ordering::Release);
        {
            let mut w = self.snapshot.write();
            w.hide_window_requested = false;
            w.show_window_requested = true;
        }

        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                let hwnd = raw as windows_sys::Win32::Foundation::HWND;
                // SAFETY: On the owning UI thread, restores `WS_VISIBLE` synchronously via
                // `ShowWindow` and brings `hwnd` to the foreground. Across threads (e.g. from
                // `cp-win32-tray` or `cp-floating-capsule`), grants foreground activation rights
                // via `AllowSetForegroundWindow` and posts `ShowWindowAsync` without any blocking
                // cross-thread `SendMessage`.
                unsafe {
                    use windows_sys::Win32::System::Threading::{
                        GetCurrentProcessId, GetCurrentThreadId,
                    };
                    use windows_sys::Win32::UI::WindowsAndMessaging::{
                        AllowSetForegroundWindow, BringWindowToTop, GetWindowThreadProcessId,
                        IsIconic, SetForegroundWindow, ShowWindow, ShowWindowAsync, SW_RESTORE,
                        SW_SHOW,
                    };
                    let cmd = if IsIconic(hwnd) != 0 {
                        SW_RESTORE
                    } else {
                        SW_SHOW
                    };
                    let owner_tid = GetWindowThreadProcessId(hwnd, std::ptr::null_mut());
                    if owner_tid != 0 && owner_tid == GetCurrentThreadId() {
                        let _ = ShowWindow(hwnd, cmd);
                        let _ = BringWindowToTop(hwnd);
                        let _ = SetForegroundWindow(hwnd);
                    } else {
                        let _ = AllowSetForegroundWindow(GetCurrentProcessId());
                        let _ = ShowWindowAsync(hwnd, cmd);
                    }
                }
            }
        }

        #[cfg(target_os = "macos")]
        let deferred_for_unshrink = self.macos_hibernated_shrunk.load(Ordering::Acquire);
        #[cfg(not(target_os = "macos"))]
        let deferred_for_unshrink = false;

        #[cfg(target_os = "macos")]
        if !deferred_for_unshrink
            && (macos_native::has_main_ns_window() || macos_native::is_hook_installed())
        {
            macos_native::activate_and_raise_window();
        }

        if let Ok(guard) = self.egui_ctx.lock() {
            if let Some(ctx) = guard.as_ref() {
                if !deferred_for_unshrink {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                ctx.request_repaint();
            }
        }
    }

    fn hide_to_tray(&self, trim_working_set: bool) {
        self.visible_flag.store(false, Ordering::Release);
        self.main_window_hidden.store(true, Ordering::Release);
        self.last_show_ms.store(0, Ordering::Release);
        // Perform atomic visibility/hibernation updates while holding the snapshot write lock so
        // concurrent `request_repaint()` readers can never clobber `last_widget_visible` or
        // `ui_hibernating` with stale pre-hide values (zero TOCTOU).
        let (should_hibernate, trim_gen) = {
            let mut w = self.snapshot.write();
            w.show_window_requested = false;
            w.open_command_palette_requested = false;
            w.hide_window_requested = true;
            let show_widget = w.app_config.show_desktop_widget;
            let update_win_open = self.update_window_open.load(Ordering::Acquire);
            // On Windows and macOS, both Floating Capsule and Desktop Widget run as pure-native
            // OS windows decoupled from egui/OpenGL, so hiding main always hibernates unless the
            // detached update window deferred viewport is currently open.
            let hibernate = !update_win_open
                && (cfg!(any(windows, target_os = "macos"))
                    || (!show_widget && !w.app_config.show_floating_window));
            self.last_widget_visible
                .store(show_widget, Ordering::Release);
            self.ui_hibernating.store(hibernate, Ordering::Release);
            let gen = self.trim_generation.fetch_add(1, Ordering::AcqRel) + 1;
            (hibernate, gen)
        };

        #[cfg(windows)]
        let handled_native_hide = {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                let hwnd = raw as windows_sys::Win32::Foundation::HWND;
                // SAFETY: Asynchronously clears `WS_VISIBLE` (`SW_HIDE`) without re-entrant WndProc recursion.
                unsafe {
                    use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindowAsync, SW_HIDE};
                    let _ = ShowWindowAsync(hwnd, SW_HIDE);
                }
                // Collapse any future `WaitUntil` repaint deadline queued on the last visible frame
                // (e.g. 1000ms toast/telemetry tick) to `Instant::now()` and immediately drain it
                // via `WM_PAINT` so `eframe` leaves `windows_next_repaint_times` empty and rests in
                // `ControlFlow::Wait` (0% CPU).
                self.collapse_pending_root_repaint_on_suppress();
                true
            } else {
                false
            }
        };

        #[cfg(not(windows))]
        let handled_native_hide = {
            let _ = &self.hwnd_raw;
            false
        };

        if !handled_native_hide {
            if let Ok(guard) = self.egui_ctx.lock() {
                if let Some(ctx) = guard.as_ref() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                    ctx.request_repaint();
                }
            }
        }

        self.schedule_hidden_settle_and_trim(trim_gen, trim_working_set, should_hibernate);
    }

    fn toggle_visibility(&self, trim_working_set: bool) {
        if self.is_visible() {
            self.hide_to_tray(trim_working_set);
        } else {
            self.show_and_focus();
        }
    }

    fn is_visible(&self) -> bool {
        if !self.visible_flag.load(Ordering::Acquire) {
            return false;
        }
        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                let since_show =
                    now_unix_ms().saturating_sub(self.last_show_ms.load(Ordering::Acquire));
                if since_show < 500 {
                    return true;
                }
                let hwnd = raw as windows_sys::Win32::Foundation::HWND;
                // SAFETY: Thread-safe read-only query of Win32 visibility and iconic flags.
                return unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd) != 0
                        && windows_sys::Win32::UI::WindowsAndMessaging::IsIconic(hwnd) == 0
                };
            }
        }
        #[cfg(target_os = "macos")]
        {
            let since_show =
                now_unix_ms().saturating_sub(self.last_show_ms.load(Ordering::Acquire));
            if since_show < 500 {
                return true;
            }
            if let Some(native_visible) = macos_native::query_main_window_visible_on_main_thread() {
                return native_visible;
            }
        }
        true
    }

    fn request_repaint(&self) {
        // Perform snapshot inspection and atomic visibility/hibernation updates inside the
        // `snapshot.read()` guard so a concurrent writer (such as `hide_to_tray` or widget close)
        // can never be clobbered by a stale reader thread (zero TOCTOU).
        let dispatch = {
            let s = self.snapshot.read();
            let should_force_wake =
                s.show_window_requested || s.open_command_palette_requested || s.quit_requested;
            let show_desktop_widget = s.app_config.show_desktop_widget;
            let show_floating_window = s.app_config.show_floating_window;
            let needs_secondary_viewport = !cfg!(any(windows, target_os = "macos"))
                && (show_desktop_widget || show_floating_window);

            let widget_vis_changed = !cfg!(any(windows, target_os = "macos"))
                && self.last_widget_visible.load(Ordering::Acquire) != show_desktop_widget;
            if should_force_wake || widget_vis_changed {
                self.ui_hibernating.store(false, Ordering::Release);
                self.trim_generation.fetch_add(1, Ordering::AcqRel);
            } else if needs_secondary_viewport {
                self.ui_hibernating.store(false, Ordering::Release);
            }

            #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
            let tray_sync_wake = self.ui_hibernating.load(Ordering::Acquire)
                && !self.tray_sync_pending.swap(true, Ordering::AcqRel);
            #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
            let tray_sync_wake = false;

            if should_force_wake
                || widget_vis_changed
                || needs_secondary_viewport
                || tray_sync_wake
                || !self.ui_hibernating.load(Ordering::Acquire)
            {
                let prev_vis = self
                    .last_widget_visible
                    .swap(show_desktop_widget, Ordering::AcqRel);
                let edge_changed =
                    !cfg!(any(windows, target_os = "macos")) && prev_vis != show_desktop_widget;
                Some((
                    should_force_wake,
                    show_desktop_widget,
                    show_floating_window,
                    tray_sync_wake,
                    edge_changed,
                ))
            } else {
                None
            }
        };

        let Some((
            should_force_wake,
            show_desktop_widget,
            show_floating_window,
            tray_sync_wake,
            edge_changed,
        )) = dispatch
        else {
            return;
        };

        let hidden = self.main_window_hidden.load(Ordering::Acquire);
        #[cfg(windows)]
        let (raw, root_suppressed) = {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw == 0 {
                (0, hidden)
            } else {
                (raw, hidden || is_hwnd_iconic(raw))
            }
        };
        #[cfg(not(windows))]
        let root_suppressed = hidden;

        if let Ok(guard) = self.egui_ctx.lock() {
            if let Some(ctx) = guard.as_ref() {
                if !cfg!(any(windows, target_os = "macos")) && (show_desktop_widget || edge_changed)
                {
                    ctx.request_repaint_of(cp_ui::desktop_widget::desktop_widget_viewport_id());
                }
                if self.update_window_open.load(Ordering::Acquire) {
                    ctx.request_repaint_of(cp_ui::update_window_viewport_id());
                }
                // On Windows (and Linux Wayland), NEVER call `ctx.request_repaint()` for a
                // suppressed (`SW_HIDE` / `IsIconic` / hidden Wayland surface) root window unless
                // explicitly waking it, because `eframe` enters `ControlFlow::Poll` when the OS
                // withholds `WM_PAINT` / `wl_surface.frame`.
                #[cfg(windows)]
                let allow_egui_root_repaint = !root_suppressed || raw == 0;
                #[cfg(target_os = "linux")]
                let allow_egui_root_repaint =
                    !root_suppressed || should_force_wake || !cp_ui::is_linux_wayland_session();
                #[cfg(not(any(windows, target_os = "linux")))]
                let allow_egui_root_repaint = true;

                if allow_egui_root_repaint
                    && (should_force_wake
                        || edge_changed
                        || tray_sync_wake
                        || !root_suppressed
                        || (!cfg!(any(windows, target_os = "macos")) && show_floating_window))
                {
                    ctx.request_repaint();
                }
            }
        }
    }

    fn request_close(&self) {
        self.ui_hibernating.store(false, Ordering::Release);
        self.trim_generation.fetch_add(1, Ordering::AcqRel);
        self.snapshot.write().quit_requested = true;

        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                let hwnd = raw as windows_sys::Win32::Foundation::HWND;
                // SAFETY: Posts `WM_CLOSE` asynchronously so `winit` terminates cleanly even when
                // the main window is hidden in the system tray (`SW_HIDE`).
                unsafe {
                    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
                    let _ = PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
            } else if let Ok(guard) = self.egui_ctx.lock() {
                if let Some(ctx) = guard.as_ref() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }

        if let Ok(guard) = self.egui_ctx.lock() {
            if let Some(ctx) = guard.as_ref() {
                #[cfg(not(windows))]
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                ctx.request_repaint();
            }
        }
    }

    fn copy_to_clipboard(&self, text: &str) -> bool {
        #[cfg(windows)]
        {
            use std::ptr::{copy_nonoverlapping, null_mut};
            use windows_sys::Win32::Foundation::GlobalFree;
            use windows_sys::Win32::System::DataExchange::{
                CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
            };
            use windows_sys::Win32::System::Memory::{
                GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
            };

            const CF_UNICODETEXT_FMT: u32 = 13;

            let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let byte_len = utf16.len() * std::mem::size_of::<u16>();

            // SAFETY: Allocates moveable global memory containing null-terminated UTF-16 text and
            // hands ownership to the OS clipboard on `SetClipboardData` success.
            unsafe {
                let mut opened = false;
                for _ in 0..5 {
                    if OpenClipboard(null_mut()) != 0 {
                        opened = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                if !opened {
                    return false;
                }

                if EmptyClipboard() == 0 {
                    let _ = CloseClipboard();
                    return false;
                }

                let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
                if hmem.is_null() {
                    let _ = CloseClipboard();
                    return false;
                }

                let dst = GlobalLock(hmem) as *mut u16;
                if dst.is_null() {
                    let _ = GlobalFree(hmem);
                    let _ = CloseClipboard();
                    return false;
                }

                copy_nonoverlapping(utf16.as_ptr(), dst, utf16.len());
                let _ = GlobalUnlock(hmem);

                let handle = SetClipboardData(CF_UNICODETEXT_FMT, hmem);
                let _ = CloseClipboard();
                if handle.is_null() {
                    let _ = GlobalFree(hmem);
                    return false;
                }
                true
            }
        }

        #[cfg(target_os = "macos")]
        {
            let mut copied = false;
            if let Ok(mut child) = std::process::Command::new("/usr/bin/pbcopy")
                .stdin(std::process::Stdio::piped())
                .spawn()
            {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(text.as_bytes());
                }
                copied = child.wait().is_ok_and(|s| s.success());
            }
            if let Ok(guard) = self.egui_ctx.lock() {
                if let Some(ctx) = guard.as_ref() {
                    ctx.copy_text(text.to_string());
                    copied = true;
                }
            }
            copied
        }

        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let candidates: &[(&str, &[&str])] = &[
                ("wl-copy", &[]),
                ("xclip", &["-selection", "clipboard"]),
                ("xsel", &["--clipboard", "--input"]),
            ];
            let mut copied = false;
            for &(prog, args) in candidates {
                if let Ok(mut child) = std::process::Command::new(prog)
                    .args(args)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                {
                    if let Some(mut stdin) = child.stdin.take() {
                        let _ = stdin.write_all(text.as_bytes());
                    }
                    if child.wait().is_ok_and(|s| s.success()) {
                        copied = true;
                        break;
                    }
                }
            }
            if let Ok(guard) = self.egui_ctx.lock() {
                if let Some(ctx) = guard.as_ref() {
                    ctx.copy_text(text.to_string());
                    copied = true;
                }
            }
            copied
        }

        #[cfg(not(any(windows, unix)))]
        {
            if let Ok(guard) = self.egui_ctx.lock() {
                if let Some(ctx) = guard.as_ref() {
                    ctx.copy_text(text.to_string());
                    return true;
                }
            }
            false
        }
    }

    fn sync_desktop_widget_layer(&self, pin_to_desktop: bool) {
        self.sync_desktop_widget_layer_scaled(
            pin_to_desktop,
            self.active_desktop_widget_ui_scale(),
            true,
        );
    }

    fn sync_desktop_widget_layer_scaled(
        &self,
        pin_to_desktop: bool,
        ui_scale: f32,
        allow_work_area_clamp: bool,
    ) {
        #[cfg(target_os = "macos")]
        {
            let _ = (ui_scale, allow_work_area_clamp);
            macos_native::sync_desktop_widget_window(pin_to_desktop);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (pin_to_desktop, ui_scale, allow_work_area_clamp);
    }

    fn query_primary_display_metrics(&self) -> Option<(u32, u32, f32)> {
        #[cfg(windows)]
        {
            windows_display_metrics::query_primary_display_metrics(
                self.hwnd_raw.load(Ordering::Acquire),
            )
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    fn set_desktop_widget_ui_scale(&self, ui_scale: f32) {
        let clamped = if ui_scale.is_finite() {
            ui_scale.clamp(1.0, 2.5)
        } else {
            1.0
        };
        self.widget_ui_scale_bits
            .store(clamped.to_bits(), Ordering::Release);
    }

    fn active_desktop_widget_ui_scale(&self) -> f32 {
        f32::from_bits(self.widget_ui_scale_bits.load(Ordering::Acquire)).clamp(1.0, 2.5)
    }

    fn desktop_widget_drag_begin(&self) -> Option<(i32, i32, i32, i32)> {
        None
    }

    fn desktop_widget_drag_update(
        &self,
        _anchor_cursor_x: i32,
        _anchor_cursor_y: i32,
        _anchor_win_x: i32,
        _anchor_win_y: i32,
    ) -> bool {
        false
    }

    fn sync_floating_pill_window(&self) {
        #[cfg(target_os = "macos")]
        macos_native::sync_floating_pill_window();
    }

    fn sync_window_frame_chrome(&self, use_window_frame: bool) {
        #[cfg(target_os = "macos")]
        macos_native::sync_main_window_chrome(use_window_frame);
        #[cfg(not(target_os = "macos"))]
        let _ = use_window_frame;
    }

    fn trim_memory(&self) {
        cp_core::geoip::clear_caches();
        cp_core::trim_current_process_working_set();
    }

    fn set_desktop_widget_open(&self, _open: bool) {}

    fn set_update_window_open(&self, open: bool) {
        self.update_window_open.store(open, Ordering::Release);
    }

    fn flush_hidden_root_after_secondary_close(&self) {
        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 && (self.main_window_hidden.load(Ordering::Acquire) || is_hwnd_iconic(raw))
            {
                let _ = post_hidden_root_paint(raw);
                let hwnd_ref = Arc::clone(&self.hwnd_raw);
                let hidden_ref = Arc::clone(&self.main_window_hidden);
                let rt = self
                    .rt_handle
                    .clone()
                    .or_else(|| tokio::runtime::Handle::try_current().ok());
                if let Some(handle) = rt {
                    handle.spawn(async move {
                        for delay_ms in [60_u64, 220_u64] {
                            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                            let cur = hwnd_ref.load(Ordering::Acquire);
                            if cur != 0
                                && (hidden_ref.load(Ordering::Acquire) || is_hwnd_iconic(cur))
                            {
                                let _ = post_hidden_root_paint(cur);
                            } else {
                                return;
                            }
                        }
                    });
                }
            }
        }
    }

    fn schedule_hibernation_trim(&self, release_window_on_close: bool) {
        let trim_gen = self.trim_generation.fetch_add(1, Ordering::AcqRel) + 1;
        #[cfg(windows)]
        self.collapse_pending_root_repaint_on_suppress();
        // Always schedule the 2 Windows hidden settle/flush `WM_PAINT` pulses (restoring
        // `ControlFlow::Wait` and flushing purged fonts), and run delayed working-set trims
        // when `release_window_on_close` is enabled. A minimized (`IsIconic`) Windows root has
        // no `main_window_hidden` flag set, so the delayed trim gates on HWND iconic state too.
        self.schedule_hidden_settle_and_trim(trim_gen, release_window_on_close, true);
    }

    fn set_hibernated_shrink(&self, shrunk: bool) {
        #[cfg(target_os = "macos")]
        self.macos_hibernated_shrunk
            .store(shrunk, Ordering::Release);
        #[cfg(not(target_os = "macos"))]
        let _ = shrunk;
    }
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
type ShellTraySlot = Arc<Mutex<Option<cp_ui::tray::SystemTrayController>>>;
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
type ShellTraySlot = Option<cp_ui::tray::SystemTrayController>;

/// Lightweight root `eframe::App` shell bridging `ClashPartyNativeApp`, `SystemTrayController`,
/// `FloatingCapsuleController`, window geometry persistence, and clean `CoreCommand::Shutdown` dispatch.
struct ClashPartyAppShell {
    inner: cp_ui::ClashPartyNativeApp,
    core: cp_core::CoreHandle,
    tray: ShellTraySlot,
    tray_available: Arc<AtomicBool>,
    last_disable_tray: bool,
    tray_lazy_init_attempted: bool,
    win_ctrl: Arc<dyn WindowController>,
    floating_capsule: cp_ui::floating_pill::FloatingCapsuleController,
    desktop_widget: cp_ui::desktop_widget::DesktopWidgetController,
    win_waker: Arc<NativeWindowWaker>,
    data_dir: PathBuf,
    last_window_state: WindowSavedState,
    ui_hibernating: Arc<AtomicBool>,
    initial_hide_guard_frames: u8,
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
                    if x.is_finite() && y.is_finite() {
                        let xi = x as i32;
                        let yi = y as i32;
                        // Filter out off-screen minimized / stale multi-monitor coordinates
                        if is_valid_saved_window_position(xi, yi) {
                            self.last_window_state.x = Some(xi);
                            self.last_window_state.y = Some(yi);
                        }
                    }
                }
            }
        });
    }

    fn drop_tray(&mut self) {
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        if let Ok(mut guard) = self.tray.lock() {
            *guard = None;
        }
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        {
            self.tray = None;
        }
    }

    fn perform_shutdown(&mut self) {
        if self.shutdown_completed {
            return;
        }
        self.shutdown_completed = true;

        #[cfg(target_os = "macos")]
        self.win_waker.clear_macos_ns_window();

        // Hide floating capsule, desktop widget, and remove OS tray icon promptly
        self.floating_capsule.sync(false, true);
        self.desktop_widget.sync(false, true);
        self.floating_capsule.shutdown();
        self.desktop_widget.shutdown();
        self.drop_tray();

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

/// Applies automatic unscaled-4K/2K HiDPI scaling to secondary-viewport `egui::RawInput`
/// (native_pixels_per_point, screen_rect, and pointer/touch/wheel-point coordinates) without
/// mutating global `Context::zoom_factor` or affecting the main window.
#[cfg(any(not(windows), test))]
fn apply_secondary_viewport_auto_hidpi(
    raw_input: &mut egui::RawInput,
    raw_os_ppp: f32,
    ui_scale: f32,
) {
    if !ui_scale.is_finite() || ui_scale <= 1.01 {
        return;
    }
    let scale = ui_scale.clamp(1.0, 2.5);
    let target_ppp = (raw_os_ppp * scale).clamp(1.0, 4.0);
    if let Some(vp) = raw_input.viewports.get_mut(&raw_input.viewport_id) {
        vp.native_pixels_per_point = Some(target_ppp);
    }
    if let Some(rect) = raw_input.screen_rect.as_mut() {
        *rect = egui::Rect::from_min_max(
            egui::pos2(rect.min.x / scale, rect.min.y / scale),
            egui::pos2(rect.max.x / scale, rect.max.y / scale),
        );
    }
    for event in &mut raw_input.events {
        match event {
            egui::Event::PointerMoved(pos) => {
                *pos = egui::pos2(pos.x / scale, pos.y / scale);
            }
            egui::Event::PointerButton { pos, .. } | egui::Event::Touch { pos, .. } => {
                *pos = egui::pos2(pos.x / scale, pos.y / scale);
            }
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta,
                ..
            } => {
                *delta /= scale;
            }
            _ => {}
        }
    }
}

impl eframe::App for ClashPartyAppShell {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        #[cfg(windows)]
        self.win_waker.clear_hidden_paint_queued();
        self.win_waker.cache_system_theme(ctx.system_theme());

        // If the app started with `disable_tray: true` and the user later turns tray support back
        // on, initialize the tray ONCE on the `true -> false` edge *before* `self.inner.update()`
        // so the close tooltip and close-to-tray guard reflect the live tray immediately (and
        // never poll/spawn GTK threads repeatedly on headless Linux).
        let (pre_disable_tray, pre_quit_requested) = {
            let s = self.core.snapshot.read();
            (s.app_config.disable_tray, s.quit_requested)
        };
        let reenabled_tray = self.last_disable_tray && !pre_disable_tray;
        self.last_disable_tray = pre_disable_tray;
        if reenabled_tray && !pre_quit_requested && !self.tray_lazy_init_attempted {
            let tray_slot_empty = {
                #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
                {
                    self.tray.lock().map(|g| g.is_none()).unwrap_or(false)
                }
                #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
                {
                    self.tray.is_none()
                }
            };
            if tray_slot_empty {
                self.tray_lazy_init_attempted = true;
                match cp_ui::tray::init_system_tray(
                    self.core.snapshot.clone(),
                    self.core.cmd_tx.clone(),
                    Arc::clone(&self.win_ctrl),
                ) {
                    Ok(mut controller) => {
                        let snap = self.core.snapshot.read();
                        controller.sync_from_snapshot(&snap);
                        let avail = controller.availability_flag().load(Ordering::Acquire);
                        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
                        if let Ok(mut guard) = self.tray.lock() {
                            *guard = Some(controller);
                        }
                        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
                        {
                            self.tray = Some(controller);
                        }
                        self.tray_available.store(avail, Ordering::Release);
                        ctx.request_repaint();
                        tracing::info!("system tray initialized after disable_tray re-enable");
                    }
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            "system tray initialization failed after disable_tray re-enable"
                        );
                    }
                }
            }
        } else if !pre_disable_tray {
            // Keep `self.tray_available` mirrored from the active tray controller's live flag
            // (e.g. Windows deferred boot retries or TaskbarCreated recovery).
            #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
            if let Ok(guard) = self.tray.lock() {
                if let Some(tray) = guard.as_ref() {
                    let live = tray.availability_flag().load(Ordering::Acquire);
                    if self.tray_available.swap(live, Ordering::AcqRel) != live {
                        ctx.request_repaint();
                    }
                }
            }
        }

        eframe::App::update(&mut self.inner, ctx, frame);

        let is_hibernating = self.ui_hibernating.load(Ordering::Acquire);
        if !is_hibernating && !self.win_waker.is_main_window_hidden() {
            self.capture_viewport_geometry(ctx);
        }

        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        self.win_waker.clear_tray_sync_pending();

        let (
            quit_requested,
            show_floating,
            show_desktop_widget,
            theme_mode,
            wake_pending,
            release_on_close,
        ) = {
            let snap = self.core.snapshot.read();
            #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
            if let Ok(mut guard) = self.tray.lock() {
                if let Some(tray) = guard.as_mut() {
                    if is_hibernating && !cfg!(target_os = "macos") {
                        tray.notify_background_sync();
                    } else {
                        tray.sync_from_snapshot(&snap);
                    }
                }
            }
            #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
            if let Some(tray) = self.tray.as_mut() {
                tray.sync_from_snapshot(&snap);
            }

            (
                snap.quit_requested,
                snap.app_config.show_floating_window,
                snap.app_config.show_desktop_widget,
                snap.app_config.app_theme,
                snap.show_window_requested || snap.open_command_palette_requested,
                snap.app_config.release_window_on_close,
            )
        };

        let is_dark = cp_ui::theme::resolve_is_dark(theme_mode, startup_system_theme(ctx));
        self.floating_capsule.sync(show_floating, is_dark);
        self.desktop_widget.sync(show_desktop_widget, is_dark);

        // Suppress eframe's automatic first-frame `window.set_visible(true)` when launched with
        // `--minimized` / `--silent` / `silentStart: true`, and reschedule the delayed working-set
        // trim cleanly (superseding earlier trim generations via `trim_generation`).
        if self.initial_hide_guard_frames > 0 {
            self.initial_hide_guard_frames -= 1;
            if self.win_waker.is_main_window_hidden() && !wake_pending && !quit_requested {
                self.win_waker.hide_to_tray(release_on_close);
            } else {
                self.initial_hide_guard_frames = 0;
            }
        }

        if quit_requested && !self.quit_dispatched {
            self.quit_dispatched = true;
            self.win_waker.request_close();
        }

        #[cfg(target_os = "macos")]
        {
            let copied_text: Option<String> = ctx.output(|o| {
                o.commands.iter().rev().find_map(|cmd| match cmd {
                    egui::OutputCommand::CopyText(text) if !text.is_empty() => Some(text.clone()),
                    _ => None,
                })
            });
            if let Some(text) = copied_text {
                macos_native::write_nspasteboard_string(&text);
            }
        }
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        let bg = cp_ui::theme::ThemePalette::for_dark_flag(visuals.dark_mode).bg_base;
        [
            bg.r() as f32 / 255.0,
            bg.g() as f32 / 255.0,
            bg.b() as f32 / 255.0,
            1.0,
        ]
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        #[cfg(target_os = "macos")]
        {
            let edit_events = macos_native::drain_pending_edit_events();
            if !edit_events.is_empty() {
                raw_input.events.extend(edit_events);
            }
        }
        #[cfg(not(windows))]
        if raw_input.viewport_id == cp_ui::desktop_widget::desktop_widget_viewport_id() {
            let raw_os_ppp = raw_input
                .viewport()
                .native_pixels_per_point
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(1.0);
            let ui_scale = match self.win_waker.query_primary_display_metrics() {
                Some((pw, ph, _)) => {
                    cp_types::resolve_unscaled_hidpi_multiplier(pw, ph, raw_os_ppp)
                }
                None => 1.0,
            };
            self.win_waker.set_desktop_widget_ui_scale(ui_scale);
            apply_secondary_viewport_auto_hidpi(raw_input, raw_os_ppp, ui_scale);
        }
        eframe::App::raw_input_hook(&mut self.inner, ctx, raw_input);
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        eframe::App::on_exit(&mut self.inner, gl);
        self.perform_shutdown();
    }
}

fn run_app(startup_instant: Instant, cli: CliOptions) -> Result<()> {
    let (data_dir, is_portable) = resolve_effective_data_dir(&cli);
    let disable_file_log = cli.check_config || read_disable_app_log_flag(&data_dir);
    init_tracing(&data_dir, disable_file_log);

    if cli.check_config {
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

    // Per-data-directory single-instance guard & deep-link / focus handoff:
    // Ensures secondary launches (including `clash://install-config?...` protocol invocations)
    // forward to the active controller instead of creating a split-brain YAML cache.
    let mut primary_instance_guard = match cp_core::acquire_or_handoff(
        &data_dir,
        cp_core::InstanceHandoffPayload {
            wake: compute_handoff_wake(&cli),
            deep_link: cli.deep_link_subscription.clone(),
            replace_running: cli.replace_running,
            widget_action: cli.widget_action.clone(),
        },
    )? {
        cp_core::InstanceAcquireOutcome::Primary(guard) => guard,
        cp_core::InstanceAcquireOutcome::ForwardedToRunning => {
            tracing::info!(
                data_dir = %data_dir.display(),
                "handed off launch arguments to existing Clash Macaron instance"
            );
            return Ok(());
        }
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(4)
        .thread_stack_size(1024 * 1024)
        .enable_all()
        .thread_name("cp-core-worker")
        .build()
        .context("failed to build Tokio multi-thread runtime")?;
    let _rt_guard = rt.enter();

    type NotifyHook = Arc<dyn Fn() + Send + Sync>;

    let ui_hibernating = Arc::new(AtomicBool::new(cli.force_silent));
    let notify_hook_slot: Arc<OnceLock<NotifyHook>> = Arc::new(OnceLock::new());

    let telemetry_repaint_notify: Arc<dyn Fn() + Send + Sync> = {
        let hook_slot = Arc::clone(&notify_hook_slot);
        Arc::new(move || {
            if let Some(hook) = hook_slot.get() {
                hook();
            }
        })
    };

    let core_opts = cp_core::CoreInitOptions {
        display_version: DISPLAY_VERSION.to_string(),
        upstream_version: UPSTREAM_VERSION.to_string(),
        release_repo: RELEASE_REPO.to_string(),
        force_portable: is_portable,
        startup_instant,
        data_dir_override: Some(data_dir.clone()),
        allow_external_attach: !cli.replace_running,
        ui_hibernating: Arc::clone(&ui_hibernating),
    };

    let core = rt
        .block_on(cp_core::start_core_runtime(
            core_opts,
            Arc::clone(&telemetry_repaint_notify),
        ))
        .context("failed to initialize Clash Macaron core runtime")?;

    let saved_win = cp_core::load_window_state(&data_dir);
    let app_cfg = core.snapshot.read().app_config.clone();

    let disable_tray = app_cfg.disable_tray;
    let silent_widget_launch = cli
        .widget_action
        .as_ref()
        .is_some_and(|a| !a.wakes_main_window())
        && !disable_tray;
    let force_silent = cli.force_silent || silent_widget_launch;
    let initial_visible = if cli
        .widget_action
        .as_ref()
        .is_some_and(cp_types::WidgetAction::wakes_main_window)
    {
        true
    } else {
        compute_initial_window_visible(
            force_silent,
            cli.replace_running,
            app_cfg.silent_start,
            disable_tray,
        )
    };
    let initial_hibernating = !initial_visible
        && (cfg!(any(windows, target_os = "macos"))
            || (!app_cfg.show_desktop_widget && !app_cfg.show_floating_window));
    ui_hibernating.store(initial_hibernating, Ordering::Release);

    let win_waker = Arc::new(NativeWindowWaker::new(
        initial_visible,
        Arc::clone(&ui_hibernating),
        Arc::clone(&core.snapshot),
        Some(rt.handle().clone()),
    ));
    let win_ctrl_dyn: Arc<dyn WindowController> = win_waker.clone();

    let floating_capsule = cp_ui::floating_pill::FloatingCapsuleController::new(
        core.snapshot.clone(),
        core.cmd_tx.clone(),
        data_dir.clone(),
        Arc::clone(&win_ctrl_dyn),
    );
    let desktop_widget = cp_ui::desktop_widget::DesktopWidgetController::new(
        core.snapshot.clone(),
        core.cmd_tx.clone(),
        data_dir.clone(),
        Arc::clone(&win_ctrl_dyn),
    );

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    let shared_tray_slot: ShellTraySlot = Arc::new(Mutex::new(None));

    // Unified background state synchronizer: drives floating capsule, native desktop
    // widget, tray updates, and main window wakeup/close even while hibernated.
    let background_sync: Arc<dyn Fn() + Send + Sync> = {
        let snap_ref = Arc::clone(&core.snapshot);
        let waker_ref = Arc::clone(&win_waker);
        let hibernating_ref = Arc::clone(&ui_hibernating);
        let capsule_ref = floating_capsule.clone();
        let widget_ref = desktop_widget.clone();
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        let tray_slot_ref = Arc::clone(&shared_tray_slot);

        Arc::new(move || {
            let (show_req, palette_req, quit_req, show_floating, show_desktop_widget, theme_mode) = {
                let s = snap_ref.read();
                (
                    s.show_window_requested,
                    s.open_command_palette_requested,
                    s.quit_requested,
                    s.app_config.show_floating_window,
                    s.app_config.show_desktop_widget,
                    s.app_config.app_theme,
                )
            };

            let is_dark =
                cp_ui::theme::resolve_is_dark(theme_mode, waker_ref.current_system_theme());
            let mut cap = capsule_ref.clone();
            cap.sync(show_floating, is_dark);
            let mut wid = widget_ref.clone();
            wid.sync(show_desktop_widget, is_dark);

            #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
            if let Ok(guard) = tray_slot_ref.lock() {
                if let Some(tray) = guard.as_ref() {
                    tray.notify_background_sync();
                }
            }

            if quit_req {
                waker_ref.request_close();
            } else if show_req || palette_req {
                waker_ref.show_and_focus();
            } else if !cfg!(any(windows, target_os = "macos")) && show_desktop_widget {
                hibernating_ref.store(false, Ordering::Release);
                waker_ref.request_repaint();
            } else if !hibernating_ref.load(Ordering::Acquire)
                || !cfg!(any(windows, target_os = "linux", target_os = "macos"))
            {
                waker_ref.request_repaint();
            }
        })
    };

    let _ = notify_hook_slot.set(Arc::clone(&background_sync));

    let handoff_wake_notify: Arc<dyn Fn() + Send + Sync> = {
        let snap_ref = Arc::clone(&core.snapshot);
        let waker_ref = Arc::clone(&win_waker);
        let bg_ref = Arc::clone(&background_sync);
        Arc::new(move || {
            let (quit_req, show_req) = {
                let s = snap_ref.read();
                (s.quit_requested, s.show_window_requested)
            };
            if quit_req {
                waker_ref.request_close();
            } else if show_req {
                waker_ref.show_and_focus();
            }
            bg_ref();
        })
    };

    primary_instance_guard
        .spawn_handoff_server(
            core.cmd_tx.clone(),
            core.snapshot.clone(),
            handoff_wake_notify,
        )
        .context("failed to start single-instance handoff server")?;

    // Lightweight background heartbeat while hidden in tray so direct snapshot mutations
    // (such as toggling floating capsule or desktop widget from tray while core is offline/idle)
    // sync promptly without touching egui pages, cloning UiSnapshot, or waking tray threads when idle.
    {
        let bg_watchdog = Arc::clone(&background_sync);
        let hib_watchdog = Arc::clone(&ui_hibernating);
        let snap_watchdog = Arc::clone(&core.snapshot);
        let mut done_rx = core.shutdown_done_rx.clone();
        let initial_watchdog_state = (
            app_cfg.show_floating_window,
            app_cfg.show_desktop_widget,
            app_cfg.desktop_widget_size,
            app_cfg.desktop_widget_pin_desktop,
            app_cfg.desktop_widget_locked,
            app_cfg.app_theme,
        );
        rt.spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(500));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut last_state = initial_watchdog_state;
            loop {
                tokio::select! {
                    _ = done_rx.wait_for(|&done| done) => break,
                    _ = ticker.tick() => {
                        if !hib_watchdog.load(Ordering::Acquire) {
                            continue;
                        }
                        let (
                            show_req,
                            palette_req,
                            quit_req,
                            show_floating,
                            show_desktop_widget,
                            widget_size,
                            widget_pin,
                            widget_lock,
                            theme_mode,
                        ) = {
                            let s = snap_watchdog.read();
                            (
                                s.show_window_requested,
                                s.open_command_palette_requested,
                                s.quit_requested,
                                s.app_config.show_floating_window,
                                s.app_config.show_desktop_widget,
                                s.app_config.desktop_widget_size,
                                s.app_config.desktop_widget_pin_desktop,
                                s.app_config.desktop_widget_locked,
                                s.app_config.app_theme,
                            )
                        };
                        let cur_state = (
                            show_floating,
                            show_desktop_widget,
                            widget_size,
                            widget_pin,
                            widget_lock,
                            theme_mode,
                        );
                        let state_changed = cur_state != last_state;
                        last_state = cur_state;
                        if show_req
                            || palette_req
                            || quit_req
                            || (!cfg!(any(windows, target_os = "macos")) && show_desktop_widget)
                            || state_changed
                        {
                            bg_watchdog();
                        }
                    }
                }
            }
        });
    }

    if let Some((name, url)) = cli.deep_link_subscription {
        let _ = core
            .cmd_tx
            .send(CoreCommand::AddRemoteProfile { name, url });
    }
    if let Some(action) = cli.widget_action {
        let _ = core.cmd_tx.send(CoreCommand::ExecuteWidgetAction(action));
    }

    let init_width = (saved_win.width.max(840)) as f32;
    let init_height = (saved_win.height.max(560)) as f32;
    #[cfg(target_os = "macos")]
    let initial_use_window_frame = app_cfg.use_window_frame;

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(format!("Clash Macaron v{DISPLAY_VERSION}"))
        .with_app_id("clash-macaron")
        .with_visible(initial_visible)
        .with_active(initial_visible)
        .with_inner_size([init_width, init_height])
        .with_min_inner_size([840.0, 560.0])
        .with_maximized(saved_win.is_maximized);

    #[cfg(target_os = "macos")]
    {
        // Floating pill and desktop widget now run as native AppKit transparent NSPanels,
        // so the opaque main window no longer needs a transparent OpenGL surface config.
        viewport = viewport.with_decorations(true);
        if !app_cfg.use_window_frame {
            // Omit `with_titlebar_shown(false)` so winit constructs `Titled | FullSizeContentView`
            // directly without a startup `Borderless -> Titled` styleMask flip.
            viewport = viewport
                .with_fullsize_content_view(true)
                .with_title_shown(false)
                .with_titlebar_buttons_shown(false);
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        viewport = viewport.with_decorations(app_cfg.use_window_frame);
    }

    if let (Some(x), Some(y)) = (saved_win.x, saved_win.y) {
        if is_valid_saved_window_position(x, y) {
            viewport = viewport.with_position([x as f32, y as f32]);
        }
    }

    // Must pass our app icon on macOS too: eframe 0.31 replaces `icon: None` with its built-in
    // black-background `e` icon and calls `[NSApp setApplicationIconImage:]`, overriding `icon.icns`.
    if let Some((rgba, width, height)) =
        cp_ui::load_app_icon_rgba().or_else(load_fallback_embedded_icon)
    {
        viewport = viewport.with_icon(Arc::new(egui::IconData {
            rgba,
            width,
            height,
        }));
    }

    #[cfg(windows)]
    let event_loop_builder: Option<eframe::EventLoopBuilderHook> = {
        let waker_for_hook = Arc::clone(&win_waker);
        Some(Box::new(move |builder| {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                DefWindowProcW, RegisterWindowMessageW, MSG,
            };
            use winit::platform::windows::EventLoopBuilderExtWindows;

            let wakeup_name: Vec<u16> = "Winit::WakeupMsg\0".encode_utf16().collect();
            // SAFETY: `wakeup_name` is a valid NUL-terminated UTF-16 message name matching winit's
            // `USER_EVENT_MSG_ID`.
            let winit_wakeup_msg_id = unsafe { RegisterWindowMessageW(wakeup_name.as_ptr()) };

            builder.with_msg_hook(move |raw_msg| {
                if raw_msg.is_null() {
                    return false;
                }
                // SAFETY: `winit` passes a valid pointer to the dequeued Win32 `MSG` struct.
                let msg = unsafe { &*(raw_msg as *const MSG) };
                let root_hwnd = waker_for_hook.hwnd_raw.load(Ordering::Acquire);
                let root_suppressed = root_hwnd != 0
                    && (waker_for_hook.main_window_hidden.load(Ordering::Acquire)
                        || is_hwnd_iconic(root_hwnd));
                let update_open = waker_for_hook.update_window_open.load(Ordering::Acquire);
                match decide_win32_hidden_msg(
                    msg.message,
                    msg.hwnd as isize,
                    root_hwnd,
                    root_suppressed,
                    update_open,
                    winit_wakeup_msg_id,
                    &waker_for_hook.hidden_paint_queued,
                ) {
                    Win32HiddenMsgDecision::PassThrough => false,
                    Win32HiddenMsgDecision::Swallow => {
                        // Win32 requires `DefWindowProcW` for `WM_INPUT` (`RIM_INPUT`) so `win32k`
                        // frees internal raw-input buffers without invoking winit's `WndProc`.
                        if !msg.hwnd.is_null() {
                            // SAFETY: `msg.hwnd` is a valid window handle from the dequeued `MSG`.
                            unsafe {
                                let _ =
                                    DefWindowProcW(msg.hwnd, msg.message, msg.wParam, msg.lParam);
                            }
                        }
                        true
                    }
                    Win32HiddenMsgDecision::PostCoalescedPaintAndPassThrough => {
                        if !post_hidden_root_paint(root_hwnd) {
                            waker_for_hook.clear_hidden_paint_queued();
                        }
                        false
                    }
                }
            });
        }))
    };
    #[cfg(not(windows))]
    let event_loop_builder: Option<eframe::EventLoopBuilderHook> = None;

    let native_options = eframe::NativeOptions {
        viewport,
        event_loop_builder,
        ..Default::default()
    };

    let shutdown_tx = core.cmd_tx.clone();
    let mut shutdown_done_rx = core.shutdown_done_rx.clone();
    let emergency_cleanup = core.emergency_cleanup.clone();
    let waker_for_creator = Arc::clone(&win_waker);
    let win_ctrl_for_creator = Arc::clone(&win_ctrl_dyn);
    let hibernating_for_creator = Arc::clone(&ui_hibernating);
    let mut capsule_for_creator = floating_capsule;
    let mut widget_for_creator = desktop_widget;
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    let tray_slot_for_creator = Arc::clone(&shared_tray_slot);

    #[cfg(target_os = "macos")]
    macos_native::install_early_url_event_handler();

    let run_res = eframe::run_native(
        "Clash Macaron",
        native_options,
        Box::new(move |cc| {
            let hwnd = cp_ui::floating_pill::extract_win32_hwnd(cc);
            waker_for_creator.set_hwnd(hwnd);
            #[cfg(windows)]
            install_win32_minimize_subclass(hwnd, &waker_for_creator);
            #[cfg(target_os = "macos")]
            {
                let ns_window = macos_native::extract_macos_ns_window(cc);
                waker_for_creator.set_macos_ns_window(ns_window);
                macos_native::sync_main_window_chrome(initial_use_window_frame);
                macos_native::install_dock_reopen_hook(
                    Arc::clone(&win_ctrl_for_creator),
                    core.cmd_tx.clone(),
                );
                macos_native::install_edit_menu();
            }
            waker_for_creator.set_egui_ctx(cc.egui_ctx.clone());

            let mut initial_hidden =
                !initial_visible && !core.snapshot.read().show_window_requested;

            let tray_opt = if !disable_tray {
                match cp_ui::tray::init_system_tray(
                    core.snapshot.clone(),
                    core.cmd_tx.clone(),
                    Arc::clone(&win_ctrl_for_creator),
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
                            initial_hidden = false;
                            hibernating_for_creator.store(false, Ordering::Release);
                            win_ctrl_for_creator.show_and_focus();
                        }
                        None
                    }
                }
            } else {
                None
            };

            let tray_available_flag = tray_opt
                .as_ref()
                .map(cp_ui::tray::SystemTrayController::availability_flag)
                .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
            let tray_available = tray_available_flag.load(Ordering::Acquire);
            if !tray_available && initial_hidden {
                initial_hidden = false;
                hibernating_for_creator.store(false, Ordering::Release);
                win_ctrl_for_creator.show_and_focus();
            }

            let (init_floating, init_desktop_widget, init_theme, init_release_on_close) = {
                let s = core.snapshot.read();
                (
                    s.app_config.show_floating_window,
                    s.app_config.show_desktop_widget,
                    s.app_config.app_theme,
                    s.app_config.release_window_on_close,
                )
            };
            let init_dark =
                cp_ui::theme::resolve_is_dark(init_theme, startup_system_theme(&cc.egui_ctx));
            capsule_for_creator.sync(init_floating, init_dark);
            widget_for_creator.sync(init_desktop_widget, init_dark);

            #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
            let shell_tray = {
                if let Ok(mut guard) = tray_slot_for_creator.lock() {
                    *guard = tray_opt;
                }
                tray_slot_for_creator
            };
            #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
            let shell_tray = tray_opt;

            let inner = cp_ui::ClashPartyNativeApp::new(
                cc,
                core.snapshot.clone(),
                core.cmd_tx.clone(),
                data_dir.clone(),
                Arc::clone(&tray_available_flag),
                initial_hidden,
                Arc::clone(&hibernating_for_creator),
                Arc::clone(&win_ctrl_for_creator),
            );

            let initial_hide_guard_frames = if initial_hidden && tray_available {
                2
            } else {
                0
            };
            if initial_hide_guard_frames > 0 {
                hibernating_for_creator.store(
                    cfg!(any(windows, target_os = "macos"))
                        || (!init_desktop_widget && !init_floating),
                    Ordering::Release,
                );
                win_ctrl_for_creator.hide_to_tray(init_release_on_close);
                if !cfg!(any(windows, target_os = "macos")) && init_desktop_widget {
                    win_ctrl_for_creator.request_repaint();
                }
            }

            Ok(Box::new(ClashPartyAppShell {
                inner,
                core,
                tray: shell_tray,
                tray_available: tray_available_flag,
                last_disable_tray: disable_tray,
                tray_lazy_init_attempted: !disable_tray,
                win_ctrl: win_ctrl_for_creator,
                floating_capsule: capsule_for_creator,
                desktop_widget: widget_for_creator,
                win_waker: waker_for_creator,
                data_dir,
                last_window_state: saved_win,
                ui_hibernating: hibernating_for_creator,
                initial_hide_guard_frames,
                quit_dispatched: false,
                shutdown_completed: false,
            }))
        }),
    )
    .map_err(|err| anyhow!("eframe native window loop terminated with error: {err}"));

    // Immediately reject new handoffs and release `single-instance.lock` + loopback listener
    // BEFORE waiting for core/runtime teardown so rapid relaunches are never swallowed or blocked.
    primary_instance_guard.stop_accepting_handoffs();
    drop(primary_instance_guard);

    #[cfg(target_os = "macos")]
    win_waker.clear_macos_ns_window();
    win_waker.clear_egui_ctx();
    let _ = shutdown_tx.send(CoreCommand::Shutdown);
    let completed_cleanly = rt.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(4),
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

    // Explicitly shut down the Tokio runtime with a bounded timeout instead of relying on
    // `Runtime::drop` (which blocks indefinitely on any stalled `spawn_blocking` task).
    drop(_rt_guard);
    rt.shutdown_timeout(Duration::from_secs(2));

    run_res
}

fn main() {
    let startup_instant = Instant::now();
    let cli = parse_cli_args();

    if let Err(err) = run_app(startup_instant, cli) {
        eprintln!("Error: {err:#}");
        std::process::exit(1);
    }
    // Exit explicitly so detached platform tray/menu listener threads never keep a windowless
    // zombie process alive after clean teardown.
    std::process::exit(0);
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

        let (name4, sub_url4) = parse_deep_link_url(
            "clash-macaron://install-config?url=https://sub.example.com/v1?token=abc+1&flag=clash&name=Macaron%20Sub",
        )
        .expect("clash-macaron deep link with unencoded inner query parameters");
        assert_eq!(name4, "Macaron Sub");
        assert_eq!(
            sub_url4,
            "https://sub.example.com/v1?token=abc+1&flag=clash"
        );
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
        assert!(parse_deep_link_url(
            "clash://install-config?url=file%3A%2F%2F%2Fetc%2Fpasswd&name=LocalFile"
        )
        .is_none());
        assert!(
            parse_deep_link_url("clash-macaron://install-config?url=javascript%3Aalert(1)")
                .is_none()
        );
    }

    #[test]
    fn macos_saved_window_position_rejects_negative_y_and_offscreen_bounds() {
        assert!(is_valid_saved_window_position_for_macos(0, 0));
        assert!(is_valid_saved_window_position_for_macos(120, 80));
        assert!(is_valid_saved_window_position_for_macos(-4_000, 0));
        assert!(is_valid_saved_window_position_for_macos(16_000, 8_000));
        assert!(is_valid_saved_window_position_for_macos(-1_920, 120));

        assert!(!is_valid_saved_window_position_for_macos(100, -1));
        assert!(!is_valid_saved_window_position_for_macos(100, -32_000));
        assert!(!is_valid_saved_window_position_for_macos(-4_001, 100));
        assert!(!is_valid_saved_window_position_for_macos(16_001, 100));
        assert!(!is_valid_saved_window_position_for_macos(100, 8_001));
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

    #[test]
    fn civil_date_and_disable_app_log_parser_are_accurate() {
        assert_eq!(civil_ymd_from_unix_secs(0), (1970, 1, 1));
        assert_eq!(civil_ymd_from_unix_secs(1_734_393_600), (2024, 12, 17));

        assert!(detect_disable_app_log_in_yaml(
            "appTheme: dark\ndisableAppLog: true # user disabled\n"
        ));
        assert!(!detect_disable_app_log_in_yaml(
            "# disableAppLog: true\ndisableAppLog: false\n"
        ));
    }

    #[test]
    fn trim_generation_cancels_pending_delayed_trim_on_show_and_rehide() {
        use std::sync::atomic::AtomicUsize;

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("build lightweight tokio runtime");
        let snap = cp_ui::tray::SharedUiSnapshot::default();
        let hib = Arc::new(AtomicBool::new(false));
        let waker = Arc::new(NativeWindowWaker::new(
            true,
            Arc::clone(&hib),
            Arc::clone(&snap),
            Some(rt.handle().clone()),
        ));

        assert_eq!(waker.trim_generation.load(Ordering::Acquire), 0);
        assert!(!waker.is_main_window_hidden());

        // Hide schedules generation 1 and enters hibernation
        waker.hide_to_tray(false);
        let gen1 = waker.trim_generation.load(Ordering::Acquire);
        assert_eq!(gen1, 1);
        assert!(hib.load(Ordering::Acquire));
        assert!(waker.is_main_window_hidden());
        assert!(should_execute_delayed_trim(
            &waker.trim_generation,
            &waker.main_window_hidden,
            &waker.hwnd_raw,
            gen1
        ));

        // 1. Genuinely drive the async 2-pass delayed trim while hidden -> 2 passes execute
        let executed_passes = Arc::new(AtomicUsize::new(0));
        rt.block_on({
            let passes = Arc::clone(&executed_passes);
            let trim_gen = Arc::clone(&waker.trim_generation);
            let hidden_ref = Arc::clone(&waker.main_window_hidden);
            let hwnd_ref = Arc::clone(&waker.hwnd_raw);
            async move {
                run_delayed_trim_sequence(
                    trim_gen,
                    hidden_ref,
                    hwnd_ref,
                    gen1,
                    Duration::from_millis(10),
                    Duration::from_millis(20),
                    move || {
                        passes.fetch_add(1, Ordering::AcqRel);
                    },
                )
                .await;
            }
        });
        assert_eq!(
            executed_passes.load(Ordering::Acquire),
            2,
            "delayed trim sequence must execute both trim passes while main window is hidden"
        );

        // 2. Wake before first pass fires -> 0 passes execute (clean cancellation)
        waker.hide_to_tray(false);
        let gen2 = waker.trim_generation.load(Ordering::Acquire);
        assert_eq!(gen2, 2);
        let cancelled_passes = Arc::new(AtomicUsize::new(0));
        rt.block_on({
            let passes = Arc::clone(&cancelled_passes);
            let waker_ref = Arc::clone(&waker);
            let trim_gen = Arc::clone(&waker.trim_generation);
            let hidden_ref = Arc::clone(&waker.main_window_hidden);
            let hwnd_ref = Arc::clone(&waker.hwnd_raw);
            async move {
                let handle = tokio::spawn(run_delayed_trim_sequence(
                    trim_gen,
                    hidden_ref,
                    hwnd_ref,
                    gen2,
                    Duration::from_millis(120),
                    Duration::from_millis(20),
                    move || {
                        passes.fetch_add(1, Ordering::AcqRel);
                    },
                ));
                tokio::task::yield_now().await;
                waker_ref.show_and_focus();
                handle.await.expect("cancelled delayed trim task");
            }
        });
        assert_eq!(
            cancelled_passes.load(Ordering::Acquire),
            0,
            "waking before first delay must cancel both delayed trim passes"
        );
        assert!(!waker.is_main_window_hidden());
        assert!(!hib.load(Ordering::Acquire));
        assert!(!should_execute_delayed_trim(
            &waker.trim_generation,
            &waker.main_window_hidden,
            &waker.hwnd_raw,
            gen2
        ));

        // 3. Subsequent hide + wake between pass 1 and pass 2 -> exactly 1 pass executes
        waker.hide_to_tray(false);
        let gen_between = waker.trim_generation.load(Ordering::Acquire);
        let partial_passes = Arc::new(AtomicUsize::new(0));
        rt.block_on({
            let passes = Arc::clone(&partial_passes);
            let waker_ref = Arc::clone(&waker);
            let trim_gen = Arc::clone(&waker.trim_generation);
            let hidden_ref = Arc::clone(&waker.main_window_hidden);
            let hwnd_ref = Arc::clone(&waker.hwnd_raw);
            async move {
                run_delayed_trim_sequence(
                    trim_gen,
                    hidden_ref,
                    hwnd_ref,
                    gen_between,
                    Duration::from_millis(10),
                    Duration::from_millis(20),
                    move || {
                        passes.fetch_add(1, Ordering::AcqRel);
                        waker_ref.show_and_focus();
                    },
                )
                .await;
            }
        });
        assert_eq!(
            partial_passes.load(Ordering::Acquire),
            1,
            "waking between pass 1 and pass 2 must cancel pass 2"
        );

        // 4. Stale generations remain cancelled on re-hide and request_close
        waker.hide_to_tray(false);
        let gen_rehide = waker.trim_generation.load(Ordering::Acquire);
        assert!(hib.load(Ordering::Acquire));
        assert!(waker.is_main_window_hidden());
        assert!(!should_execute_delayed_trim(
            &waker.trim_generation,
            &waker.main_window_hidden,
            &waker.hwnd_raw,
            gen1
        ));
        assert!(should_execute_delayed_trim(
            &waker.trim_generation,
            &waker.main_window_hidden,
            &waker.hwnd_raw,
            gen_rehide
        ));

        waker.request_close();
        assert!(!hib.load(Ordering::Acquire));
        assert!(!should_execute_delayed_trim(
            &waker.trim_generation,
            &waker.main_window_hidden,
            &waker.hwnd_raw,
            gen_rehide
        ));
    }

    #[test]
    fn main_window_hidden_tracks_silent_start_independently_of_floating_pill() {
        let snap = cp_ui::tray::SharedUiSnapshot::default();
        snap.write().app_config.show_floating_window = true;
        let hib = Arc::new(AtomicBool::new(cfg!(any(windows, target_os = "macos"))));
        let waker = NativeWindowWaker::new(false, Arc::clone(&hib), Arc::clone(&snap), None);

        assert!(waker.is_main_window_hidden());

        waker.hide_to_tray(false);
        assert!(waker.is_main_window_hidden());
        assert_eq!(
            hib.load(Ordering::Acquire),
            cfg!(any(windows, target_os = "macos"))
        );

        waker.show_and_focus();
        assert!(!waker.is_main_window_hidden());
        assert!(!hib.load(Ordering::Acquire));
    }

    #[cfg(windows)]
    #[test]
    fn win32_native_window_waker_show_hide_and_cross_thread_toggle_round_trip() {
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, IsWindowVisible,
            PeekMessageW, RegisterClassExW, TranslateMessage, MSG, PM_REMOVE, WNDCLASSEXW,
            WS_EX_TOOLWINDOW, WS_POPUP,
        };

        unsafe extern "system" fn test_wnd_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        unsafe fn pump_pending_win32_messages() {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                let _ = TranslateMessage(&msg);
                let _ = DispatchMessageW(&msg);
            }
        }

        let class_name: Vec<u16> = "ClashPartyWakerTestWnd\0".encode_utf16().collect();
        let hwnd = unsafe {
            let hinst = GetModuleHandleW(null());
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(test_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: null_mut(),
                hCursor: null_mut(),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: class_name.as_ptr(),
                hIconSm: null_mut(),
            };
            let _ = RegisterClassExW(&wc);
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class_name.as_ptr(),
                null(),
                WS_POPUP,
                -24_000,
                -24_000,
                320,
                200,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            )
        };
        assert!(
            !hwnd.is_null(),
            "offscreen Win32 test window must be created"
        );

        let snap = cp_ui::tray::SharedUiSnapshot::default();
        let hib = Arc::new(AtomicBool::new(true));
        let waker = Arc::new(NativeWindowWaker::new(
            false,
            Arc::clone(&hib),
            Arc::clone(&snap),
            None,
        ));
        waker.set_hwnd(hwnd as isize);

        // 1. Starts hidden
        assert!(!waker.is_visible());
        assert_eq!(unsafe { IsWindowVisible(hwnd) }, 0);

        // 2. Cross-thread `show_and_focus` (simulating `cp-win32-tray` / `cp-floating-capsule` right-click Show)
        {
            let w_bg = Arc::clone(&waker);
            std::thread::spawn(move || {
                w_bg.show_and_focus();
            })
            .join()
            .expect("tray thread show_and_focus");
        }
        // `is_visible()` must immediately report `true` even BEFORE Win32 message pump drains `ShowWindowAsync`!
        assert!(waker.is_visible());
        assert!(snap.read().show_window_requested);
        assert!(!snap.read().hide_window_requested);
        assert!(!hib.load(Ordering::Acquire));

        unsafe {
            pump_pending_win32_messages();
            assert_ne!(
                IsWindowVisible(hwnd),
                0,
                "Win32 HWND must become WS_VISIBLE"
            );
        }

        // 3. Cross-thread `hide_to_tray` (simulating right-click Hide Main Window)
        {
            let w_bg = Arc::clone(&waker);
            std::thread::spawn(move || {
                w_bg.hide_to_tray(false);
            })
            .join()
            .expect("tray thread hide_to_tray");
        }
        // `is_visible()` must immediately report `false` BEFORE `ShowWindowAsync(SW_HIDE)` drains!
        assert!(!waker.is_visible());
        assert!(!snap.read().show_window_requested);
        assert!(snap.read().hide_window_requested);
        assert!(hib.load(Ordering::Acquire));

        unsafe {
            pump_pending_win32_messages();
            assert_eq!(IsWindowVisible(hwnd), 0, "Win32 HWND must clear WS_VISIBLE");
        }

        // 4. `toggle_visibility` round-trip (hidden -> shown -> hidden)
        waker.toggle_visibility(false);
        unsafe {
            pump_pending_win32_messages();
            assert!(waker.is_visible());
            assert_ne!(IsWindowVisible(hwnd), 0);
        }
        waker.toggle_visibility(false);
        unsafe {
            pump_pending_win32_messages();
            assert!(!waker.is_visible());
            assert_eq!(IsWindowVisible(hwnd), 0);
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn compute_initial_window_visible_covers_all_combinations() {
        // Explicit static 16-row truth table: (force_silent, replace_running, silent_start, disable_tray) -> expected
        const TRUTH_TABLE: [(bool, bool, bool, bool, bool); 16] = [
            // force_silent = false, replace_running = false
            (false, false, false, false, true), // default launch -> show GUI
            (false, false, false, true, true),  // tray disabled -> show GUI
            (false, false, true, false, false), // silent_start enabled -> hide to tray
            (false, false, true, true, true),   // silent_start + no tray -> show GUI
            // force_silent = false, replace_running = true (post-update / UAC relaunch -> always show GUI)
            (false, true, false, false, true),
            (false, true, false, true, true),
            (false, true, true, false, true),
            (false, true, true, true, true),
            // force_silent = true (--minimized / --silent -> always hidden)
            (true, false, false, false, false),
            (true, false, false, true, false),
            (true, false, true, false, false),
            (true, false, true, true, false),
            (true, true, false, false, false),
            (true, true, false, true, false),
            (true, true, true, false, false),
            (true, true, true, true, false),
        ];

        for (force_silent, replace_running, silent_start, disable_tray, expected) in TRUTH_TABLE {
            assert_eq!(
                compute_initial_window_visible(
                    force_silent,
                    replace_running,
                    silent_start,
                    disable_tray,
                ),
                expected,
                "mismatch for force_silent={force_silent}, replace_running={replace_running}, silent_start={silent_start}, disable_tray={disable_tray}"
            );
        }
    }

    #[test]
    fn cli_parser_extracts_widget_actions_and_respects_silent_handoff_wake_policy() {
        use cp_types::{OutboundMode, WidgetAction};

        let CliParseOutcome::Options(toggle_opts) =
            parse_cli_args_from(vec!["clash-macaron://widget/toggle-primary".to_string()])
                .expect("parse toggle-primary widget URL")
        else {
            panic!("expected Options outcome");
        };
        assert_eq!(
            toggle_opts.widget_action,
            Some(WidgetAction::TogglePrimaryProxy)
        );
        assert!(toggle_opts.deep_link_subscription.is_none());
        assert!(!toggle_opts
            .widget_action
            .as_ref()
            .unwrap()
            .wakes_main_window());
        assert!(!compute_handoff_wake(&toggle_opts));

        let CliParseOutcome::Options(mode_opts) =
            parse_cli_args_from(vec!["clash://widget/mode?value=global".to_string()])
                .expect("parse mode widget URL")
        else {
            panic!("expected Options outcome");
        };
        assert_eq!(
            mode_opts.widget_action,
            Some(WidgetAction::SetMode {
                mode: OutboundMode::Global,
            })
        );
        assert!(!mode_opts
            .widget_action
            .as_ref()
            .unwrap()
            .wakes_main_window());
        assert!(!compute_handoff_wake(&mode_opts));

        let CliParseOutcome::Options(open_opts) =
            parse_cli_args_from(vec!["clash-macaron://widget/open".to_string()])
                .expect("parse open widget URL")
        else {
            panic!("expected Options outcome");
        };
        assert_eq!(open_opts.widget_action, Some(WidgetAction::OpenMainWindow));
        assert!(open_opts
            .widget_action
            .as_ref()
            .unwrap()
            .wakes_main_window());
        assert!(compute_handoff_wake(&open_opts));

        let CliParseOutcome::Options(normal_opts) =
            parse_cli_args_from(Vec::<String>::new()).expect("parse empty cli")
        else {
            panic!("expected Options outcome");
        };
        assert!(normal_opts.widget_action.is_none());
        assert!(compute_handoff_wake(&normal_opts));
    }

    #[test]
    fn desktop_widget_keeps_ui_awake_when_main_window_hides_to_tray() {
        let snap = cp_ui::tray::SharedUiSnapshot::default();
        snap.write().app_config.show_desktop_widget = true;
        let hib = Arc::new(AtomicBool::new(false));
        let waker = NativeWindowWaker::new(true, Arc::clone(&hib), Arc::clone(&snap), None);

        waker.hide_to_tray(false);
        assert!(waker.is_main_window_hidden());
        if cfg!(any(windows, target_os = "macos")) {
            assert!(
                hib.load(Ordering::Acquire),
                "native OS desktop widget on Windows/macOS must allow immediate ui_hibernating == true"
            );
            // Steady-state repaint while hibernated stays hibernated
            waker.request_repaint();
            assert!(hib.load(Ordering::Acquire));
        } else {
            assert!(
                !hib.load(Ordering::Acquire),
                "Linux egui desktop widget must keep ui_hibernating == false"
            );
            hib.store(true, Ordering::Release);
            waker.request_repaint();
            assert!(!hib.load(Ordering::Acquire));
        }

        // Disabling desktop widget allows normal hibernation on next hide
        snap.write().app_config.show_desktop_widget = false;
        waker.hide_to_tray(false);
        assert!(hib.load(Ordering::Acquire));
    }

    #[test]
    fn delayed_trim_runs_when_main_window_hidden_even_with_desktop_widget_open() {
        use std::sync::atomic::AtomicUsize;

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("build lightweight tokio runtime");
        let snap = cp_ui::tray::SharedUiSnapshot::default();
        snap.write().app_config.show_desktop_widget = true;
        let hib = Arc::new(AtomicBool::new(false));
        let waker = Arc::new(NativeWindowWaker::new(
            true,
            Arc::clone(&hib),
            Arc::clone(&snap),
            Some(rt.handle().clone()),
        ));

        waker.hide_to_tray(true);
        let gen_with_widget = waker.trim_generation.load(Ordering::Acquire);
        assert!(waker.is_main_window_hidden());
        assert_eq!(
            hib.load(Ordering::Acquire),
            cfg!(any(windows, target_os = "macos"))
        );
        assert!(should_execute_delayed_trim(
            &waker.trim_generation,
            &waker.main_window_hidden,
            &waker.hwnd_raw,
            gen_with_widget
        ));

        // Steady-state telemetry repaint while widget stays open must NOT cancel pending trim
        waker.request_repaint();
        assert_eq!(
            waker.trim_generation.load(Ordering::Acquire),
            gen_with_widget
        );

        let trim_passes = Arc::new(AtomicUsize::new(0));
        rt.block_on({
            let passes = Arc::clone(&trim_passes);
            let trim_gen = Arc::clone(&waker.trim_generation);
            let hidden_ref = Arc::clone(&waker.main_window_hidden);
            let hwnd_ref = Arc::clone(&waker.hwnd_raw);
            async move {
                run_delayed_trim_sequence(
                    trim_gen,
                    hidden_ref,
                    hwnd_ref,
                    gen_with_widget,
                    Duration::from_millis(10),
                    Duration::from_millis(15),
                    move || {
                        passes.fetch_add(1, Ordering::AcqRel);
                    },
                )
                .await;
            }
        });
        assert_eq!(
            trim_passes.load(Ordering::Acquire),
            2,
            "delayed working-set trim must execute both passes when main window hides with widget open"
        );

        // Closing Desktop Widget afterwards and calling schedule_hibernation_trim(true) bumps
        // generation and schedules the full post-teardown flush + trim sequence.
        snap.write().app_config.show_desktop_widget = false;
        hib.store(true, Ordering::Release);
        waker.schedule_hibernation_trim(true);
        let gen_after_widget = waker.trim_generation.load(Ordering::Acquire);
        assert!(gen_after_widget > gen_with_widget);
        assert!(should_execute_delayed_trim(
            &waker.trim_generation,
            &waker.main_window_hidden,
            &waker.hwnd_raw,
            gen_after_widget
        ));

        // Cancel pending background timers before runtime drop
        waker.show_and_focus();
        assert!(!should_execute_delayed_trim(
            &waker.trim_generation,
            &waker.main_window_hidden,
            &waker.hwnd_raw,
            gen_after_widget
        ));
    }

    #[cfg(windows)]
    #[test]
    fn win32_hidden_root_hibernates_cleanly_without_flashing_or_spurious_widget_wakes() {
        use std::ptr::{null, null_mut};
        use std::sync::atomic::AtomicUsize;
        use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, IsIconic,
            IsWindowVisible, PeekMessageW, RegisterClassExW, ShowWindow, TranslateMessage, MSG,
            PM_REMOVE, SW_HIDE, SW_RESTORE, SW_SHOWMINIMIZED, WM_PAINT, WNDCLASSEXW,
            WS_EX_TOOLWINDOW, WS_POPUP,
        };

        struct HwndGuard(HWND);
        impl Drop for HwndGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    // SAFETY: Releases the test HWND even if an assertion panics mid-test.
                    unsafe {
                        let _ = DestroyWindow(self.0);
                    }
                }
            }
        }

        static PAINT_COUNT: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "system" fn paint_probe_wnd_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            if msg == WM_PAINT {
                PAINT_COUNT.fetch_add(1, Ordering::AcqRel);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        unsafe fn pump_messages(target: HWND) {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, target, 0, 0, PM_REMOVE) != 0 {
                let _ = TranslateMessage(&msg);
                let _ = DispatchMessageW(&msg);
            }
        }

        PAINT_COUNT.store(0, Ordering::Release);
        let class_name: Vec<u16> = "ClashMacaronHiddenPaintProbe\0".encode_utf16().collect();
        let main_hwnd_raw = unsafe {
            let hinst = GetModuleHandleW(null());
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(paint_probe_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: null_mut(),
                hCursor: null_mut(),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: class_name.as_ptr(),
                hIconSm: null_mut(),
            };
            let _ = RegisterClassExW(&wc);
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class_name.as_ptr(),
                null(),
                WS_POPUP,
                -24_000,
                -24_000,
                320,
                200,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            )
        };
        assert!(
            !main_hwnd_raw.is_null(),
            "hidden offscreen Win32 probe HWND must be created"
        );
        let main_hwnd = HwndGuard(main_hwnd_raw);
        unsafe {
            pump_messages(main_hwnd.0);
            assert_eq!(IsWindowVisible(main_hwnd.0), 0);
        }
        PAINT_COUNT.store(0, Ordering::Release);

        let snap = cp_ui::tray::SharedUiSnapshot::default();
        let hib = Arc::new(AtomicBool::new(true));
        let waker = Arc::new(NativeWindowWaker::new(
            false,
            Arc::clone(&hib),
            Arc::clone(&snap),
            None,
        ));
        waker.set_hwnd(main_hwnd.0 as isize);

        // 1. Toggling show_desktop_widget on Windows while main window is hibernated MUST NOT
        //    wake the hidden OpenGL root HWND or clear ui_hibernating (handled natively by
        //    standalone Win32 DesktopWidgetController).
        {
            let snap_bg = Arc::clone(&snap);
            let waker_bg = Arc::clone(&waker);
            std::thread::spawn(move || {
                snap_bg.write().app_config.show_desktop_widget = true;
                waker_bg.request_repaint();
            })
            .join()
            .expect("tray thread enable desktop widget");
        }
        unsafe {
            pump_messages(main_hwnd.0);
            assert_eq!(IsWindowVisible(main_hwnd.0), 0);
        }
        assert_eq!(
            PAINT_COUNT.load(Ordering::Acquire),
            0,
            "enabling native Win32 desktop widget must NOT wake hidden OpenGL root HWND"
        );
        assert!(
            hib.load(Ordering::Acquire),
            "ui_hibernating must remain true while native Win32 desktop widget runs"
        );

        // 2. Hidden flush sequence: verifies 2-pulse completion, non-hibernating gating, and
        //    deterministic wake cancellation without flashing.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("build lightweight tokio runtime");
        hib.store(false, Ordering::Release);
        let flush_gen = waker.trim_generation.fetch_add(1, Ordering::AcqRel) + 1;
        assert!(!should_execute_hidden_flush(
            &waker.trim_generation,
            &waker.main_window_hidden,
            &waker.hwnd_raw,
            &hib,
            flush_gen,
            true,
        ));
        assert!(should_execute_hidden_flush(
            &waker.trim_generation,
            &waker.main_window_hidden,
            &waker.hwnd_raw,
            &hib,
            flush_gen,
            false,
        ));

        hib.store(true, Ordering::Release);
        PAINT_COUNT.store(0, Ordering::Release);
        let hwnd_raw_for_flush = main_hwnd.0 as isize;
        rt.block_on(run_hidden_flush_sequence(
            Arc::clone(&waker.trim_generation),
            Arc::clone(&waker.main_window_hidden),
            Arc::clone(&waker.hwnd_raw),
            Arc::clone(&hib),
            flush_gen,
            true,
            Duration::from_millis(10),
            Duration::from_millis(15),
            move || {
                let _ = post_hidden_root_paint(hwnd_raw_for_flush);
            },
        ));
        unsafe {
            pump_messages(main_hwnd.0);
            assert_eq!(IsWindowVisible(main_hwnd.0), 0);
        }
        assert_eq!(
            PAINT_COUNT.load(Ordering::Acquire),
            2,
            "hidden hibernation flush sequence must deliver 2 WM_PAINT pulses to free CJK font texture"
        );

        // Cancelling generation + clearing hidden state before first flush pulse cancels both
        // pulses deterministically without showing the offscreen probe HWND or disturbing focus.
        let cancel_gen = waker.trim_generation.fetch_add(1, Ordering::AcqRel) + 1;
        PAINT_COUNT.store(0, Ordering::Release);
        rt.block_on({
            let waker_ref = Arc::clone(&waker);
            let trim_gen = Arc::clone(&waker.trim_generation);
            let hidden_ref = Arc::clone(&waker.main_window_hidden);
            let hwnd_ref = Arc::clone(&waker.hwnd_raw);
            let hib_ref = Arc::clone(&hib);
            async move {
                let handle = tokio::spawn(run_hidden_flush_sequence(
                    trim_gen,
                    hidden_ref,
                    hwnd_ref,
                    hib_ref,
                    cancel_gen,
                    true,
                    Duration::from_millis(120),
                    Duration::from_millis(20),
                    move || {
                        let _ = post_hidden_root_paint(hwnd_raw_for_flush);
                    },
                ));
                tokio::task::yield_now().await;
                waker_ref.trim_generation.fetch_add(1, Ordering::AcqRel);
                waker_ref.main_window_hidden.store(false, Ordering::Release);
                waker_ref.ui_hibernating.store(false, Ordering::Release);
                handle.await.expect("cancelled hidden flush task");
            }
        });
        unsafe { pump_messages(main_hwnd.0) };
        assert_eq!(
            PAINT_COUNT.load(Ordering::Acquire),
            0,
            "waking main window before first flush delay must cancel both hidden WM_PAINT pulses"
        );

        // 3. Minimized (`IsIconic`) root with `main_window_hidden == false` must satisfy the
        //    delayed working-set trim gate and execute both trim passes.
        waker.main_window_hidden.store(false, Ordering::Release);
        let gen_min = waker.trim_generation.fetch_add(1, Ordering::AcqRel) + 1;
        unsafe {
            ShowWindow(main_hwnd.0, SW_SHOWMINIMIZED);
            pump_messages(main_hwnd.0);
            assert!(IsIconic(main_hwnd.0) != 0);
        }
        assert!(should_execute_delayed_trim(
            &waker.trim_generation,
            &waker.main_window_hidden,
            &waker.hwnd_raw,
            gen_min
        ));
        let minimized_passes = Arc::new(AtomicUsize::new(0));
        rt.block_on({
            let passes = Arc::clone(&minimized_passes);
            let trim_gen = Arc::clone(&waker.trim_generation);
            let hidden_ref = Arc::clone(&waker.main_window_hidden);
            let hwnd_ref = Arc::clone(&waker.hwnd_raw);
            async move {
                run_delayed_trim_sequence(
                    trim_gen,
                    hidden_ref,
                    hwnd_ref,
                    gen_min,
                    Duration::from_millis(10),
                    Duration::from_millis(15),
                    move || {
                        passes.fetch_add(1, Ordering::AcqRel);
                    },
                )
                .await;
            }
        });
        assert_eq!(
            minimized_passes.load(Ordering::Acquire),
            2,
            "delayed trim must execute both passes while the main HWND is iconic"
        );

        // Restoring the window clears the iconic state and cancels further trim gating.
        unsafe {
            ShowWindow(main_hwnd.0, SW_RESTORE);
            pump_messages(main_hwnd.0);
            ShowWindow(main_hwnd.0, SW_HIDE);
            pump_messages(main_hwnd.0);
            assert!(IsIconic(main_hwnd.0) == 0);
        }
        assert!(!should_execute_delayed_trim(
            &waker.trim_generation,
            &waker.main_window_hidden,
            &waker.hwnd_raw,
            gen_min
        ));
    }

    #[test]
    fn secondary_viewport_auto_hidpi_scales_ppp_rect_and_pointer_events() {
        let vp_id = cp_ui::desktop_widget::desktop_widget_viewport_id();
        let mut raw = egui::RawInput {
            viewport_id: vp_id,
            screen_rect: Some(egui::Rect::from_min_max(
                egui::pos2(20.0, 10.0),
                egui::pos2(748.0, 350.0),
            )),
            events: vec![
                egui::Event::PointerMoved(egui::pos2(200.0, 100.0)),
                egui::Event::PointerButton {
                    pos: egui::pos2(240.0, 120.0),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Touch {
                    device_id: egui::TouchDeviceId(1),
                    id: egui::TouchId(2),
                    phase: egui::TouchPhase::Start,
                    pos: egui::pos2(300.0, 140.0),
                    force: None,
                },
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -40.0),
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::vec2(0.0, -2.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        };
        raw.viewports.insert(
            vp_id,
            egui::ViewportInfo {
                native_pixels_per_point: Some(1.0),
                ..Default::default()
            },
        );

        // Unscaled 4K (2.0x) transforms rect min/max and all point-based events at 2.0 native_pixels_per_point
        apply_secondary_viewport_auto_hidpi(&mut raw, 1.0, 2.0);
        assert_eq!(raw.viewports[&vp_id].native_pixels_per_point, Some(2.0));
        assert_eq!(
            raw.screen_rect,
            Some(egui::Rect::from_min_max(
                egui::pos2(10.0, 5.0),
                egui::pos2(374.0, 175.0),
            ))
        );
        assert_eq!(
            raw.events[0],
            egui::Event::PointerMoved(egui::pos2(100.0, 50.0))
        );
        assert!(matches!(
            raw.events[1],
            egui::Event::PointerButton { pos, .. } if pos == egui::pos2(120.0, 60.0)
        ));
        assert!(matches!(
            raw.events[2],
            egui::Event::Touch { pos, .. } if pos == egui::pos2(150.0, 70.0)
        ));
        assert!(matches!(
            raw.events[3],
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta,
                ..
            } if delta == egui::vec2(0.0, -20.0)
        ));
        // Line-unit wheel delta stays untouched
        assert!(matches!(
            raw.events[4],
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta,
                ..
            } if delta == egui::vec2(0.0, -2.0)
        ));

        // OS-scaled HiDPI (`ui_scale == 1.0`) is a strict no-op (rect AND events untouched)
        let mut raw_os = egui::RawInput {
            viewport_id: vp_id,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(10.0, 5.0),
                egui::vec2(364.0, 170.0),
            )),
            events: vec![egui::Event::PointerMoved(egui::pos2(120.0, 60.0))],
            ..Default::default()
        };
        raw_os.viewports.insert(
            vp_id,
            egui::ViewportInfo {
                native_pixels_per_point: Some(2.0),
                ..Default::default()
            },
        );
        apply_secondary_viewport_auto_hidpi(&mut raw_os, 2.0, 1.0);
        assert_eq!(raw_os.viewports[&vp_id].native_pixels_per_point, Some(2.0));
        assert_eq!(
            raw_os.screen_rect,
            Some(egui::Rect::from_min_size(
                egui::pos2(10.0, 5.0),
                egui::vec2(364.0, 170.0),
            ))
        );
        assert_eq!(
            raw_os.events[0],
            egui::Event::PointerMoved(egui::pos2(120.0, 60.0))
        );
    }

    #[test]
    fn win32_hidden_msg_hook_blocks_raw_input_and_coalesces_wakeup_cleanly() {
        let root: isize = 0x1234;
        let other: isize = 0x5678;
        let wakeup_id: u32 = 0xC123;
        let paint_queued = AtomicBool::new(false);

        // 1. Before root HWND is recorded (`root == 0`), every message passes through
        assert_eq!(
            decide_win32_hidden_msg(WIN32_MSG_INPUT, 0, 0, true, false, wakeup_id, &paint_queued),
            Win32HiddenMsgDecision::PassThrough
        );

        // 2. While visible & not minimized (`root_suppressed == false`), WM_INPUT & Wakeup pass through
        assert_eq!(
            decide_win32_hidden_msg(
                WIN32_MSG_INPUT,
                root,
                root,
                false,
                false,
                wakeup_id,
                &paint_queued,
            ),
            Win32HiddenMsgDecision::PassThrough
        );
        assert_eq!(
            decide_win32_hidden_msg(
                wakeup_id,
                other,
                root,
                false,
                false,
                wakeup_id,
                &paint_queued,
            ),
            Win32HiddenMsgDecision::PassThrough
        );

        // 3. While suppressed with no detached update window, WM_INPUT is swallowed
        assert_eq!(
            decide_win32_hidden_msg(
                WIN32_MSG_INPUT,
                other,
                root,
                true,
                false,
                wakeup_id,
                &paint_queued,
            ),
            Win32HiddenMsgDecision::Swallow
        );
        // When detached update window IS open, WM_INPUT and Wakeup pass through untouched
        assert_eq!(
            decide_win32_hidden_msg(
                WIN32_MSG_INPUT,
                other,
                root,
                true,
                true,
                wakeup_id,
                &paint_queued,
            ),
            Win32HiddenMsgDecision::PassThrough
        );
        assert_eq!(
            decide_win32_hidden_msg(wakeup_id, other, root, true, true, wakeup_id, &paint_queued,),
            Win32HiddenMsgDecision::PassThrough
        );
        assert!(!paint_queued.load(Ordering::Acquire));

        // 4. Unregistered wakeup_id == 0 never triggers on WM_NULL (0)
        assert_eq!(
            decide_win32_hidden_msg(0, other, root, true, false, 0, &paint_queued),
            Win32HiddenMsgDecision::PassThrough
        );
        assert!(!paint_queued.load(Ordering::Acquire));

        // 5. While suppressed, Winit::WakeupMsg posts ONE coalesced WM_PAINT until root WM_PAINT arrives
        assert_eq!(
            decide_win32_hidden_msg(
                wakeup_id,
                other,
                root,
                true,
                false,
                wakeup_id,
                &paint_queued,
            ),
            Win32HiddenMsgDecision::PostCoalescedPaintAndPassThrough
        );
        assert!(paint_queued.load(Ordering::Acquire));
        assert_eq!(
            decide_win32_hidden_msg(
                wakeup_id,
                other,
                root,
                true,
                false,
                wakeup_id,
                &paint_queued,
            ),
            Win32HiddenMsgDecision::PassThrough
        );

        // WM_PAINT for a non-root HWND must NOT clear the root coalesce guard
        assert_eq!(
            decide_win32_hidden_msg(
                WIN32_MSG_PAINT,
                other,
                root,
                true,
                false,
                wakeup_id,
                &paint_queued,
            ),
            Win32HiddenMsgDecision::PassThrough
        );
        assert!(paint_queued.load(Ordering::Acquire));

        // WM_PAINT on root HWND clears the coalesce guard (even after root wakes up)
        assert_eq!(
            decide_win32_hidden_msg(
                WIN32_MSG_PAINT,
                root,
                root,
                false,
                false,
                wakeup_id,
                &paint_queued,
            ),
            Win32HiddenMsgDecision::PassThrough
        );
        assert!(!paint_queued.load(Ordering::Acquire));
        assert_eq!(
            decide_win32_hidden_msg(
                wakeup_id,
                other,
                root,
                true,
                false,
                wakeup_id,
                &paint_queued,
            ),
            Win32HiddenMsgDecision::PostCoalescedPaintAndPassThrough
        );
    }

    #[test]
    fn system_theme_cache_ignores_unknown_and_maps_windows_light_value() {
        assert_eq!(theme_from_apps_use_light(0), egui::Theme::Dark);
        assert_eq!(theme_from_apps_use_light(1), egui::Theme::Light);
        assert_eq!(theme_from_apps_use_light(2), egui::Theme::Light);

        let snap = cp_ui::tray::SharedUiSnapshot::default();
        let hib = Arc::new(AtomicBool::new(true));
        let waker = NativeWindowWaker::new(false, hib, snap, None);
        waker.cache_system_theme(Some(egui::Theme::Light));
        waker.cache_system_theme(None);
        assert_eq!(waker.current_system_theme(), Some(egui::Theme::Light));
    }
}
