#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

use anyhow::{anyhow, Context, Result};
use cp_types::{CoreCommand, WindowController, WindowSavedState};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicU8, Ordering};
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

fn compute_initial_window_visible(
    force_silent: bool,
    replace_running: bool,
    silent_start: bool,
    disable_tray: bool,
) -> bool {
    !force_silent && (replace_running || !silent_start || disable_tray)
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
    ui_hibernating: &AtomicBool,
    expected_gen: u64,
) -> bool {
    trim_generation.load(Ordering::Acquire) == expected_gen
        && ui_hibernating.load(Ordering::Acquire)
}

async fn run_delayed_trim_sequence<F: FnMut() + Send>(
    trim_generation: Arc<AtomicU64>,
    ui_hibernating: Arc<AtomicBool>,
    expected_gen: u64,
    first_delay: Duration,
    second_delay: Duration,
    mut trim_fn: F,
) {
    tokio::time::sleep(first_delay).await;
    if !should_execute_delayed_trim(&trim_generation, &ui_hibernating, expected_gen) {
        return;
    }
    trim_fn();

    tokio::time::sleep(second_delay).await;
    if !should_execute_delayed_trim(&trim_generation, &ui_hibernating, expected_gen) {
        return;
    }
    trim_fn();
}

#[cfg(windows)]
fn apply_win11_rounded_corners(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }

    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::LibraryLoader::{
        GetModuleHandleW, GetProcAddress, LoadLibraryW,
    };

    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWCP_ROUND: u32 = 2;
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
        let preference = DWMWCP_ROUND;
        // SAFETY: `hwnd_raw` is the live Win32 main window handle; `preference` is a 4-byte `u32`
        // (`DWMWCP_ROUND = 2`) matching `DWMWA_WINDOW_CORNER_PREFERENCE` (`33`). Errors on
        // Windows 10 or older are silently ignored.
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

#[cfg(target_os = "macos")]
mod macos_native {
    use super::WindowController;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::ffi::{c_char, c_int, c_void, CStr};
    use std::ptr;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicPtr, Ordering};
    use std::sync::{Arc, OnceLock};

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

    type MsgSend0 = unsafe extern "C" fn(*mut c_void, *const c_void) -> *mut c_void;
    type MsgSend1Ptr = unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void);
    type MsgSend1Isize = unsafe extern "C" fn(*mut c_void, *const c_void, isize) -> ObjcBool;
    type MsgSend1Bool = unsafe extern "C" fn(*mut c_void, *const c_void, ObjcBool);
    type MsgSendVoid = unsafe extern "C" fn(*mut c_void, *const c_void);
    type ReopenImp =
        unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void, ObjcBool) -> ObjcBool;

    #[cfg(target_arch = "aarch64")]
    const REOPEN_METHOD_TYPES: &CStr = c"B@:@B";
    #[cfg(not(target_arch = "aarch64"))]
    const REOPEN_METHOD_TYPES: &CStr = c"c@:@c";

    static DOCK_REOPEN_WAKER: OnceLock<Arc<dyn WindowController>> = OnceLock::new();
    static MAIN_NS_WINDOW: AtomicIsize = AtomicIsize::new(0);
    static ORIG_REOPEN_IMP: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
    static HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);

    #[repr(C)]
    struct DispatchObject {
        _private: [u8; 0],
    }

    #[link(name = "objc", kind = "dylib")]
    extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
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

    extern "C" fn handle_reopen_trampoline(
        this: *mut c_void,
        cmd: *const c_void,
        sender: *mut c_void,
        has_visible_windows: ObjcBool,
    ) -> ObjcBool {
        if let Some(waker) = DOCK_REOPEN_WAKER.get() {
            if objc_bool_is_false(has_visible_windows) || !waker.is_visible() {
                waker.show_and_focus();
            }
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

    /// Hooks `applicationShouldHandleReopen:hasVisibleWindows:` on `winit`'s live
    /// `NSApplication` delegate so clicking the Dock icon or launching the app bundle from
    /// Finder/Spotlight restores the hidden main window.
    pub(super) fn install_dock_reopen_hook(waker: Arc<dyn WindowController>) {
        if HOOK_INSTALLED.load(Ordering::Acquire) {
            return;
        }
        let _ = DOCK_REOPEN_WAKER.set(waker);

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

            // Refresh AppKit's cached delegate selector conformance flags so `NSApplication`
            // immediately dispatches Dock reopen clicks to the newly registered method.
            let msg_send_1_ptr =
                std::mem::transmute::<*const (), MsgSend1Ptr>(objc_msgSend as *const ());
            let sel_set_delegate = sel_registerName(c"setDelegate:".as_ptr());
            msg_send_1_ptr(ns_app, sel_set_delegate, ptr::null_mut());
            msg_send_1_ptr(ns_app, sel_set_delegate, delegate);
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
}

/// Thread-safe native OS window & clipboard bridge solving Win32 hidden-window `WM_PAINT`
/// wake deadlocks, close-from-tray hangs, working-set hibernation, and cross-thread clipboard copy.
struct NativeWindowWaker {
    hwnd_raw: AtomicIsize,
    egui_ctx: Mutex<Option<egui::Context>>,
    visible_flag: AtomicBool,
    main_window_hidden: AtomicBool,
    last_show_ms: AtomicU64,
    ui_hibernating: Arc<AtomicBool>,
    trim_generation: Arc<AtomicU64>,
    cached_system_theme: AtomicU8,
    #[cfg(not(any(windows, target_os = "linux")))]
    tray_sync_pending: AtomicBool,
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
            hwnd_raw: AtomicIsize::new(0),
            egui_ctx: Mutex::new(None),
            visible_flag: AtomicBool::new(initial_visible),
            main_window_hidden: AtomicBool::new(!initial_visible),
            last_show_ms: AtomicU64::new(if initial_visible { now_unix_ms() } else { 0 }),
            ui_hibernating,
            trim_generation: Arc::new(AtomicU64::new(0)),
            cached_system_theme: AtomicU8::new(0),
            #[cfg(not(any(windows, target_os = "linux")))]
            tray_sync_pending: AtomicBool::new(false),
            rt_handle,
            snapshot,
        }
    }

    fn is_main_window_hidden(&self) -> bool {
        self.main_window_hidden.load(Ordering::Acquire)
    }

    #[cfg(not(any(windows, target_os = "linux")))]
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
        self.cache_system_theme(ctx.system_theme());
        #[cfg(not(any(windows, target_os = "linux")))]
        self.tray_sync_pending.store(false, Ordering::Release);
        if let Ok(mut guard) = self.egui_ctx.lock() {
            *guard = Some(ctx);
        }
    }

    fn clear_egui_ctx(&self) {
        if let Ok(mut guard) = self.egui_ctx.lock() {
            *guard = None;
        }
    }

    fn cache_system_theme(&self, theme: Option<egui::Theme>) {
        let encoded = match theme {
            Some(egui::Theme::Light) => 1,
            Some(egui::Theme::Dark) => 2,
            None => 0,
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
            self.cache_system_theme(live);
            return live;
        }
        match self.cached_system_theme.load(Ordering::Acquire) {
            1 => Some(egui::Theme::Light),
            2 => Some(egui::Theme::Dark),
            _ => None,
        }
    }

    fn schedule_delayed_trim(&self, expected_gen: u64) {
        let trim_gen = Arc::clone(&self.trim_generation);
        let hibernating = Arc::clone(&self.ui_hibernating);

        let rt = self
            .rt_handle
            .clone()
            .or_else(|| tokio::runtime::Handle::try_current().ok());

        if let Some(handle) = rt {
            handle.spawn(run_delayed_trim_sequence(
                trim_gen,
                hibernating,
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
                    if !should_execute_delayed_trim(&trim_gen, &hibernating, expected_gen) {
                        return;
                    }
                    cp_core::platform::trim_current_process_working_set();

                    std::thread::sleep(Duration::from_millis(DELAYED_TRIM_SECOND_DELTA_MS));
                    if !should_execute_delayed_trim(&trim_gen, &hibernating, expected_gen) {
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
        #[cfg(not(any(windows, target_os = "linux")))]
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
        {
            if macos_native::has_main_ns_window() || macos_native::is_hook_installed() {
                macos_native::activate_and_raise_window();
            }
        }

        if let Ok(guard) = self.egui_ctx.lock() {
            if let Some(ctx) = guard.as_ref() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                ctx.request_repaint();
            }
        }
    }

    fn hide_to_tray(&self, trim_working_set: bool) {
        self.visible_flag.store(false, Ordering::Release);
        self.main_window_hidden.store(true, Ordering::Release);
        self.last_show_ms.store(0, Ordering::Release);
        let should_hibernate = {
            let mut w = self.snapshot.write();
            w.show_window_requested = false;
            w.open_command_palette_requested = false;
            w.hide_window_requested = true;
            cfg!(windows) || !w.app_config.show_floating_window
        };
        self.ui_hibernating
            .store(should_hibernate, Ordering::Release);
        let trim_gen = self.trim_generation.fetch_add(1, Ordering::AcqRel) + 1;

        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                let hwnd = raw as windows_sys::Win32::Foundation::HWND;
                // SAFETY: Asynchronously clears `WS_VISIBLE` (`SW_HIDE`) without re-entrant WndProc recursion.
                unsafe {
                    use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindowAsync, SW_HIDE};
                    let _ = ShowWindowAsync(hwnd, SW_HIDE);
                }
            }
        }

        #[cfg(not(windows))]
        let _ = &self.hwnd_raw;

        if let Ok(guard) = self.egui_ctx.lock() {
            if let Some(ctx) = guard.as_ref() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                ctx.request_repaint();
            }
        }

        if trim_working_set {
            self.schedule_delayed_trim(trim_gen);
        }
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
        true
    }

    fn request_repaint(&self) {
        let (should_force_wake, needs_fallback_pill) = {
            let s = self.snapshot.read();
            (
                s.show_window_requested || s.open_command_palette_requested || s.quit_requested,
                !cfg!(windows) && s.app_config.show_floating_window,
            )
        };
        if should_force_wake {
            self.ui_hibernating.store(false, Ordering::Release);
            self.trim_generation.fetch_add(1, Ordering::AcqRel);
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        let tray_sync_wake = self.ui_hibernating.load(Ordering::Acquire)
            && !self.tray_sync_pending.swap(true, Ordering::AcqRel);
        #[cfg(any(windows, target_os = "linux"))]
        let tray_sync_wake = false;

        if should_force_wake
            || needs_fallback_pill
            || tray_sync_wake
            || !self.ui_hibernating.load(Ordering::Acquire)
        {
            if let Ok(guard) = self.egui_ctx.lock() {
                if let Some(ctx) = guard.as_ref() {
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
}

#[cfg(any(windows, target_os = "linux"))]
type ShellTraySlot = Arc<Mutex<Option<cp_ui::tray::SystemTrayController>>>;
#[cfg(not(any(windows, target_os = "linux")))]
type ShellTraySlot = Option<cp_ui::tray::SystemTrayController>;

/// Lightweight root `eframe::App` shell bridging `ClashPartyNativeApp`, `SystemTrayController`,
/// `FloatingCapsuleController`, window geometry persistence, and clean `CoreCommand::Shutdown` dispatch.
struct ClashPartyAppShell {
    inner: cp_ui::ClashPartyNativeApp,
    core: cp_core::CoreHandle,
    tray: ShellTraySlot,
    floating_capsule: cp_ui::floating_pill::FloatingCapsuleController,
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
                    // Filter out off-screen Win32 minimized coordinates (-32000, -32000)
                    if x > -16_000.0 && y > -16_000.0 {
                        self.last_window_state.x = Some(x as i32);
                        self.last_window_state.y = Some(y as i32);
                    }
                }
            }
        });
    }

    fn drop_tray(&mut self) {
        #[cfg(any(windows, target_os = "linux"))]
        if let Ok(mut guard) = self.tray.lock() {
            *guard = None;
        }
        #[cfg(not(any(windows, target_os = "linux")))]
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

        // Hide floating capsule and remove OS tray icon promptly
        self.floating_capsule.sync(false, true);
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

impl eframe::App for ClashPartyAppShell {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        eframe::App::update(&mut self.inner, ctx, frame);

        let is_hibernating = self.ui_hibernating.load(Ordering::Acquire);
        if !is_hibernating && !self.win_waker.is_main_window_hidden() {
            self.capture_viewport_geometry(ctx);
        }

        #[cfg(not(any(windows, target_os = "linux")))]
        self.win_waker.clear_tray_sync_pending();

        let (quit_requested, show_floating, theme_mode, wake_pending, release_on_close) = {
            let snap = self.core.snapshot.read();
            #[cfg(any(windows, target_os = "linux"))]
            if let Ok(mut guard) = self.tray.lock() {
                if let Some(tray) = guard.as_mut() {
                    if is_hibernating {
                        tray.notify_background_sync();
                    } else {
                        tray.sync_from_snapshot(&snap);
                    }
                }
            }
            #[cfg(not(any(windows, target_os = "linux")))]
            if let Some(tray) = self.tray.as_mut() {
                tray.sync_from_snapshot(&snap);
            }

            (
                snap.quit_requested,
                snap.app_config.show_floating_window,
                snap.app_config.app_theme,
                snap.show_window_requested || snap.open_command_palette_requested,
                snap.app_config.release_window_on_close,
            )
        };

        let is_dark = cp_ui::theme::resolve_is_dark(theme_mode, ctx.system_theme());
        self.floating_capsule.sync(show_floating, is_dark);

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
            wake: !cli.force_silent,
            deep_link: cli.deep_link_subscription.clone(),
            replace_running: cli.replace_running,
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
        allow_external_attach: true,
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
    let force_silent = cli.force_silent;
    let initial_visible = compute_initial_window_visible(
        force_silent,
        cli.replace_running,
        app_cfg.silent_start,
        disable_tray,
    );
    let initial_hibernating = !initial_visible && (cfg!(windows) || !app_cfg.show_floating_window);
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

    #[cfg(any(windows, target_os = "linux"))]
    let shared_tray_slot: ShellTraySlot = Arc::new(Mutex::new(None));

    // Unified background state synchronizer: drives floating capsule, dedicated tray threads,
    // and main window wakeup/close even while `eframe::App::update` is completely hibernated.
    let background_sync: Arc<dyn Fn() + Send + Sync> = {
        let snap_ref = Arc::clone(&core.snapshot);
        let waker_ref = Arc::clone(&win_waker);
        let hibernating_ref = Arc::clone(&ui_hibernating);
        let capsule_ref = floating_capsule.clone();
        #[cfg(any(windows, target_os = "linux"))]
        let tray_slot_ref = Arc::clone(&shared_tray_slot);

        Arc::new(move || {
            let (show_req, palette_req, quit_req, show_floating, theme_mode) = {
                let s = snap_ref.read();
                (
                    s.show_window_requested,
                    s.open_command_palette_requested,
                    s.quit_requested,
                    s.app_config.show_floating_window,
                    s.app_config.app_theme,
                )
            };

            let is_dark =
                cp_ui::theme::resolve_is_dark(theme_mode, waker_ref.current_system_theme());
            let mut cap = capsule_ref.clone();
            cap.sync(show_floating, is_dark);

            #[cfg(any(windows, target_os = "linux"))]
            if let Ok(guard) = tray_slot_ref.lock() {
                if let Some(tray) = guard.as_ref() {
                    tray.notify_background_sync();
                }
            }

            if quit_req {
                waker_ref.request_close();
            } else if show_req || palette_req {
                waker_ref.show_and_focus();
            } else if !hibernating_ref.load(Ordering::Acquire)
                || !cfg!(any(windows, target_os = "linux"))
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
            let quit_req = snap_ref.read().quit_requested;
            if quit_req {
                waker_ref.request_close();
            } else {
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
    // (such as toggling floating capsule from tray while core is offline/idle) sync promptly
    // without touching egui pages, cloning UiSnapshot, or waking tray threads when idle.
    {
        let bg_watchdog = Arc::clone(&background_sync);
        let hib_watchdog = Arc::clone(&ui_hibernating);
        let snap_watchdog = Arc::clone(&core.snapshot);
        let mut done_rx = core.shutdown_done_rx.clone();
        let initial_watchdog_state = (app_cfg.show_floating_window, app_cfg.app_theme);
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
                        let (show_req, palette_req, quit_req, show_floating, theme_mode) = {
                            let s = snap_watchdog.read();
                            (
                                s.show_window_requested,
                                s.open_command_palette_requested,
                                s.quit_requested,
                                s.app_config.show_floating_window,
                                s.app_config.app_theme,
                            )
                        };
                        let cur_state = (show_floating, theme_mode);
                        let state_changed = cur_state != last_state;
                        last_state = cur_state;
                        if show_req || palette_req || quit_req || state_changed {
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

    let init_width = (saved_win.width.max(840)) as f32;
    let init_height = (saved_win.height.max(560)) as f32;

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(format!("Clash Macaron v{DISPLAY_VERSION}"))
        .with_app_id("clash-macaron")
        .with_decorations(app_cfg.use_window_frame)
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
    let waker_for_creator = Arc::clone(&win_waker);
    let win_ctrl_for_creator = Arc::clone(&win_ctrl_dyn);
    let hibernating_for_creator = Arc::clone(&ui_hibernating);
    let mut capsule_for_creator = floating_capsule;
    #[cfg(any(windows, target_os = "linux"))]
    let tray_slot_for_creator = Arc::clone(&shared_tray_slot);

    let run_res = eframe::run_native(
        "Clash Macaron",
        native_options,
        Box::new(move |cc| {
            let hwnd = cp_ui::floating_pill::extract_win32_hwnd(cc);
            waker_for_creator.set_hwnd(hwnd);
            #[cfg(target_os = "macos")]
            {
                let ns_window = macos_native::extract_macos_ns_window(cc);
                waker_for_creator.set_macos_ns_window(ns_window);
                macos_native::install_dock_reopen_hook(Arc::clone(&win_ctrl_for_creator));
            }
            waker_for_creator.set_egui_ctx(cc.egui_ctx.clone());

            let mut initial_hidden = !initial_visible;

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

            let tray_available = tray_opt.is_some();
            if !tray_available && initial_hidden {
                initial_hidden = false;
                hibernating_for_creator.store(false, Ordering::Release);
                win_ctrl_for_creator.show_and_focus();
            }

            let (init_floating, init_theme, init_release_on_close) = {
                let s = core.snapshot.read();
                (
                    s.app_config.show_floating_window,
                    s.app_config.app_theme,
                    s.app_config.release_window_on_close,
                )
            };
            let init_dark = cp_ui::theme::resolve_is_dark(init_theme, cc.egui_ctx.system_theme());
            capsule_for_creator.sync(init_floating, init_dark);

            #[cfg(any(windows, target_os = "linux"))]
            let shell_tray = {
                if let Ok(mut guard) = tray_slot_for_creator.lock() {
                    *guard = tray_opt;
                }
                tray_slot_for_creator
            };
            #[cfg(not(any(windows, target_os = "linux")))]
            let shell_tray = tray_opt;

            let inner = cp_ui::ClashPartyNativeApp::new(
                cc,
                core.snapshot.clone(),
                core.cmd_tx.clone(),
                data_dir.clone(),
                tray_available,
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
                hibernating_for_creator.store(cfg!(windows) || !init_floating, Ordering::Release);
                win_ctrl_for_creator.hide_to_tray(init_release_on_close);
            }

            Ok(Box::new(ClashPartyAppShell {
                inner,
                core,
                tray: shell_tray,
                floating_capsule: capsule_for_creator,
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

    #[cfg(target_os = "macos")]
    win_waker.clear_macos_ns_window();
    win_waker.clear_egui_ctx();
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
            &hib,
            gen1
        ));

        // 1. Genuinely drive the async 2-pass delayed trim while hibernating -> 2 passes execute
        let executed_passes = Arc::new(AtomicUsize::new(0));
        rt.block_on({
            let passes = Arc::clone(&executed_passes);
            let trim_gen = Arc::clone(&waker.trim_generation);
            let hib_ref = Arc::clone(&hib);
            async move {
                run_delayed_trim_sequence(
                    trim_gen,
                    hib_ref,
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
            "delayed trim sequence must execute both trim passes while hibernating"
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
            let hib_ref = Arc::clone(&hib);
            async move {
                let handle = tokio::spawn(run_delayed_trim_sequence(
                    trim_gen,
                    hib_ref,
                    gen2,
                    Duration::from_millis(20),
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
            &hib,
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
            let hib_ref = Arc::clone(&hib);
            async move {
                run_delayed_trim_sequence(
                    trim_gen,
                    hib_ref,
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
            &hib,
            gen1
        ));
        assert!(should_execute_delayed_trim(
            &waker.trim_generation,
            &hib,
            gen_rehide
        ));

        waker.request_close();
        assert!(!hib.load(Ordering::Acquire));
        assert!(!should_execute_delayed_trim(
            &waker.trim_generation,
            &hib,
            gen_rehide
        ));
    }

    #[test]
    fn main_window_hidden_tracks_silent_start_independently_of_floating_pill() {
        let snap = cp_ui::tray::SharedUiSnapshot::default();
        snap.write().app_config.show_floating_window = true;
        let hib = Arc::new(AtomicBool::new(cfg!(windows)));
        let waker = NativeWindowWaker::new(false, Arc::clone(&hib), Arc::clone(&snap), None);

        assert!(waker.is_main_window_hidden());

        waker.hide_to_tray(false);
        assert!(waker.is_main_window_hidden());
        assert_eq!(hib.load(Ordering::Acquire), cfg!(windows));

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
}
