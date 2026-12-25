use crate::dirs;
use anyhow::{Context, Result};
use cp_types::{AppConfig, ControledMihomoConfig, SysProxyConfig};
use parking_lot::Mutex;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub(crate) struct ActivePacServer {
    local_addr: SocketAddr,
    stop_flag: Arc<AtomicBool>,
    join_handle: Option<std::thread::JoinHandle<()>>,
}

impl ActivePacServer {
    pub(crate) fn port(&self) -> u16 {
        self.local_addr.port()
    }

    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        let wake_ip = match self.local_addr.ip() {
            IpAddr::V4(v4) if v4.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(v6) if v6.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
            other => other,
        };
        let wake_addr = SocketAddr::new(wake_ip, self.local_addr.port());
        let _ = TcpStream::connect_timeout(&wake_addr, Duration::from_millis(50));
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ActivePacServer {
    fn drop(&mut self) {
        self.stop();
    }
}

static ACTIVE_PAC_SERVER: Mutex<Option<ActivePacServer>> = Mutex::new(None);

/// Drops the `ACTIVE_PAC_SERVER` mutex guard *before* running `ActivePacServer::drop()` (`handle.join()`).
fn take_and_stop_active_pac_server() {
    let prev = ACTIVE_PAC_SERVER.lock().take();
    drop(prev);
}

/// Returns `true` if this GUI process currently owns an active embedded PAC HTTP server.
pub fn has_owned_pac_server() -> bool {
    ACTIVE_PAC_SERVER.lock().is_some()
}

/// Stops any embedded PAC HTTP listener socket owned by this GUI process without modifying OS proxy state.
pub fn stop_owned_pac_server_only() {
    take_and_stop_active_pac_server();
}

/// Cleans up or hands off GUI-owned PAC auto-proxy settings when exiting an attached-core session.
/// Because the embedded PAC HTTP server terminates with this GUI process even though the external
/// Mihomo core stays alive, we transition OS routing to manual proxy against the surviving core's
/// active HTTP/Mixed port (matching Electron's `switchPacSysProxyToManual`), or disable auto-proxy
/// if no HTTP/Mixed listener is active. No-op when this GUI did not start a PAC server.
pub fn cleanup_owned_pac_on_attached_exit(
    active_port: Option<u16>,
    sys_proxy_cfg: &SysProxyConfig,
) -> Result<bool> {
    let Some(pac_server) = ACTIVE_PAC_SERVER.lock().take() else {
        return Ok(false);
    };
    drop(pac_server);

    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    {
        let _ = set_os_auto_proxy(false, "");
        if let Some(port) = active_port.filter(|&p| p > 0) {
            if sysproxy::Sysproxy::is_support() {
                let mut manual_cfg = sys_proxy_cfg.clone();
                manual_cfg.mode = "manual".to_string();
                apply_system_proxy(true, port, &manual_cfg)?;
            }
        }
        Ok(true)
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (active_port, sys_proxy_cfg);
        Ok(true)
    }
}

pub(crate) fn start_pac_http_server(bind_host: &str, script: String) -> Result<ActivePacServer> {
    let listener = (10_000u16..=10_064)
        .find_map(|candidate_port| TcpListener::bind((bind_host, candidate_port)).ok())
        .or_else(|| TcpListener::bind((bind_host, 0)).ok())
        .with_context(|| format!("无法在 {bind_host} 上绑定本地 PAC 服务端口"))?;
    listener
        .set_nonblocking(true)
        .context("设置本地 PAC 服务为非阻塞监听失败")?;

    let local_addr = listener
        .local_addr()
        .context("读取本地 PAC 服务监听地址失败")?;
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_for_thread = Arc::clone(&stop_flag);
    let response_bytes = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n{}",
        script.len(),
        script
    )
    .into_bytes();

    let join_handle = std::thread::Builder::new()
        .name("cp-pac-server".to_string())
        .spawn(move || loop {
            if stop_for_thread.load(Ordering::Acquire) {
                break;
            }
            match listener.accept() {
                Ok((mut stream, _)) => {
                    if stop_for_thread.load(Ordering::Acquire) {
                        break;
                    }
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                    let mut req_buf = [0u8; 2048];
                    let _ = stream.read(&mut req_buf);
                    let _ = stream.write_all(&response_bytes);
                    let _ = stream.flush();
                }
                Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(ref err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    if stop_for_thread.load(Ordering::Acquire) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        })
        .context("启动本地 PAC HTTP 服务线程失败")?;

    Ok(ActivePacServer {
        local_addr,
        stop_flag,
        join_handle: Some(join_handle),
    })
}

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

/// Configures OS-level PAC Auto-Proxy URL (`WinINet` per-connection options on Windows,
/// `networksetup` on macOS, and `gsettings` / `kwriteconfig` on Linux).
fn set_os_auto_proxy(enable: bool, pac_url: &str) -> Result<()> {
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        use std::mem::size_of;
        use std::os::windows::ffi::OsStrExt;
        use std::ptr::null_mut;

        const INTERNET_OPTION_REFRESH: u32 = 37;
        const INTERNET_OPTION_SETTINGS_CHANGED: u32 = 39;
        const INTERNET_OPTION_PER_CONNECTION_OPTION: u32 = 75;
        const INTERNET_PER_CONN_FLAGS: u32 = 1;
        const INTERNET_PER_CONN_AUTOCONFIG_URL: u32 = 4;
        const PROXY_TYPE_DIRECT: u32 = 0x0000_0001;
        const PROXY_TYPE_AUTO_PROXY_URL: u32 = 0x0000_0004;

        #[repr(C)]
        union PerConnValue {
            dw_value: u32,
            psz_value: *mut u16,
            ft_value: [u32; 2],
        }

        #[repr(C)]
        struct InternetPerConnOptionW {
            dw_option: u32,
            value: PerConnValue,
        }

        #[repr(C)]
        struct InternetPerConnOptionListW {
            dw_size: u32,
            psz_connection: *mut u16,
            dw_option_count: u32,
            dw_option_error: u32,
            p_options: *mut InternetPerConnOptionW,
        }

        #[link(name = "wininet")]
        extern "system" {
            fn InternetSetOptionW(
                hinternet: *mut c_void,
                dwoption: u32,
                lpbuffer: *mut c_void,
                dwbufferlength: u32,
            ) -> i32;
        }

        let target_url = if enable { pac_url } else { "" };
        let mut url_wide: Vec<u16> = std::ffi::OsStr::new(target_url)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let flags = if enable {
            PROXY_TYPE_DIRECT | PROXY_TYPE_AUTO_PROXY_URL
        } else {
            PROXY_TYPE_DIRECT
        };

        let mut options = [
            InternetPerConnOptionW {
                dw_option: INTERNET_PER_CONN_FLAGS,
                value: PerConnValue { dw_value: flags },
            },
            InternetPerConnOptionW {
                dw_option: INTERNET_PER_CONN_AUTOCONFIG_URL,
                value: PerConnValue {
                    psz_value: url_wide.as_mut_ptr(),
                },
            },
        ];

        let mut list = InternetPerConnOptionListW {
            dw_size: size_of::<InternetPerConnOptionListW>() as u32,
            psz_connection: null_mut(),
            dw_option_count: options.len() as u32,
            dw_option_error: 0,
            p_options: options.as_mut_ptr(),
        };

        // SAFETY: `list`, `options`, and null-terminated `url_wide` live on the stack for the
        // duration of the synchronous `InternetSetOptionW` calls.
        let ok = unsafe {
            let applied = InternetSetOptionW(
                null_mut(),
                INTERNET_OPTION_PER_CONNECTION_OPTION,
                (&mut list as *mut InternetPerConnOptionListW).cast::<c_void>(),
                size_of::<InternetPerConnOptionListW>() as u32,
            );
            let _ = InternetSetOptionW(null_mut(), INTERNET_OPTION_SETTINGS_CHANGED, null_mut(), 0);
            let _ = InternetSetOptionW(null_mut(), INTERNET_OPTION_REFRESH, null_mut(), 0);
            applied != 0
        };

        if !ok {
            anyhow::bail!(
                "WinINet InternetSetOptionW 设置 PAC 自动代理失败: {}",
                std::io::Error::last_os_error()
            );
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("/usr/sbin/networksetup")
            .arg("-listallnetworkservices")
            .output()
            .context("调用 networksetup 枚举 macOS 网络服务失败")?;
        if !output.status.success() {
            anyhow::bail!("networksetup -listallnetworkservices 返回非零状态");
        }
        let raw = String::from_utf8_lossy(&output.stdout);
        let services: Vec<&str> = raw
            .lines()
            .skip(1)
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('*'))
            .collect();
        if services.is_empty() {
            anyhow::bail!("未找到任何已启用的 macOS 网络服务以配置 PAC 自动代理");
        }

        let mut applied_any = false;
        let mut last_err = String::new();
        for svc in services {
            if enable {
                let set_url = std::process::Command::new("/usr/sbin/networksetup")
                    .args(["-setautoproxyurl", svc, pac_url])
                    .output();
                let set_state = std::process::Command::new("/usr/sbin/networksetup")
                    .args(["-setautoproxystate", svc, "on"])
                    .output();
                match (set_url, set_state) {
                    (Ok(u), Ok(s)) if u.status.success() && s.status.success() => {
                        applied_any = true;
                    }
                    (Ok(u), Ok(s)) => {
                        last_err = format!(
                            "{}{}",
                            String::from_utf8_lossy(&u.stderr),
                            String::from_utf8_lossy(&s.stderr)
                        );
                    }
                    (Err(e), _) | (_, Err(e)) => {
                        last_err = e.to_string();
                    }
                }
            } else if let Ok(s) = std::process::Command::new("/usr/sbin/networksetup")
                .args(["-setautoproxystate", svc, "off"])
                .output()
            {
                if s.status.success() {
                    applied_any = true;
                }
            }
        }

        if enable && !applied_any {
            anyhow::bail!(
                "macOS networksetup 应用 PAC 自动代理失败: {}",
                last_err.trim()
            );
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    {
        let mut applied_any = false;

        let gsettings_ok = if enable {
            std::process::Command::new("gsettings")
                .args(["set", "org.gnome.system.proxy", "autoconfig-url", pac_url])
                .status()
                .is_ok_and(|s| s.success())
                && std::process::Command::new("gsettings")
                    .args(["set", "org.gnome.system.proxy", "mode", "auto"])
                    .status()
                    .is_ok_and(|s| s.success())
        } else {
            let _ = std::process::Command::new("gsettings")
                .args(["set", "org.gnome.system.proxy", "autoconfig-url", ""])
                .status();
            std::process::Command::new("gsettings")
                .args(["set", "org.gnome.system.proxy", "mode", "none"])
                .status()
                .is_ok_and(|s| s.success())
        };
        if gsettings_ok {
            applied_any = true;
        }

        let is_kde = std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .to_ascii_uppercase()
            .contains("KDE");
        if is_kde || !applied_any {
            for kw_bin in ["kwriteconfig6", "kwriteconfig5"] {
                let kw_ok = if enable {
                    std::process::Command::new(kw_bin)
                        .args([
                            "--file",
                            "kioslaverc",
                            "--group",
                            "Proxy Settings",
                            "--key",
                            "ProxyConfigScript",
                            pac_url,
                        ])
                        .status()
                        .is_ok_and(|s| s.success())
                        && std::process::Command::new(kw_bin)
                            .args([
                                "--file",
                                "kioslaverc",
                                "--group",
                                "Proxy Settings",
                                "--key",
                                "ProxyType",
                                "2",
                            ])
                            .status()
                            .is_ok_and(|s| s.success())
                } else {
                    std::process::Command::new(kw_bin)
                        .args([
                            "--file",
                            "kioslaverc",
                            "--group",
                            "Proxy Settings",
                            "--key",
                            "ProxyType",
                            "0",
                        ])
                        .status()
                        .is_ok_and(|s| s.success())
                };
                if kw_ok {
                    applied_any = true;
                    break;
                }
            }
        }

        if enable && !applied_any {
            anyhow::bail!("Linux 桌面环境未能通过 gsettings 或 kwriteconfig 应用 PAC 自动代理");
        }
        Ok(())
    }

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = (enable, pac_url);
        anyhow::bail!("当前操作系统不支持 PAC 自动代理模式")
    }
}

/// Applies OS-level system proxy in either Manual (`sysproxy::Sysproxy`) or PAC Automatic
/// (`set_os_auto_proxy` + embedded `/pac` HTTP server) mode, matching Electron's `sysproxy.ts`.
pub fn apply_system_proxy(
    enable: bool,
    proxy_port: u16,
    sys_proxy_cfg: &SysProxyConfig,
) -> Result<()> {
    if enable && proxy_port == 0 {
        anyhow::bail!("未启用 Mixed 混合端口或 HTTP 端口，无法开启系统代理");
    }

    let effective_port = if proxy_port > 0 { proxy_port } else { 7890 };
    let host = sys_proxy_cfg.resolved_host().to_string();
    let bypass = format_sysproxy_bypass(&sys_proxy_cfg.bypass);

    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    {
        if !enable {
            take_and_stop_active_pac_server();
            let auto_res = set_os_auto_proxy(false, "");
            let manual_res = if sysproxy::Sysproxy::is_support() {
                (sysproxy::Sysproxy {
                    enable: false,
                    host: host.clone(),
                    port: effective_port,
                    bypass,
                })
                .set_system_proxy()
                .map_err(anyhow::Error::from)
            } else {
                Err(anyhow::anyhow!("当前操作系统环境不支持自动配置系统代理"))
            };
            if manual_res.is_err() && auto_res.is_err() {
                manual_res.with_context(|| {
                    format!("调用系统代理关闭接口失败 (host={host}, port={effective_port})")
                })?;
            }
            return Ok(());
        }

        if sys_proxy_cfg.is_auto_mode() {
            take_and_stop_active_pac_server();
            if sysproxy::Sysproxy::is_support() {
                let _ = (sysproxy::Sysproxy {
                    enable: false,
                    host: host.clone(),
                    port: effective_port,
                    bypass,
                })
                .set_system_proxy();
            }

            let script = sys_proxy_cfg.render_pac_script(effective_port);
            let pac_server = start_pac_http_server(&host, script)?;
            let url_host = if host.contains(':') && !host.starts_with('[') {
                format!("[{host}]")
            } else {
                host.clone()
            };
            let pac_url = format!("http://{url_host}:{}/pac", pac_server.port());

            if let Err(err) = set_os_auto_proxy(true, &pac_url)
                .with_context(|| format!("调用 PAC 自动代理接口失败 (url={pac_url})"))
            {
                drop(pac_server);
                return Err(err);
            }
            let replaced = ACTIVE_PAC_SERVER.lock().replace(pac_server);
            drop(replaced);
            Ok(())
        } else {
            if !sysproxy::Sysproxy::is_support() {
                anyhow::bail!("当前操作系统环境不支持自动配置系统代理");
            }
            take_and_stop_active_pac_server();
            let _ = set_os_auto_proxy(false, "");
            let proxy = sysproxy::Sysproxy {
                enable: true,
                host: host.clone(),
                port: effective_port,
                bypass,
            };
            proxy.set_system_proxy().with_context(|| {
                format!("调用系统代理接口失败 (enable=true, host={host}, port={effective_port})")
            })?;
            Ok(())
        }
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

/// Parses Linux `/proc/self/status` text, preferring `RssAnon:` (dedicated anonymous private RSS)
/// and falling back to `VmRSS:` when `RssAnon:` is absent.
pub fn parse_linux_status_private_bytes(status_raw: &str) -> Option<u64> {
    let mut rss_anon_kb: Option<u64> = None;
    let mut vm_rss_kb: Option<u64> = None;

    for line in status_raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("RssAnon:") {
            if let Some(num_str) = rest.split_whitespace().next() {
                if let Ok(kb) = num_str.parse::<u64>() {
                    rss_anon_kb = Some(kb);
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("VmRSS:") {
            if let Some(num_str) = rest.split_whitespace().next() {
                if let Ok(kb) = num_str.parse::<u64>() {
                    vm_rss_kb = Some(kb);
                }
            }
        }
    }

    rss_anon_kb.or(vm_rss_kb).map(|kb| kb.saturating_mul(1024))
}

/// Computes Windows dedicated Private Working Set bytes from a raw `PSAPI_WORKING_SET_INFORMATION`
/// `usize` buffer (`ws_raw[0]` = `NumberOfEntries`, `ws_raw[1..=count]` = `PSAPI_WORKING_SET_BLOCK::Flags`),
/// counting pages where `!Shared` (`(Flags & 0x100) == 0`) to match Task Manager's primary Memory column.
pub fn count_windows_private_working_set_bytes(ws_raw: &[usize], page_size: u64) -> Option<u64> {
    let &entry_count = ws_raw.first()?;
    let capacity_entries = ws_raw.len().saturating_sub(1);
    if entry_count == 0 || entry_count > capacity_entries {
        return None;
    }
    const SHARED_FLAG_BIT: usize = 0x100;
    let private_pages = ws_raw[1..=entry_count]
        .iter()
        .filter(|&&flags| (flags & SHARED_FLAG_BIT) == 0)
        .count() as u64;
    let effective_page = if page_size == 0 { 4096 } else { page_size };
    Some(private_pages.saturating_mul(effective_page))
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

#[cfg(windows)]
unsafe fn query_windows_handle_private_bytes(
    proc_handle: windows_sys::Win32::Foundation::HANDLE,
) -> Option<u64> {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::HANDLE;

    #[repr(C)]
    struct SystemInfo {
        oem_id: u32,
        dw_page_size: u32,
        lp_minimum_application_address: *mut c_void,
        lp_maximum_application_address: *mut c_void,
        dw_active_processor_mask: usize,
        dw_number_of_processors: u32,
        dw_processor_type: u32,
        dw_allocation_granularity: u32,
        w_processor_level: u16,
        w_processor_revision: u16,
    }

    #[repr(C)]
    struct ProcessMemoryCountersEx {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
        private_usage: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemInfo(lp_system_info: *mut SystemInfo);
        fn K32QueryWorkingSet(h_process: HANDLE, pv: *mut c_void, cb: u32) -> i32;
        fn K32GetProcessMemoryInfo(
            process: HANDLE,
            ppsmemcounters: *mut ProcessMemoryCountersEx,
            cb: u32,
        ) -> i32;
    }

    let mut sys_info: SystemInfo = std::mem::zeroed();
    GetSystemInfo(&mut sys_info as *mut SystemInfo);
    let page_size = if sys_info.dw_page_size == 0 {
        4096u64
    } else {
        u64::from(sys_info.dw_page_size)
    };

    let mut capacity: usize = 8192;
    for _ in 0..5 {
        let mut ws_buf = vec![0usize; capacity];
        let byte_len = ws_buf.len().saturating_mul(std::mem::size_of::<usize>());
        let Ok(cb) = u32::try_from(byte_len) else {
            break;
        };
        let ok = K32QueryWorkingSet(proc_handle, ws_buf.as_mut_ptr().cast::<c_void>(), cb);
        if ok != 0 {
            if let Some(private_ws) = count_windows_private_working_set_bytes(&ws_buf, page_size) {
                if private_ws > 0 {
                    return Some(private_ws);
                }
            }
            break;
        }
        let needed_entries = ws_buf[0];
        if needed_entries == 0 || needed_entries > 16_777_216 {
            break;
        }
        let grown = needed_entries
            .saturating_add(needed_entries / 4)
            .saturating_add(1024);
        if grown <= capacity {
            capacity = capacity.saturating_mul(2);
        } else {
            capacity = grown;
        }
    }

    let mut ex: ProcessMemoryCountersEx = std::mem::zeroed();
    ex.cb = std::mem::size_of::<ProcessMemoryCountersEx>() as u32;
    let ok = K32GetProcessMemoryInfo(proc_handle, &mut ex as *mut ProcessMemoryCountersEx, ex.cb);
    if ok != 0 {
        if ex.private_usage > 0 {
            return Some(ex.private_usage as u64);
        }
        if ex.working_set_size > 0 {
            return Some(ex.working_set_size as u64);
        }
    }
    None
}

/// Samples current GUI process dedicated Private Working Set / anonymous resident memory in bytes:
/// - Windows: `K32QueryWorkingSet` (`!Shared`, `Flags & 0x100 == 0`) * `GetSystemInfo().dwPageSize`,
///   matching Windows Task Manager's primary "Memory (Private Working Set)" column, with fallback
///   to `K32GetProcessMemoryInfo` (`PROCESS_MEMORY_COUNTERS_EX::PrivateUsage`).
/// - Linux: `/proc/self/status` `RssAnon:` (fallback `VmRSS:`).
/// - macOS: `proc_pid_rusage` `ri_phys_footprint` (fallback `current_process_rss_bytes()`).
pub fn current_process_private_bytes() -> u64 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        // SAFETY: `GetCurrentProcess()` returns a valid pseudo-handle for the current process,
        // and `query_windows_handle_private_bytes` writes only within bounds of local buffers.
        unsafe {
            query_windows_handle_private_bytes(GetCurrentProcess())
                .unwrap_or_else(current_process_rss_bytes)
        }
    }

    #[cfg(target_os = "linux")]
    {
        if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
            if let Some(private_bytes) = parse_linux_status_private_bytes(&status) {
                return private_bytes;
            }
        }
        current_process_rss_bytes()
    }

    #[cfg(target_os = "macos")]
    {
        // SAFETY: `rusage_info_v2` matches `RUSAGE_INFO_V2` layout in macOS `libproc`.
        unsafe {
            let mut info: libc::rusage_info_v2 = std::mem::zeroed();
            let rc = libc::proc_pid_rusage(
                libc::getpid(),
                libc::RUSAGE_INFO_V2,
                (&mut info as *mut libc::rusage_info_v2).cast::<libc::rusage_info_t>(),
            );
            if rc == 0 && info.ri_phys_footprint > 0 {
                return info.ri_phys_footprint;
            }
        }
        current_process_rss_bytes()
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        current_process_rss_bytes()
    }
}

/// Samples dedicated Private Working Set / physical memory footprint (in bytes) of an arbitrary
/// local OS process by `pid`, using the exact same metric shown in Windows Task Manager's primary
/// Memory column (`K32QueryWorkingSet` `!Shared` private pages, falling back to
/// `K32GetProcessMemoryInfo`), macOS Activity Monitor (`proc_pid_rusage` `ri_phys_footprint`), and
/// Linux `/proc/{pid}/status` (`RssAnon` / `VmRSS`). Returns `None` if `pid` is 0, exited, or
/// access is denied (e.g. macOS `setuid root` child queried by an unprivileged user), allowing the
/// caller to fall back cleanly to the core's `/memory` WebSocket counter.
pub fn process_private_bytes(pid: u32) -> Option<u64> {
    if pid == 0 {
        return None;
    }
    if pid == std::process::id() {
        let bytes = current_process_private_bytes();
        return (bytes > 0).then_some(bytes);
    }

    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};

        const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
        const PROCESS_VM_READ: u32 = 0x0010;
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

        #[link(name = "kernel32")]
        extern "system" {
            fn OpenProcess(
                dw_desired_access: u32,
                b_inherit_handle: i32,
                dw_process_id: u32,
            ) -> HANDLE;
        }

        struct OwnedWinHandle(HANDLE);
        impl Drop for OwnedWinHandle {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    // SAFETY: Handle was opened by `OpenProcess` and is owned exclusively here.
                    unsafe {
                        CloseHandle(self.0);
                    }
                }
            }
        }

        // SAFETY: `OpenProcess` returns either NULL or an owned handle guarded by `OwnedWinHandle`.
        unsafe {
            let mut raw = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid);
            if raw.is_null() {
                raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            }
            if raw.is_null() {
                return None;
            }
            let handle = OwnedWinHandle(raw);
            query_windows_handle_private_bytes(handle.0).filter(|&b| b > 0)
        }
    }

    #[cfg(target_os = "linux")]
    {
        if let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) {
            if let Some(private_bytes) = parse_linux_status_private_bytes(&status) {
                if private_bytes > 0 {
                    return Some(private_bytes);
                }
            }
        }
        if let Ok(statm) = std::fs::read_to_string(format!("/proc/{pid}/statm")) {
            let page_size = linux_page_size_bytes();
            if let Some(rss) = parse_linux_statm_rss_bytes(&statm, page_size) {
                if rss > 0 {
                    return Some(rss);
                }
            }
        }
        None
    }

    #[cfg(target_os = "macos")]
    {
        let Ok(c_pid) = libc::c_int::try_from(pid) else {
            return None;
        };
        // SAFETY: `rusage_info_v2` matches `RUSAGE_INFO_V2` layout in macOS `libproc`.
        unsafe {
            let mut info: libc::rusage_info_v2 = std::mem::zeroed();
            let rc = libc::proc_pid_rusage(
                c_pid,
                libc::RUSAGE_INFO_V2,
                (&mut info as *mut libc::rusage_info_v2).cast::<libc::rusage_info_t>(),
            );
            if rc == 0 && info.ri_phys_footprint > 0 {
                return Some(info.ri_phys_footprint);
            }
        }
        None
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

/// Softly trims idle pages from the current GUI process working set (e.g. when hidden to tray).
pub fn trim_current_process_working_set() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapCompact};
        use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        // SAFETY: Both calls operate on the current process only. `HeapCompact` merges adjacent
        // free blocks in the process heap (briefly holding the heap lock, so allocator calls may
        // contend with it) so free pages become eligible for `K32EmptyWorkingSet`, which then
        // moves remaining idle pages to the standby list.
        unsafe {
            let _ = HeapCompact(GetProcessHeap(), 0);
            let _ = K32EmptyWorkingSet(GetCurrentProcess());
        }
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        extern "C" {
            fn malloc_trim(pad: libc::size_t) -> libc::c_int;
        }
        // SAFETY: `malloc_trim(0)` asks glibc to return free heap top blocks to the kernel.
        unsafe {
            let _ = malloc_trim(0);
        }
    }

    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn malloc_zone_pressure_relief(
                zone: *mut std::ffi::c_void,
                goal: libc::size_t,
            ) -> libc::size_t;
        }
        // SAFETY: Passing NULL inspects all libmalloc zones with goal=0 (maximum relief),
        // advising XNU to reclaim unused heap pages immediately when hiding GUI to tray.
        unsafe {
            let _ = malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
        }
    }
}

/// Resets Windows Defender Firewall inbound allow rules for bundled and `cores/` Mihomo binaries
/// (`mihomo.exe`, `mihomo-smart.exe`, `mihomo-alpha.exe`, `mihomo-specific.exe`).
pub fn reset_windows_firewall_for_cores(data_dir: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CORE_EXE_NAMES: &[&str] = &[
            "mihomo.exe",
            "clash-rs.exe",
            "mihomo-alpha.exe",
            "mihomo-smart.exe",
            "mihomo-specific.exe",
        ];

        const WIN_FIREWALL_RULE_NAME: &str = "Clash Macaron Core";
        const LEGACY_WIN_FIREWALL_RULE_NAME: &str = "Clash Party Core";

        if !is_process_elevated() {
            anyhow::bail!("重置 Windows 防火墙规则需要管理员权限，请先以管理员身份重启应用");
        }

        let exe_path = std::env::current_exe().ok();
        let exe_dir = exe_path.as_deref().and_then(Path::parent);
        let search_dirs =
            crate::manager::collect_privileged_sidecar_candidate_dirs(exe_dir, data_dir);

        let netsh_prog = std::env::var_os("SystemRoot")
            .map(|sr| {
                std::path::PathBuf::from(sr)
                    .join("System32")
                    .join("netsh.exe")
            })
            .filter(|p| p.is_file())
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows\System32\netsh.exe"));

        let mut target_binaries: Vec<std::path::PathBuf> = Vec::new();
        for dir in search_dirs {
            if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_dir()) {
                continue;
            }
            let Ok(canon_dir) = std::fs::canonicalize(&dir) else {
                continue;
            };
            for &exe_name in CORE_EXE_NAMES {
                let candidate = dir.join(exe_name);
                // Reject symlinks/reparse points before canonicalizing.
                if !std::fs::symlink_metadata(&candidate).is_ok_and(|m| m.file_type().is_file()) {
                    continue;
                }
                let Ok(resolved) = std::fs::canonicalize(&candidate) else {
                    continue;
                };
                if !resolved.starts_with(&canon_dir) {
                    continue;
                }
                let resolved_lossy = resolved.to_string_lossy();
                let clean_str = resolved_lossy
                    .strip_prefix(r"\\?\")
                    .unwrap_or(&resolved_lossy)
                    .to_string();
                let clean_path = std::path::PathBuf::from(&clean_str);
                if !target_binaries.contains(&clean_path) {
                    target_binaries.push(clean_path);
                }
            }
        }

        if target_binaries.is_empty() {
            anyhow::bail!("未在内置 sidecar 或 cores 目录下找到 Mihomo 内核可执行文件");
        }

        for legacy_name in [
            "mihomo",
            "clash-rs",
            "mihomo-alpha",
            "mihomo-smart",
            "mihomo-specific",
            LEGACY_WIN_FIREWALL_RULE_NAME,
            WIN_FIREWALL_RULE_NAME,
        ] {
            let _ = std::process::Command::new(&netsh_prog)
                .creation_flags(CREATE_NO_WINDOW)
                .args([
                    "advfirewall",
                    "firewall",
                    "delete",
                    "rule",
                    &format!("name={legacy_name}"),
                ])
                .output();
        }

        let rule_name = format!("name={WIN_FIREWALL_RULE_NAME}");
        for bin_path in &target_binaries {
            let prog_arg = format!("program={}", bin_path.display());

            let _ = std::process::Command::new(&netsh_prog)
                .creation_flags(CREATE_NO_WINDOW)
                .args([
                    "advfirewall",
                    "firewall",
                    "delete",
                    "rule",
                    "name=all",
                    &prog_arg,
                ])
                .output();

            let out = std::process::Command::new(&netsh_prog)
                .creation_flags(CREATE_NO_WINDOW)
                .args([
                    "advfirewall",
                    "firewall",
                    "add",
                    "rule",
                    &rule_name,
                    "dir=in",
                    "action=allow",
                    &prog_arg,
                    "enable=yes",
                ])
                .output()
                .context("调用 netsh advfirewall 添加防火墙放行规则失败")?;

            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let stdout = String::from_utf8_lossy(&out.stdout);
                let detail = if stderr.trim().is_empty() {
                    stdout.trim()
                } else {
                    stderr.trim()
                };
                anyhow::bail!(
                    "为 {} 添加防火墙入站放行规则失败: {}",
                    bin_path.display(),
                    detail
                );
            }
        }

        Ok(())
    }

    #[cfg(not(windows))]
    {
        let _ = data_dir;
        anyhow::bail!("重置 Windows 防火墙仅在 Windows 平台可用")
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
pub fn grant_linux_core_capabilities(data_dir: &Path, core_bin: &Path) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        if !std::fs::symlink_metadata(core_bin)
            .is_ok_and(|m| m.file_type().is_file() && m.nlink() == 1)
        {
            anyhow::bail!(
                "拒绝为符号链接、硬链接或非常规文件授予权限: {}",
                core_bin.display()
            );
        }
        let resolved_bin = std::fs::canonicalize(core_bin)
            .with_context(|| format!("解析内核路径失败: {}", core_bin.display()))?;
        let exe_path = std::env::current_exe().ok();
        let exe_dir = exe_path.as_deref().and_then(Path::parent);
        let allowed_dirs =
            crate::manager::collect_privileged_sidecar_candidate_dirs(exe_dir, data_dir);
        let inside_app_dir = allowed_dirs
            .iter()
            .filter(|d| std::fs::symlink_metadata(d).is_ok_and(|m| m.file_type().is_dir()))
            .filter_map(|d| std::fs::canonicalize(d).ok())
            .any(|d| resolved_bin.starts_with(&d));
        if !inside_app_dir {
            anyhow::bail!(
                "拒绝为应用受控目录外的二进制授予网络权限: {}",
                resolved_bin.display()
            );
        }

        let setcap_prog = if Path::new("/usr/sbin/setcap").is_file() {
            "/usr/sbin/setcap"
        } else if Path::new("/sbin/setcap").is_file() {
            "/sbin/setcap"
        } else {
            anyhow::bail!("未找到 /usr/sbin/setcap 或 /sbin/setcap，请安装 libcap2-bin");
        };

        let output = std::process::Command::new("/usr/bin/pkexec")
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
        let _ = (data_dir, core_bin);
        anyhow::bail!("当前平台不支持 Linux setcap 内核能力授权")
    }
}

pub(crate) fn build_elevated_relaunch_args<I>(
    existing_args: I,
    data_dir: &Path,
    force_portable: bool,
) -> Vec<String>
where
    I: IntoIterator<Item = String>,
{
    let mut out = Vec::new();
    let mut skip_next = false;

    for arg in existing_args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if arg == "--data-dir" {
            skip_next = true;
            continue;
        }
        if arg == "--replace-running" || arg.starts_with("--data-dir=") {
            continue;
        }
        let lower = arg.trim().to_ascii_lowercase();
        if lower.starts_with("clash:")
            || lower.starts_with("mihomo:")
            || lower.starts_with("clash-macaron:")
            || lower.starts_with("-psn_")
        {
            continue;
        }
        out.push(arg);
    }

    if force_portable && !out.iter().any(|a| a == "--portable") {
        out.push("--portable".to_string());
    }
    out.push("--replace-running".to_string());
    out.push("--data-dir".to_string());
    out.push(data_dir.to_string_lossy().into_owned());
    out
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn build_macos_admin_osascript(exe_path: &Path, args: &[String]) -> String {
    let single_quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let mut tokens = Vec::with_capacity(args.len() + 1);
    tokens.push(single_quote(&exe_path.to_string_lossy()));
    for arg in args {
        tokens.push(single_quote(arg));
    }
    let shell_cmd = format!("nohup {} </dev/null >/dev/null 2>&1 &", tokens.join(" "));
    let applescript_escaped = shell_cmd.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        "do shell script \"{}\" with administrator privileges",
        applescript_escaped
    )
}

/// Returns `true` on macOS when `path` is a regular file owned by `root` (`uid == 0`) with the
/// setuid bit (`0o4000`) enabled, allowing the Mihomo core to manage `utun` while the GUI remains
/// a normal logged-in user process (preserving menu bar tray icon, Dock reopen, and Force Quit).
pub fn is_macos_binary_setuid_root(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path)
            .is_ok_and(|meta| meta.is_file() && meta.uid() == 0 && (meta.mode() & 0o4000) != 0)
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        false
    }
}

/// Returns `true` when TUN mode has the required OS privileges for `variant`:
/// - Windows: GUI process is elevated (Administrator).
/// - macOS: GUI process is elevated OR the active Mihomo core binary is persistently `setuid root`.
/// - Linux: GUI process is elevated (`euid == 0`).
pub fn is_core_tun_authorized(data_dir: &Path, variant: cp_types::CoreVariant) -> bool {
    if is_process_elevated() {
        return true;
    }

    #[cfg(target_os = "macos")]
    {
        crate::manager::locate_core_binary_app_dirs_only(data_dir, variant)
            .is_some_and(|bin| is_macos_binary_setuid_root(&bin))
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = (data_dir, variant);
        false
    }
}

/// Returns `true` when a macOS interface name can carry physical outbound traffic
/// (excluding empty names, loopback `lo*`, and `utun*` virtual tunnel interfaces).
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) fn is_macos_physical_interface_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with("utun") && !name.starts_with("lo")
}

/// Extracts interface indices of active (`RTF_UP`), usable, unscoped (non-`RTF_IFSCOPE`)
/// IPv4/IPv6 default routes from a Darwin `NET_RT_DUMP` (`rt_msghdr`) buffer.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) fn darwin_primary_default_route_indices(dump: &[u8]) -> Vec<u32> {
    const RTM_VERSION: u8 = 5;
    const HEADER_LEN: usize = 92;
    const RTA_DST: i32 = 0x1;
    const RTA_NETMASK: i32 = 0x4;
    const RTF_UP: i32 = 0x1;
    const RTF_HOST: i32 = 0x4;
    const RTF_REJECT: i32 = 0x8;
    const RTF_BLACKHOLE: i32 = 0x1000;
    const RTF_IFSCOPE: i32 = 0x100_0000;
    const RTF_CONDEMNED: i32 = 0x200_0000;
    const RTF_DEAD: i32 = 0x2000_0000;
    const UNUSABLE_FLAGS: i32 =
        RTF_HOST | RTF_REJECT | RTF_BLACKHOLE | RTF_IFSCOPE | RTF_CONDEMNED | RTF_DEAD;
    const DARWIN_AF_INET: u8 = 2;
    const DARWIN_AF_INET6: u8 = 30;

    #[cfg(target_os = "macos")]
    const _: () = assert!(std::mem::size_of::<libc::rt_msghdr>() == HEADER_LEN);

    fn sockaddr_at(msg: &[u8], addrs: i32, target_bit: i32) -> Option<&[u8]> {
        let mut at = HEADER_LEN;
        for shift in 0..8 {
            let bit = 1 << shift;
            if addrs & bit == 0 {
                continue;
            }
            let sa_len = *msg.get(at)? as usize;
            let padded = if sa_len == 0 { 4 } else { (sa_len + 3) & !3 };
            let end = at.checked_add(sa_len)?;
            if end > msg.len() {
                return None;
            }
            if bit == target_bit {
                return msg.get(at..end);
            }
            at = at.checked_add(padded)?;
        }
        None
    }

    fn is_unspecified(sa: &[u8]) -> bool {
        let (Some(&len), Some(&family)) = (sa.first(), sa.get(1)) else {
            return false;
        };
        if (len as usize) < 2 || (len as usize) > sa.len() {
            return false;
        }
        let (offset, size) = match family {
            DARWIN_AF_INET => (4usize, 4usize),
            DARWIN_AF_INET6 => (8usize, 16usize),
            _ => return false,
        };
        sa[..len as usize]
            .iter()
            .skip(offset)
            .take(size)
            .all(|&b| b == 0)
    }

    let mut out = Vec::new();
    let mut rest = dump;
    while rest.len() >= 4 {
        let msg_len = u16::from_ne_bytes([rest[0], rest[1]]) as usize;
        if msg_len < 4 || msg_len > rest.len() {
            break;
        }
        let (msg, next) = rest.split_at(msg_len);
        rest = next;

        if msg.len() < HEADER_LEN || msg[2] != RTM_VERSION {
            continue;
        }
        let flags = i32::from_ne_bytes([msg[8], msg[9], msg[10], msg[11]]);
        if (flags & RTF_UP) == 0 || (flags & UNUSABLE_FLAGS) != 0 {
            continue;
        }
        let addrs = i32::from_ne_bytes([msg[12], msg[13], msg[14], msg[15]]);
        if (addrs & RTA_NETMASK) == 0 {
            continue;
        }
        if !sockaddr_at(msg, addrs, RTA_DST).is_some_and(is_unspecified) {
            continue;
        }
        // Require `RTA_NETMASK` to parse cleanly and contain no nonzero prefix bits
        // (rejecting truncated entries as well as `/1` TUN split routes).
        let Some(mask) = sockaddr_at(msg, addrs, RTA_NETMASK) else {
            continue;
        };
        if mask.iter().skip(2).any(|&b| b != 0) {
            continue;
        }
        let index = u16::from_ne_bytes([msg[4], msg[5]]) as u32;
        if index > 0 && !out.contains(&index) {
            out.push(index);
        }
    }
    out
}

#[cfg(target_os = "macos")]
fn dump_macos_route_table(family: libc::c_int) -> std::io::Result<Vec<u8>> {
    let mut mib = [
        libc::CTL_NET,
        libc::PF_ROUTE,
        0,
        family,
        libc::NET_RT_DUMP,
        0,
    ];
    for _ in 0..3 {
        let mut len: libc::size_t = 0;
        // SAFETY: Query-only `sysctl` call; writes only the required byte length into `len`.
        let ret = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                std::ptr::null_mut(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if ret < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if len == 0 {
            return Ok(Vec::new());
        }
        let mut buf = vec![0u8; len + len / 4 + 256];
        let mut out_len = buf.len();
        // SAFETY: `buf` provides `out_len` writable bytes for `NET_RT_DUMP`.
        let ret = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                buf.as_mut_ptr().cast(),
                &mut out_len,
                std::ptr::null_mut(),
                0,
            )
        };
        if ret == 0 {
            buf.truncate(out_len);
            return Ok(buf);
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::ENOMEM) {
            return Err(err);
        }
    }
    Err(std::io::Error::other("macOS routing table kept growing"))
}

#[cfg(target_os = "macos")]
fn macos_interface_name(index: u32) -> Option<String> {
    let mut buf = [0 as libc::c_char; libc::IF_NAMESIZE];
    // SAFETY: `buf` holds `IF_NAMESIZE` bytes as required by POSIX `if_indextoname`.
    let ptr = unsafe { libc::if_indextoname(index, buf.as_mut_ptr()) };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: On non-null return, `buf` contains a NUL-terminated ASCII interface name.
    let bytes = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }.to_bytes();
    std::str::from_utf8(bytes).ok().map(str::to_string)
}

/// Probes whether macOS currently has an active, unscoped physical (non-`utun`, non-`lo`)
/// IPv4 or IPv6 default route.
///
/// - Returns `Some(true)` when a physical default route exists (or on non-macOS platforms).
/// - Returns `Some(false)` when the routing table dump succeeded and no physical default route
///   is installed yet (e.g. immediately after macOS boot before Wi-Fi/DHCP completes).
/// - Returns `None` if querying `sysctl(NET_RT_DUMP)` failed so callers fail open without stalling.
pub fn probe_macos_physical_default_route() -> Option<bool> {
    #[cfg(target_os = "macos")]
    {
        let mut any_dump_ok = false;
        for family in [libc::AF_INET, libc::AF_INET6] {
            let Ok(dump) = dump_macos_route_table(family) else {
                continue;
            };
            any_dump_ok = true;
            for index in darwin_primary_default_route_indices(&dump) {
                if macos_interface_name(index)
                    .as_deref()
                    .is_some_and(is_macos_physical_interface_name)
                {
                    return Some(true);
                }
            }
        }
        if any_dump_ok {
            Some(false)
        } else {
            None
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        Some(true)
    }
}

/// Builds the `osascript` command that grants persistent `setuid root` (`04755 root:admin`) to
/// app-controlled core binaries using fd-based `/usr/bin/perl` (`O_RDONLY | O_NOFOLLOW`, hardlink
/// `st_nlink == 1`, streaming SHA-256 verification on the open descriptor, and `fchown`/`fchmod`
/// directly on that descriptor), avoiding pathname TOCTOU symlink/binary-swap races. Falls back to
/// exclusive temp-write via `syswrite` + `rename` into `<cores_dir>/<filename>` if macOS App
/// Management TCC blocks modifying `.app` bundles, and repairs leftover root-owned files in
/// `data_dir` (excluding `cores_dir`).
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) fn build_macos_grant_core_osascript(
    target_bins: &[(std::path::PathBuf, String)],
    cores_dir: &Path,
    data_dir: &Path,
    owner_uid_gid: Option<(u32, u32)>,
) -> String {
    let sq = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let norm_posix = |p: &Path| -> String {
        let s = p.to_string_lossy();
        let trimmed = s.trim_end_matches('/');
        if trimmed.is_empty() && s.starts_with('/') {
            "/".to_string()
        } else {
            trimmed.to_string()
        }
    };
    let escape_find_glob = |s: &str| -> String {
        let mut out = String::with_capacity(s.len());
        for ch in s.chars() {
            if matches!(ch, '\\' | '*' | '?' | '[') {
                out.push('\\');
            }
            out.push(ch);
        }
        out
    };

    let cores_dir_norm = norm_posix(cores_dir);
    let data_dir_norm = norm_posix(data_dir);
    let cores_dir_q = sq(&cores_dir_norm);
    let cores_dir_glob_q = sq(&escape_find_glob(&cores_dir_norm));
    let data_dir_q = sq(&data_dir_norm);

    let perl_prog = concat!(
        "use strict; use warnings; use Errno qw(EINTR); use Fcntl qw(:DEFAULT SEEK_SET); use Digest::SHA (); ",
        "my $gid = getgrnam(\"admin\"); die \"admin group not found\" unless defined $gid; ",
        "my ($cores, $data) = splice(@ARGV, 0, 2); ",
        "die \"data/cores dir is symlink\" if (-l $data || -l $cores); ",
        "while (@ARGV) { ",
        "my ($bin, $want, $fb) = splice(@ARGV, 0, 3); ",
        "die \"invalid sha256\" unless $want =~ /^[0-9a-fA-F]{64}$/; ",
        "sysopen(my $fh, $bin, O_RDONLY | O_NOFOLLOW | O_NONBLOCK) or die \"open failed for $bin\"; ",
        "my @st = stat($fh); ",
        "if (!(-f $fh) || !@st || $st[3] != 1) { close $fh; die \"refusing non-regular or hardlinked file $bin\"; } ",
        "binmode $fh; ",
        "my $sha = Digest::SHA->new(256)->addfile($fh)->hexdigest; ",
        "if (lc($sha) ne lc($want)) { close $fh; die \"sha256 mismatch for $bin\"; } ",
        "if (chown(0, $gid, $fh) == 1 && chmod(04755, $fh) == 1) { close $fh; next; } ",
        "if ($bin eq $fb) { close $fh; die \"fchown/fchmod failed for $bin\"; } ",
        "die \"data/cores dir is symlink\" if (-l $data || -l $cores); ",
        "if (!-d $cores) { mkdir($cores, 0755) or die \"mkdir $cores failed\"; } ",
        "die \"cores dir is symlink\" if -l $cores; ",
        "seek($fh, 0, SEEK_SET) or do { close $fh; die \"seek failed for $bin\"; }; ",
        "my $tmp = \"$fb.\" . time() . \".$$.\" . int(rand(1000000000)) . \".suidtmp\"; ",
        "sysopen(my $out, $tmp, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW, 0700) or do { close $fh; die \"open $tmp failed\"; }; ",
        "binmode $out; ",
        "my $copy_sha = Digest::SHA->new(256); ",
        "my $chunk; ",
        "while (1) { ",
        "my $n = sysread($fh, $chunk, 65536); ",
        "if (!defined $n) { next if $!{EINTR}; close $out; close $fh; unlink $tmp; die \"read failed for $bin\"; } ",
        "last if $n == 0; ",
        "$copy_sha->add(substr($chunk, 0, $n)); ",
        "my $off = 0; ",
        "while ($off < $n) { my $w = syswrite($out, $chunk, $n - $off, $off); ",
        "if (!defined $w) { next if $!{EINTR}; close $out; close $fh; unlink $tmp; die \"write failed for $fb\"; } ",
        "if ($w == 0) { close $out; close $fh; unlink $tmp; die \"write failed for $fb\"; } $off += $w; } } ",
        "close $fh; ",
        "if (lc($copy_sha->hexdigest) ne lc($want)) { close $out; unlink $tmp; die \"copied sha256 mismatch for $fb\"; } ",
        "if (chown(0, $gid, $out) != 1 || chmod(04755, $out) != 1 || !close($out)) ",
        "{ close $out; unlink $tmp; die \"stage failed for $fb\"; } ",
        "rename($tmp, $fb) or do { unlink $tmp; die \"rename failed for $fb\"; }; ",
        "}"
    );

    let mut perl_args: Vec<String> = vec![
        "/usr/bin/env".to_string(),
        "-i".to_string(),
        "PATH=/usr/bin:/bin:/usr/sbin:/sbin".to_string(),
        "/usr/bin/perl".to_string(),
        "-e".to_string(),
        sq(perl_prog),
        "--".to_string(),
        cores_dir_q.clone(),
        data_dir_q.clone(),
    ];
    for (bin, sha256_hex) in target_bins {
        debug_assert!(
            sha256_hex.len() == 64 && sha256_hex.bytes().all(|b| b.is_ascii_hexdigit()),
            "sha256_hex must be 64 ASCII hex digits"
        );
        let bin_norm = norm_posix(bin);
        let fname = bin_norm
            .rsplit('/')
            .next()
            .filter(|n| !n.is_empty())
            .unwrap_or("mihomo");
        let fallback_str = format!("{cores_dir_norm}/{fname}");
        perl_args.push(sq(&bin_norm));
        perl_args.push(sq(sha256_hex));
        perl_args.push(sq(&fallback_str));
    }

    let mut steps: Vec<String> = vec![perl_args.join(" ")];
    if let Some((uid, gid)) = owner_uid_gid.filter(|(uid, _)| *uid != 0) {
        steps.push(format!(
            "if [ ! -L {cores_dir_q} ] && [ -d {cores_dir_q} ]; then /usr/sbin/chown -h {uid}:{gid} {cores_dir_q} 2>/dev/null || true; fi"
        ));
        steps.push(format!(
            "if [ ! -L {data_dir_q} ] && [ -d {data_dir_q} ]; then /usr/bin/find -P -- {data_dir_q} -path {cores_dir_glob_q} -prune -o \\( -type f -links 1 -o -type d -o -type l \\) -user 0 -exec /usr/sbin/chown -h {uid}:{gid} {{}} + 2>/dev/null || true; fi"
        ));
    }

    let shell_cmd = steps.join(" && ");
    let applescript_escaped = shell_cmd.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        "do shell script \"{}\" with administrator privileges",
        applescript_escaped
    )
}

#[cfg(unix)]
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) fn dir_contains_uid(
    dir: &Path,
    skip_dir: &Path,
    target_uid: u32,
    max_depth: usize,
) -> bool {
    use std::os::unix::fs::MetadataExt;

    if dir == skip_dir {
        return false;
    }
    let meta = match std::fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(err) => return err.kind() == std::io::ErrorKind::PermissionDenied,
    };
    if meta.uid() == target_uid {
        return true;
    }
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() || max_depth == 0 {
        return false;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(err) => return err.kind() == std::io::ErrorKind::PermissionDenied,
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return true;
        };
        let path = entry.path();
        if path == skip_dir {
            continue;
        }
        if dir_contains_uid(&path, skip_dir, target_uid, max_depth - 1) {
            return true;
        }
    }
    false
}

/// On macOS, returns `true` when `data_dir` (excluding `cores/`) still contains any `root`-owned
/// (`uid == 0`) or permission-denied user config / cache files that should be repaired to the
/// logged-in user during authorization. Always returns `false` on non-macOS or when already root.
pub fn has_root_owned_user_files(data_dir: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        if is_process_elevated() {
            return false;
        }
        let cores_dir = dirs::cores_dir(data_dir);
        dir_contains_uid(data_dir, &cores_dir, 0, 4)
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = data_dir;
        false
    }
}

/// Grants persistent `setuid root` TUN privileges to the active macOS core binary without ever
/// restarting the Cocoa GUI process as `root`. Returns `Ok(true)` if authorization or ownership
/// repair was applied now, or `Ok(false)` if the active core binary was already `setuid root` and
/// no root-owned user files needed healing.
pub fn grant_macos_core_privileges(
    data_dir: &Path,
    active_variant: cp_types::CoreVariant,
) -> Result<bool> {
    #[cfg(target_os = "macos")]
    {
        use sha2::{Digest, Sha256};
        use std::io::Read;
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

        let mut target_bins: Vec<(std::path::PathBuf, String)> = Vec::new();
        // Least privilege: authorize only the currently active core binary (never implicitly
        // elevating other variants sitting in user-writable `<data_dir>/cores`).
        if let Some(bin) =
            crate::manager::locate_core_binary_app_dirs_only(data_dir, active_variant)
        {
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&bin)
            {
                if file
                    .metadata()
                    .is_ok_and(|meta| meta.file_type().is_file() && meta.nlink() == 1)
                {
                    let mut hasher = Sha256::new();
                    let mut buf = [0u8; 64 * 1024];
                    let mut read_ok = true;
                    loop {
                        match file.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => hasher.update(&buf[..n]),
                            Err(_) => {
                                read_ok = false;
                                break;
                            }
                        }
                    }
                    if read_ok {
                        target_bins.push((bin, format!("{:x}", hasher.finalize())));
                    }
                }
            }
        }

        if target_bins.is_empty() {
            anyhow::bail!("未找到可授权的内置或 cores 目录内核文件（不授权 PATH 中的外部二进制）");
        }

        let active_bin = crate::manager::locate_core_binary_app_dirs_only(data_dir, active_variant);
        let active_already_suid = active_bin
            .as_deref()
            .is_some_and(is_macos_binary_setuid_root);
        let all_already_suid = target_bins
            .iter()
            .all(|(p, _)| is_macos_binary_setuid_root(p));
        if active_already_suid && all_already_suid && !has_root_owned_user_files(data_dir) {
            return Ok(false);
        }

        let cores_dir = dirs::cores_dir(data_dir);
        // SAFETY: `getuid`/`getgid` are thread-safe POSIX syscalls taking no pointers.
        let owner_uid_gid = unsafe { Some((libc::getuid(), libc::getgid())) };
        let script =
            build_macos_grant_core_osascript(&target_bins, &cores_dir, data_dir, owner_uid_gid);
        let output = std::process::Command::new("/usr/bin/osascript")
            .env_remove("PERLLIB")
            .env_remove("PERL5LIB")
            .env_remove("PERL5OPT")
            .env_remove("PERL_USE_UNSAFE_INC")
            .args(["-e", &script])
            .output()
            .context("调用 osascript 请求 macOS 内核权限授权失败")?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr.trim();
            if detail.is_empty() {
                anyhow::bail!("macOS 管理员授权已被取消或执行失败");
            }
            anyhow::bail!("macOS 内核权限授权失败: {detail}");
        }

        let post_active =
            crate::manager::locate_core_binary_app_dirs_only(data_dir, active_variant);
        if !post_active
            .as_deref()
            .is_some_and(is_macos_binary_setuid_root)
        {
            anyhow::bail!(
                "授权命令已返回，但当前内核尚未具备 setuid root 权限，请确认应用已移入 /Applications 目录"
            );
        }

        Ok(true)
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = (data_dir, active_variant);
        anyhow::bail!("macOS 内核 setuid 授权仅在 macOS 平台可用")
    }
}

/// Relaunches the current executable with administrative privileges (`ShellExecuteW` `"runas"` on Windows,
/// `osascript` on macOS, `pkexec` on Linux), preserving the active `data_dir` via `--data-dir`.
pub fn restart_as_admin(data_dir: &Path, force_portable: bool) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let exe_path = std::env::current_exe().context("无法定位当前可执行文件路径")?;
        let cwd = std::env::current_dir()
            .unwrap_or_else(|_| exe_path.parent().map(Path::to_path_buf).unwrap_or_default());

        let relaunch_args =
            build_elevated_relaunch_args(std::env::args().skip(1), data_dir, force_portable);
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
        let relaunch_args =
            build_elevated_relaunch_args(std::env::args().skip(1), data_dir, force_portable);
        let script = build_macos_admin_osascript(&exe_path, &relaunch_args);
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
        let relaunch_args =
            build_elevated_relaunch_args(std::env::args().skip(1), data_dir, force_portable);
        let mut cmd = std::process::Command::new("pkexec");
        cmd.arg(&exe_path);
        for arg in relaunch_args {
            cmd.arg(arg);
        }
        cmd.spawn()
            .context("调用 pkexec 提权启动失败，请使用 sudo 启动程序")?;
        Ok(())
    }

    #[cfg(not(any(windows, unix)))]
    {
        let _ = (data_dir, force_portable);
        anyhow::bail!("当前平台不支持自动提权重启")
    }
}

/// Spawns a fresh replacement instance of the current executable with `--replace-running` and
/// `--data-dir` so `CoreCommand::RestartApp` cleanly hands over the single-instance lock.
pub fn spawn_relaunch_process(data_dir: &Path, force_portable: bool) -> Result<()> {
    let exe_path = std::env::current_exe().context("无法定位当前可执行文件路径")?;
    let relaunch_args =
        build_elevated_relaunch_args(std::env::args().skip(1), data_dir, force_portable);
    let mut cmd = std::process::Command::new(&exe_path);
    if let Ok(cwd) = std::env::current_dir() {
        cmd.current_dir(cwd);
    }
    cmd.args(&relaunch_args);
    cmd.spawn()
        .with_context(|| format!("启动重启进程失败: {}", exe_path.display()))?;
    Ok(())
}

/// Escapes special XML characters (`&`, `<`, `>`, `"`, `'`) for safe embedding in Task Scheduler XML and macOS plist files.
pub fn xml_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// Builds a Windows Task Scheduler 1.2 XML definition matching upstream `src/main/sys/autoRun.ts`,
/// optionally passing `--minimized` when `silent_start` is enabled and selecting `HighestAvailable`
/// when `as_admin` is true.
pub fn build_windows_autostart_task_xml(
    exe_path: &Path,
    silent_start: bool,
    as_admin: bool,
) -> String {
    let run_level = if as_admin {
        "HighestAvailable"
    } else {
        "LeastPrivilege"
    };
    let escaped_exe = xml_escape(&exe_path.to_string_lossy());
    let arguments_line = if silent_start {
        "\n      <Arguments>--minimized</Arguments>"
    } else {
        ""
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <Delay>PT3S</Delay>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>{run_level}</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>false</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>3</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>"{escaped_exe}"</Command>{arguments_line}
    </Exec>
  </Actions>
</Task>
"#
    )
}

/// Builds a macOS `LaunchAgents` property list (`org.nix18.clash-macaron`) for login auto-start.
pub fn build_macos_launch_agent_plist(exe_path: &Path, silent_start: bool) -> String {
    let escaped_exe = xml_escape(&exe_path.to_string_lossy());
    let silent_arg = if silent_start {
        "\n    <string>--minimized</string>"
    } else {
        ""
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>org.nix18.clash-macaron</string>
  <key>ProgramArguments</key>
  <array>
    <string>{escaped_exe}</string>{silent_arg}
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <false/>
  <key>ProcessType</key>
  <string>Interactive</string>
</dict>
</plist>
"#
    )
}

fn escape_desktop_exec_arg(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            // Freedesktop Desktop Entry Spec applies general string unescaping before Exec
            // quote parsing, so inside a double-quoted Exec token `\` needs `\\\\` and
            // `"`, `$`, `` ` `` each need `\\` before them. Control newlines are stripped so
            // paths can never break out into additional `.desktop` keys.
            '\\' => out.push_str(r"\\\\"),
            '"' | '$' | '`' => {
                out.push_str(r"\\");
                out.push(ch);
            }
            '%' => out.push_str("%%"),
            '\n' | '\r' => {}
            other => out.push(other),
        }
    }
    out
}

/// Normalizes Windows extended-length paths (`\\?\C:\...` and `\\?\UNC\server\share\...`)
/// into standard paths accepted by Task Scheduler, Registry, and shell launchers.
pub fn strip_windows_extended_prefix(path: &Path) -> std::path::PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc_tail) = raw.strip_prefix(r"\\?\UNC\") {
        std::path::PathBuf::from(format!(r"\\{unc_tail}"))
    } else if let Some(local_tail) = raw.strip_prefix(r"\\?\") {
        std::path::PathBuf::from(local_tail)
    } else {
        path.to_path_buf()
    }
}

/// Builds a standard XDG autostart `.desktop` entry for Linux desktop environments.
pub fn build_linux_autostart_desktop(exe_path: &Path, silent_start: bool) -> String {
    let escaped_exe = escape_desktop_exec_arg(&exe_path.to_string_lossy());
    let exec_line = if silent_start {
        format!("Exec=\"{escaped_exe}\" --minimized")
    } else {
        format!("Exec=\"{escaped_exe}\"")
    };
    format!(
        "[Desktop Entry]\nType=Application\nName=Clash Macaron\nComment=Clash Macaron (Rust Native)\n{exec_line}\nTerminal=false\nIcon=clash-macaron\nX-GNOME-Autostart-enabled=true\n"
    )
}

#[cfg(windows)]
const WIN_AUTOSTART_NAME: &str = "ClashMacaron";
#[cfg(windows)]
const LEGACY_WIN_AUTOSTART_NAME: &str = "ClashPartyRust";
#[cfg(windows)]
const WIN_RUN_REG_PATH: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const WIN_CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
fn check_windows_autostart_name(schtasks: &Path, reg_exe: &Path, name: &str) -> bool {
    use std::os::windows::process::CommandExt;

    let task_exists = std::process::Command::new(schtasks)
        .creation_flags(WIN_CREATE_NO_WINDOW)
        .args(["/query", "/tn", name])
        .output()
        .is_ok_and(|out| out.status.success());
    if task_exists {
        return true;
    }

    std::process::Command::new(reg_exe)
        .creation_flags(WIN_CREATE_NO_WINDOW)
        .args(["query", WIN_RUN_REG_PATH, "/v", name])
        .output()
        .is_ok_and(|out| out.status.success())
}

#[cfg(windows)]
fn cleanup_legacy_windows_autostart(schtasks: &Path, reg_exe: &Path) {
    use std::os::windows::process::CommandExt;

    let _ = std::process::Command::new(schtasks)
        .creation_flags(WIN_CREATE_NO_WINDOW)
        .args(["/delete", "/tn", LEGACY_WIN_AUTOSTART_NAME, "/f"])
        .output();
    let _ = std::process::Command::new(reg_exe)
        .creation_flags(WIN_CREATE_NO_WINDOW)
        .args([
            "delete",
            WIN_RUN_REG_PATH,
            "/v",
            LEGACY_WIN_AUTOSTART_NAME,
            "/f",
        ])
        .output();
}

#[cfg(windows)]
fn win_sys32_exe(exe_name: &str) -> std::path::PathBuf {
    if let Some(root) = std::env::var_os("SystemRoot").filter(|v| !v.is_empty()) {
        let candidate = std::path::PathBuf::from(root)
            .join("System32")
            .join(exe_name);
        if candidate.is_file() {
            return candidate;
        }
    }
    std::path::PathBuf::from(exe_name)
}

#[cfg(windows)]
fn format_win_cmd_failure(output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let detail = if !stderr.trim().is_empty() {
        stderr.trim()
    } else {
        stdout.trim()
    };
    if detail.is_empty() {
        format!("exit={}", output.status)
    } else {
        format!("exit={}, {detail}", output.status)
    }
}

#[cfg(target_os = "macos")]
fn macos_launch_agent_plist_path() -> Option<std::path::PathBuf> {
    ::dirs::home_dir().map(|home| {
        home.join("Library")
            .join("LaunchAgents")
            .join("org.nix18.clash-macaron.plist")
    })
}

#[cfg(target_os = "macos")]
fn legacy_macos_launch_agent_plist_path() -> Option<std::path::PathBuf> {
    ::dirs::home_dir().map(|home| {
        home.join("Library")
            .join("LaunchAgents")
            .join("org.mihomo.party.rust.plist")
    })
}

#[cfg(all(unix, not(target_os = "macos")))]
fn linux_autostart_desktop_path() -> Option<std::path::PathBuf> {
    let xdg = std::env::var_os("XDG_CONFIG_HOME");
    let home = ::dirs::home_dir();
    dirs::resolve_xdg_config_base(xdg.as_deref(), home.as_deref())
        .map(|cfg| cfg.join("autostart").join("clash-macaron.desktop"))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn legacy_linux_autostart_desktop_path() -> Option<std::path::PathBuf> {
    let xdg = std::env::var_os("XDG_CONFIG_HOME");
    let home = ::dirs::home_dir();
    dirs::resolve_xdg_config_base(xdg.as_deref(), home.as_deref())
        .map(|cfg| cfg.join("autostart").join("clash-party-rust.desktop"))
}

/// Checks whether launch-at-login is currently configured for the Clash Macaron executable
/// (including legacy Clash Party Rust entries for seamless upgrade migration).
pub fn check_auto_launch() -> bool {
    #[cfg(windows)]
    {
        let schtasks = win_sys32_exe("schtasks.exe");
        let reg_exe = win_sys32_exe("reg.exe");
        check_windows_autostart_name(&schtasks, &reg_exe, WIN_AUTOSTART_NAME)
            || check_windows_autostart_name(&schtasks, &reg_exe, LEGACY_WIN_AUTOSTART_NAME)
    }

    #[cfg(target_os = "macos")]
    {
        macos_launch_agent_plist_path().is_some_and(|path| path.is_file())
            || legacy_macos_launch_agent_plist_path().is_some_and(|path| path.is_file())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        linux_autostart_desktop_path().is_some_and(|path| path.is_file())
            || legacy_linux_autostart_desktop_path().is_some_and(|path| path.is_file())
    }

    #[cfg(not(any(windows, unix)))]
    {
        false
    }
}

/// Enables or disables launch-at-login across Windows (Task Scheduler with HKCU Run fallback),
/// macOS (`~/Library/LaunchAgents`), and Linux (`$XDG_CONFIG_HOME/autostart`).
pub fn set_auto_launch(enable: bool, silent_start: bool) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        let schtasks = win_sys32_exe("schtasks.exe");
        let reg_exe = win_sys32_exe("reg.exe");

        if enable {
            let exe_raw = std::env::current_exe().context("无法定位当前可执行文件路径")?;
            let exe = strip_windows_extended_prefix(&exe_raw);

            // Remove any stale HKCU Run entry first so Task Scheduler and Registry never double-launch.
            let _ = std::process::Command::new(&reg_exe)
                .creation_flags(WIN_CREATE_NO_WINDOW)
                .args(["delete", WIN_RUN_REG_PATH, "/v", WIN_AUTOSTART_NAME, "/f"])
                .output();

            let xml_content =
                build_windows_autostart_task_xml(&exe, silent_start, is_process_elevated());
            let mut utf16le_bytes = Vec::with_capacity((xml_content.len() + 1) * 2);
            utf16le_bytes.extend_from_slice(&0xFEFFu16.to_le_bytes());
            for unit in xml_content.encode_utf16() {
                utf16le_bytes.extend_from_slice(&unit.to_le_bytes());
            }

            // Create a unique non-existent temp file (`create_new(true)`) so `%TEMP%` symlinks or
            // concurrent callers can never race or clobber the XML passed to elevated `schtasks`.
            let temp_dir = std::env::temp_dir();
            let pid = std::process::id();
            let mut xml_created: Option<(std::path::PathBuf, std::fs::File)> = None;
            let mut xml_create_err: Option<std::io::Error> = None;
            for attempt in 0..8u32 {
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                let candidate = temp_dir.join(format!(
                    "clash-macaron-autostart-{pid}-{nanos}-{attempt}.xml"
                ));
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&candidate)
                {
                    Ok(file) => {
                        xml_created = Some((candidate, file));
                        break;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                        xml_create_err = Some(err);
                    }
                    Err(err) => {
                        xml_create_err = Some(err);
                        break;
                    }
                }
            }

            let schtasks_err = match xml_created {
                Some((xml_path, mut file)) => {
                    use std::io::Write as _;
                    let write_res = file.write_all(&utf16le_bytes).and_then(|()| file.flush());
                    drop(file);
                    let res = match write_res {
                        Ok(()) => {
                            let out = std::process::Command::new(&schtasks)
                                .creation_flags(WIN_CREATE_NO_WINDOW)
                                .args(["/create", "/tn", WIN_AUTOSTART_NAME, "/xml"])
                                .arg(&xml_path)
                                .arg("/f")
                                .output();
                            match out {
                                Ok(output) if output.status.success() => {
                                    let _ = std::fs::remove_file(&xml_path);
                                    cleanup_legacy_windows_autostart(&schtasks, &reg_exe);
                                    return Ok(());
                                }
                                Ok(output) => format_win_cmd_failure(&output),
                                Err(err) => err.to_string(),
                            }
                        }
                        Err(err) => format!("写入临时任务 XML 失败: {err}"),
                    };
                    let _ = std::fs::remove_file(&xml_path);
                    res
                }
                None => format!(
                    "创建临时任务 XML 失败: {}",
                    xml_create_err
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "unknown error".to_string())
                ),
            };

            tracing::warn!(
                error = %schtasks_err,
                "Windows Task Scheduler autostart creation failed; falling back to HKCU Run registry"
            );

            let reg_value = if silent_start {
                format!("\"{}\" --minimized", exe.display())
            } else {
                format!("\"{}\"", exe.display())
            };
            let reg_out = std::process::Command::new(&reg_exe)
                .creation_flags(WIN_CREATE_NO_WINDOW)
                .args([
                    "add",
                    WIN_RUN_REG_PATH,
                    "/v",
                    WIN_AUTOSTART_NAME,
                    "/t",
                    "REG_SZ",
                    "/d",
                    &reg_value,
                    "/f",
                ])
                .output();

            match reg_out {
                Ok(output) if output.status.success() => {
                    cleanup_legacy_windows_autostart(&schtasks, &reg_exe);
                    Ok(())
                }
                Ok(output) => anyhow::bail!(
                    "创建开机自启失败 (任务计划: {}; 注册表: {})",
                    schtasks_err,
                    format_win_cmd_failure(&output)
                ),
                Err(err) => anyhow::bail!(
                    "创建开机自启失败 (任务计划: {}; 注册表: {})",
                    schtasks_err,
                    err
                ),
            }
        } else {
            let task_del = std::process::Command::new(&schtasks)
                .creation_flags(WIN_CREATE_NO_WINDOW)
                .args(["/delete", "/tn", WIN_AUTOSTART_NAME, "/f"])
                .output();
            let reg_del = std::process::Command::new(&reg_exe)
                .creation_flags(WIN_CREATE_NO_WINDOW)
                .args(["delete", WIN_RUN_REG_PATH, "/v", WIN_AUTOSTART_NAME, "/f"])
                .output();
            let legacy_task_del = std::process::Command::new(&schtasks)
                .creation_flags(WIN_CREATE_NO_WINDOW)
                .args(["/delete", "/tn", LEGACY_WIN_AUTOSTART_NAME, "/f"])
                .output();
            let legacy_reg_del = std::process::Command::new(&reg_exe)
                .creation_flags(WIN_CREATE_NO_WINDOW)
                .args([
                    "delete",
                    WIN_RUN_REG_PATH,
                    "/v",
                    LEGACY_WIN_AUTOSTART_NAME,
                    "/f",
                ])
                .output();

            let new_still_exists =
                check_windows_autostart_name(&schtasks, &reg_exe, WIN_AUTOSTART_NAME);
            let legacy_still_exists =
                check_windows_autostart_name(&schtasks, &reg_exe, LEGACY_WIN_AUTOSTART_NAME);
            let (chosen_task_del, chosen_reg_del) = if new_still_exists {
                (task_del, reg_del)
            } else if legacy_still_exists {
                (legacy_task_del, legacy_reg_del)
            } else {
                return Ok(());
            };

            let task_detail = match chosen_task_del {
                Ok(out) => format_win_cmd_failure(&out),
                Err(err) => err.to_string(),
            };
            let reg_detail = match chosen_reg_del {
                Ok(out) => format_win_cmd_failure(&out),
                Err(err) => err.to_string(),
            };
            anyhow::bail!(
                "未能移除开机自启项（若自启任务由管理员创建，请以管理员身份运行后再关闭；任务计划: {}; 注册表: {}）",
                task_detail,
                reg_detail
            )
        }
    }

    #[cfg(target_os = "macos")]
    {
        let plist_path =
            macos_launch_agent_plist_path().context("无法定位 macOS LaunchAgents 目录")?;
        if enable {
            let exe = std::env::current_exe().context("无法定位当前可执行文件路径")?;
            let content = build_macos_launch_agent_plist(&exe, silent_start);
            dirs::atomic_write_str(&plist_path, &content).with_context(|| {
                format!("写入 macOS LaunchAgent 配置失败: {}", plist_path.display())
            })?;
            if let Some(legacy_path) = legacy_macos_launch_agent_plist_path() {
                let _ = std::fs::remove_file(legacy_path);
            }
            Ok(())
        } else {
            for path in [Some(plist_path), legacy_macos_launch_agent_plist_path()]
                .into_iter()
                .flatten()
            {
                match std::fs::remove_file(&path) {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => {
                        return Err(err).with_context(|| {
                            format!("删除 macOS LaunchAgent 配置失败: {}", path.display())
                        });
                    }
                }
            }
            Ok(())
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if enable {
            let desktop_path =
                linux_autostart_desktop_path().context("无法定位 Linux XDG autostart 目录")?;
            let exe = std::env::current_exe().context("无法定位当前可执行文件路径")?;
            let content = build_linux_autostart_desktop(&exe, silent_start);
            dirs::atomic_write_str(&desktop_path, &content).with_context(|| {
                format!("写入 XDG autostart 配置失败: {}", desktop_path.display())
            })?;
            if let Some(legacy_path) = legacy_linux_autostart_desktop_path() {
                let _ = std::fs::remove_file(legacy_path);
            }
            Ok(())
        } else {
            for desktop_path in [
                linux_autostart_desktop_path(),
                legacy_linux_autostart_desktop_path(),
            ]
            .into_iter()
            .flatten()
            {
                match std::fs::remove_file(&desktop_path) {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => {
                        return Err(err).with_context(|| {
                            format!("删除 XDG autostart 配置失败: {}", desktop_path.display())
                        });
                    }
                }
            }
            Ok(())
        }
    }

    #[cfg(not(any(windows, unix)))]
    {
        let _ = (enable, silent_start);
        anyhow::bail!("当前操作系统不支持开机自启配置")
    }
}
