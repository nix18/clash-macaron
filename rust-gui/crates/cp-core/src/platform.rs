use crate::dirs;
use anyhow::{Context, Result};
use cp_types::{AppConfig, ControledMihomoConfig, SysProxyConfig};
use std::path::Path;

fn default_platform_bypass() -> Vec<&'static str> {
    if cfg!(windows) {
        vec![
            "localhost",
            "127.*",
            "10.*",
            "172.16.*",
            "172.17.*",
            "172.18.*",
            "172.19.*",
            "172.20.*",
            "172.21.*",
            "172.22.*",
            "172.23.*",
            "172.24.*",
            "172.25.*",
            "172.26.*",
            "172.27.*",
            "172.28.*",
            "172.29.*",
            "172.30.*",
            "172.31.*",
            "192.168.*",
            "<local>",
        ]
    } else if cfg!(target_os = "macos") {
        vec![
            "127.0.0.1",
            "192.168.0.0/16",
            "10.0.0.0/8",
            "172.16.0.0/12",
            "localhost",
            "*.local",
            "<local>",
        ]
    } else {
        vec![
            "localhost",
            "127.0.0.1",
            "192.168.0.0/16",
            "10.0.0.0/8",
            "172.16.0.0/12",
            "::1",
        ]
    }
}

/// Formats system proxy bypass entries according to OS convention (`;` on Windows, `,` on Unix).
pub fn format_sysproxy_bypass(bypass: &[String]) -> String {
    let sep = if cfg!(windows) { ";" } else { "," };
    let cleaned: Vec<&str> = bypass
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        default_platform_bypass().join(sep)
    } else {
        cleaned.join(sep)
    }
}

/// Resolves the active HTTP-capable local listener port suitable for OS system proxy configuration.
/// Prefers `mixed_port` (HTTP + SOCKS), falls back to `port` (HTTP), or returns `None` when only
/// SOCKS/transparent listeners are enabled (`sysproxy` configures OS HTTP/HTTPS proxy endpoints).
pub const fn effective_system_proxy_port(cfg: &ControledMihomoConfig) -> Option<u16> {
    if cfg.mixed_port > 0 {
        Some(cfg.mixed_port)
    } else if cfg.port > 0 {
        Some(cfg.port)
    } else {
        None
    }
}

/// Applies OS-level HTTP/HTTPS/SOCKS system proxy via `sysproxy::Sysproxy`.
pub fn apply_system_proxy(
    enable: bool,
    proxy_port: u16,
    sys_proxy_cfg: &SysProxyConfig,
) -> Result<()> {
    if !sysproxy::Sysproxy::is_support() {
        anyhow::bail!("当前操作系统环境不支持自动配置系统代理");
    }
    if enable && proxy_port == 0 {
        anyhow::bail!("未启用 Mixed 混合端口或 HTTP 端口，无法开启系统代理");
    }

    let effective_port = if proxy_port > 0 { proxy_port } else { 7890 };
    let host = sys_proxy_cfg.resolved_host().to_string();
    let bypass = format_sysproxy_bypass(&sys_proxy_cfg.bypass);

    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    {
        let proxy = sysproxy::Sysproxy {
            enable,
            host: host.clone(),
            port: effective_port,
            bypass,
        };
        proxy.set_system_proxy().with_context(|| {
            format!("调用系统代理接口失败 (enable={enable}, host={host}, port={effective_port})")
        })?;
        Ok(())
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (enable, host, effective_port, bypass);
        anyhow::bail!("当前平台未启用 sysproxy 支持")
    }
}

/// Toggles OS system proxy and persists the updated `sysProxy.enable` state back to `config.yaml`.
pub fn set_system_proxy_and_persist(
    data_dir: &Path,
    app_cfg: &mut AppConfig,
    mixed_port: u16,
    enable: bool,
) -> Result<()> {
    apply_system_proxy(enable, mixed_port, &app_cfg.sys_proxy)?;
    app_cfg.sys_proxy.enable = enable;
    dirs::save_app_config(data_dir, app_cfg)?;
    Ok(())
}

/// Parses Linux `/proc/self/statm` text (`size resident shared ...`) into resident memory bytes.
pub fn parse_linux_statm_rss_bytes(statm_raw: &str, page_size: u64) -> Option<u64> {
    let mut parts = statm_raw.split_whitespace();
    let _total_pages = parts.next()?;
    let resident_pages: u64 = parts.next()?.parse().ok()?;
    let effective_page_size = if page_size == 0 { 4096 } else { page_size };
    Some(resident_pages.saturating_mul(effective_page_size))
}

#[cfg(target_os = "linux")]
fn linux_page_size_bytes() -> u64 {
    // SAFETY: `sysconf(_SC_PAGESIZE)` is a thread-safe POSIX query with no pointer arguments.
    let raw = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if raw <= 0 {
        4096
    } else {
        raw as u64
    }
}

/// Samples current GUI process resident memory (WorkingSetSize on Windows, `/proc/self/statm` on Linux).
pub fn current_process_rss_bytes() -> u64 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        // SAFETY: `counters` is zero-initialized with `cb` set to its exact struct size,
        // and `GetCurrentProcess()` returns a pseudo-handle valid for the lifetime of the process.
        unsafe {
            let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            let ok = GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut counters as *mut PROCESS_MEMORY_COUNTERS,
                counters.cb,
            );
            if ok != 0 {
                counters.WorkingSetSize as u64
            } else {
                0
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        if let Ok(statm) = std::fs::read_to_string("/proc/self/statm") {
            let page_size = linux_page_size_bytes();
            if let Some(rss) = parse_linux_statm_rss_bytes(&statm, page_size) {
                return rss;
            }
        }
        0
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let pid = std::process::id().to_string();
        if let Ok(out) = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &pid])
            .output()
        {
            if out.status.success() {
                if let Ok(text) = std::str::from_utf8(&out.stdout) {
                    if let Ok(kb) = text.trim().parse::<u64>() {
                        return kb.saturating_mul(1024);
                    }
                }
            }
        }
        0
    }
}

/// Checks whether the current process is running with Administrator (Windows) or root (`geteuid() == 0`, Unix) privileges.
pub fn is_process_elevated() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::Security::{
            GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
        };
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

        // SAFETY: Queries `TokenElevation` on the current process token and closes the handle before returning.
        unsafe {
            let mut token: HANDLE = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return false;
            }
            let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
            let mut ret_len: u32 = 0;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                (&mut elevation as *mut TOKEN_ELEVATION).cast(),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret_len,
            );
            CloseHandle(token);
            ok != 0 && elevation.TokenIsElevated != 0
        }
    }

    #[cfg(unix)]
    {
        // SAFETY: `geteuid` is a thread-safe POSIX syscall wrapper with no memory arguments.
        unsafe { libc::geteuid() == 0 }
    }

    #[cfg(not(any(windows, unix)))]
    {
        false
    }
}

#[cfg(windows)]
fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            out.push_str(&"\\".repeat(backslashes * 2 + 1));
            out.push('"');
            backslashes = 0;
        } else {
            if backslashes > 0 {
                out.push_str(&"\\".repeat(backslashes));
                backslashes = 0;
            }
            out.push(ch);
        }
    }
    if backslashes > 0 {
        out.push_str(&"\\".repeat(backslashes * 2));
    }
    out.push('"');
    out
}

/// Grants `cap_net_admin,cap_net_bind_service=+ep` to the Mihomo core binary via `pkexec setcap` on Linux
/// so TUN mode works without running the GUI as root (preserving `$DISPLAY` and `$XDG_CONFIG_HOME`).
pub fn grant_linux_core_capabilities(core_bin: &Path) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let resolved_bin =
            std::fs::canonicalize(core_bin).unwrap_or_else(|_| core_bin.to_path_buf());
        if !resolved_bin.is_file() {
            anyhow::bail!(
                "未找到需要授权的 Mihomo 内核文件: {}",
                resolved_bin.display()
            );
        }

        let setcap_prog = if std::env::var_os("PATH").is_some_and(|paths| {
            std::env::split_paths(&paths).any(|dir| dir.join("setcap").is_file())
        }) {
            "setcap"
        } else if Path::new("/usr/sbin/setcap").is_file() {
            "/usr/sbin/setcap"
        } else if Path::new("/sbin/setcap").is_file() {
            "/sbin/setcap"
        } else {
            "setcap"
        };

        let output = std::process::Command::new("pkexec")
            .arg(setcap_prog)
            .arg("cap_net_admin,cap_net_bind_service=+ep")
            .arg(&resolved_bin)
            .output()
            .context(
                "调用 pkexec setcap 请求内核网络权限失败（请确认已安装 polkit 与 libcap2-bin）",
            )?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr.trim();
            if detail.is_empty() {
                anyhow::bail!(
                    "pkexec setcap 授权未通过或已被取消 (status={})",
                    output.status
                );
            } else {
                anyhow::bail!(
                    "pkexec setcap 授权失败 (status={}): {}",
                    output.status,
                    detail
                );
            }
        }
        Ok(())
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = core_bin;
        anyhow::bail!("当前平台不支持 Linux setcap 内核能力授权")
    }
}

/// Relaunches the current executable with administrative privileges (`ShellExecuteW` `"runas"` on Windows).
pub fn restart_as_admin() -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let exe_path = std::env::current_exe().context("无法定位当前可执行文件路径")?;
        let cwd = std::env::current_dir()
            .unwrap_or_else(|_| exe_path.parent().map(Path::to_path_buf).unwrap_or_default());

        let mut relaunch_args: Vec<String> = std::env::args()
            .skip(1)
            .filter(|a| {
                let lower = a.trim().to_ascii_lowercase();
                !lower.starts_with("clash:") && !lower.starts_with("mihomo:")
            })
            .collect();
        if !relaunch_args.iter().any(|a| a == "--replace-running") {
            relaunch_args.push("--replace-running".to_string());
        }
        let joined_args: String = relaunch_args
            .iter()
            .map(|a| quote_windows_arg(a))
            .collect::<Vec<_>>()
            .join(" ");

        let to_wide = |s: &std::ffi::OsStr| -> Vec<u16> {
            s.encode_wide().chain(std::iter::once(0)).collect()
        };

        let verb_w = to_wide(std::ffi::OsStr::new("runas"));
        let file_w = to_wide(exe_path.as_os_str());
        let params_w = to_wide(std::ffi::OsStr::new(&joined_args));
        let dir_w = to_wide(cwd.as_os_str());

        let params_ptr = if joined_args.is_empty() {
            std::ptr::null()
        } else {
            params_w.as_ptr()
        };

        // SAFETY: All wide string buffers are null-terminated and live across the synchronous `ShellExecuteW` call.
        let hinst = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb_w.as_ptr(),
                file_w.as_ptr(),
                params_ptr,
                dir_w.as_ptr(),
                SW_SHOWNORMAL,
            )
        };

        let code = hinst as isize;
        if code <= 32 {
            anyhow::bail!("请求管理员提权失败或已被用户取消 (ShellExecuteW code={code})");
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        let exe_path = std::env::current_exe().context("无法定位当前可执行文件路径")?;
        let escaped_exe = exe_path.to_string_lossy().replace('\'', "'\\''");
        let mut relaunch_args: Vec<String> = std::env::args()
            .skip(1)
            .filter(|a| {
                let lower = a.trim().to_ascii_lowercase();
                !lower.starts_with("clash:") && !lower.starts_with("mihomo:")
            })
            .collect();
        if !relaunch_args.iter().any(|a| a == "--replace-running") {
            relaunch_args.push("--replace-running".to_string());
        }
        let escaped_args = relaunch_args
            .into_iter()
            .map(|a| format!("'{}'", a.replace('\'', "'\\''")))
            .collect::<Vec<_>>()
            .join(" ");
        let script = format!(
            "do shell script \"'{}' {} >/dev/null 2>&1 &\" with administrator privileges",
            escaped_exe, escaped_args
        );
        let status = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", &script])
            .status()
            .context("调用 osascript 请求管理员权限失败")?;
        if !status.success() {
            anyhow::bail!("管理员授权已被取消或执行失败");
        }
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let exe_path = std::env::current_exe().context("无法定位当前可执行文件路径")?;
        let mut cmd = std::process::Command::new("pkexec");
        cmd.arg(&exe_path);
        for arg in std::env::args_os().skip(1) {
            cmd.arg(arg);
        }
        cmd.spawn()
            .context("调用 pkexec 提权启动失败，请使用 sudo 启动程序")?;
        Ok(())
    }

    #[cfg(not(any(windows, unix)))]
    {
        anyhow::bail!("当前平台不支持自动提权重启")
    }
}
