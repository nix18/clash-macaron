use crate::dirs;
use crate::ipc::{IpcEndpoint, MihomoClient};
use anyhow::{Context, Result};
use cp_types::{AppConfig, ControledMihomoConfig, CoreVariant};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const MAX_CORE_LOG_FILE_BYTES: u64 = 10 * 1024 * 1024;

static IPC_INSTANCE_SEQ: AtomicU32 = AtomicU32::new(1);

fn binary_filename(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_string()
    }
}

/// Pure helper searching an ordered list of directories for the requested `CoreVariant` binary.
pub fn locate_core_binary_in_dirs(
    variant: CoreVariant,
    search_dirs: &[PathBuf],
) -> Option<PathBuf> {
    let primary_name = binary_filename(variant.executable_stem());
    for dir in search_dirs {
        let candidate = dir.join(&primary_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    // Fallback to `mihomo-specific` or plain `mihomo` if specific variant binary is absent
    let fallback_stems: &[&str] = match variant {
        CoreVariant::Mihomo => &["mihomo-specific"],
        CoreVariant::MihomoSpecific | CoreVariant::MihomoAlpha | CoreVariant::MihomoSmart => {
            &["mihomo"]
        }
    };
    for stem in fallback_stems {
        let fname = binary_filename(stem);
        for dir in search_dirs {
            let candidate = dir.join(&fname);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    None
}

/// Builds candidate sidecar directories relative to `exe_dir` (and optional `cwd`), including
/// ancestor `resources/sidecar` (output of `scripts/prepare-rust-sidecar.mjs`) and `extra/sidecar`.
pub(crate) fn collect_sidecar_candidate_dirs(
    exe_dir: Option<&Path>,
    cwd: Option<&Path>,
    data_dir: &Path,
) -> Vec<PathBuf> {
    let mut candidate_dirs = Vec::new();
    fn push_unique_if_dir(out: &mut Vec<PathBuf>, p: PathBuf) {
        if p.is_dir() && !out.contains(&p) {
            out.push(p);
        }
    }

    if let Some(dir) = exe_dir {
        candidate_dirs.push(dir.join("resources").join("sidecar"));
        candidate_dirs.push(dir.join("sidecar"));
        // macOS `.app` bundle layout: `Contents/MacOS/clash-party` -> `Contents/Resources/sidecar`
        if let Some(contents_dir) = dir.parent() {
            push_unique_if_dir(
                &mut candidate_dirs,
                contents_dir.join("Resources").join("sidecar"),
            );
        }
        // Helpful when running directly from `rust-gui/target/{debug,release}` in repository checkout
        for ancestor in dir.ancestors().take(6) {
            push_unique_if_dir(
                &mut candidate_dirs,
                ancestor.join("resources").join("sidecar"),
            );
            push_unique_if_dir(&mut candidate_dirs, ancestor.join("extra").join("sidecar"));
        }
    }

    if let Some(current) = cwd {
        for ancestor in current.ancestors().take(5) {
            push_unique_if_dir(
                &mut candidate_dirs,
                ancestor.join("resources").join("sidecar"),
            );
            push_unique_if_dir(&mut candidate_dirs, ancestor.join("extra").join("sidecar"));
        }
    }

    let cores = dirs::cores_dir(data_dir);
    if !candidate_dirs.contains(&cores) {
        candidate_dirs.push(cores);
    }

    candidate_dirs
}

/// Searches for the Mihomo executable in priority order:
/// 1. `<exe_dir>/resources/sidecar/{mihomo|mihomo-alpha|mihomo-smart}(.exe)` (plus ancestor `resources/sidecar` & `extra/sidecar`)
/// 2. `<data_dir>/cores/{stem}(.exe)`
/// 3. System `PATH`
pub fn locate_core_binary(data_dir: &Path, variant: CoreVariant) -> Option<PathBuf> {
    let exe_path = std::env::current_exe().ok();
    let exe_dir = exe_path.as_deref().and_then(Path::parent);
    let cwd = std::env::current_dir().ok();
    let mut candidate_dirs = collect_sidecar_candidate_dirs(exe_dir, cwd.as_deref(), data_dir);

    if let Some(path_os) = std::env::var_os("PATH") {
        for entry in std::env::split_paths(&path_os) {
            if !entry.as_os_str().is_empty() && !candidate_dirs.contains(&entry) {
                candidate_dirs.push(entry);
            }
        }
    }

    locate_core_binary_in_dirs(variant, &candidate_dirs)
}

fn configure_hidden_command(cmd: &mut Command) {
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let _ = cmd;
}

/// Runs static configuration pre-flight check: `mihomo -t -d <work_dir> -f <config_path>`.
/// Terminates and reaps the validator child process if the check exceeds `timeout_dur`.
pub async fn validate_config_with_core_timeout(
    core_binary: &Path,
    work_dir: &Path,
    config_path: &Path,
    timeout_dur: Duration,
) -> Result<()> {
    dirs::sync_bundled_geo_files_to_work_dir(work_dir);

    let mut cmd = Command::new(core_binary);
    configure_hidden_command(&mut cmd);
    cmd.kill_on_drop(true)
        .arg("-t")
        .arg("-d")
        .arg(work_dir)
        .arg("-f")
        .arg(config_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .with_context(|| format!("启动内核预检失败: {}", core_binary.display()))?;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let wait_res = tokio::time::timeout(timeout_dur, async {
        let out_fut = async {
            let mut buf = Vec::new();
            if let Some(ref mut out) = stdout_pipe {
                let _ = out.read_to_end(&mut buf).await;
            }
            buf
        };
        let err_fut = async {
            let mut buf = Vec::new();
            if let Some(ref mut err) = stderr_pipe {
                let _ = err.read_to_end(&mut buf).await;
            }
            buf
        };
        let (stdout_bytes, stderr_bytes) = tokio::join!(out_fut, err_fut);
        let status = child.wait().await?;
        Ok::<_, std::io::Error>((status, stdout_bytes, stderr_bytes))
    })
    .await;

    let (status, stdout_bytes, stderr_bytes) = match wait_res {
        Ok(Ok(triple)) => triple,
        Ok(Err(io_err)) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(io_err)
                .with_context(|| format!("等待内核预检进程失败: {}", core_binary.display()));
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            anyhow::bail!("执行 mihomo -t 配置静态预检超时");
        }
    };

    if !status.success() {
        let stdout = String::from_utf8_lossy(&stdout_bytes);
        let stderr = String::from_utf8_lossy(&stderr_bytes);
        let combined = format!("{} {}", stdout.trim(), stderr.trim());
        anyhow::bail!("Mihomo 配置文件静态预检未通过: {}", combined.trim());
    }

    Ok(())
}

/// Runs static configuration pre-flight check (`12s` timeout): `mihomo -t -d <work_dir> -f <config_path>`.
pub async fn validate_config_with_core(
    core_binary: &Path,
    work_dir: &Path,
    config_path: &Path,
) -> Result<()> {
    validate_config_with_core_timeout(core_binary, work_dir, config_path, Duration::from_secs(12))
        .await
}

#[cfg(unix)]
fn current_euid() -> u32 {
    // SAFETY: `geteuid` is a thread-safe POSIX syscall with no pointer arguments.
    unsafe { libc::geteuid() }
}

#[cfg(unix)]
pub(crate) fn prepare_secure_unix_socket_dir(dir: &Path, euid: u32) -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

    match fs::symlink_metadata(dir) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .with_context(|| format!("创建 Unix Socket 安全目录失败: {}", dir.display()))?;
        }
        Err(err) => {
            return Err(err)
                .with_context(|| format!("检查 Unix Socket 目录状态失败: {}", dir.display()));
        }
    }

    let meta = fs::symlink_metadata(dir)
        .with_context(|| format!("读取 Unix Socket 目录元数据失败: {}", dir.display()))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        anyhow::bail!(
            "Unix Socket 目录不是安全真实目录（拒绝符号链接或非目录）: {}",
            dir.display()
        );
    }
    if meta.uid() != euid {
        anyhow::bail!(
            "Unix Socket 目录属主不匹配 (expected uid={}, actual uid={}): {}",
            euid,
            meta.uid(),
            dir.display()
        );
    }
    if (meta.mode() & 0o077) != 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .with_context(|| format!("收敛 Unix Socket 目录 0o700 权限失败: {}", dir.display()))?;
    }
    Ok(())
}

#[cfg(unix)]
fn resolve_managed_unix_socket_dir(euid: u32) -> Result<PathBuf> {
    use std::os::unix::fs::MetadataExt;

    if let Some(xdg_runtime) = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        let xdg_valid = fs::symlink_metadata(&xdg_runtime).is_ok_and(|m| {
            !m.file_type().is_symlink() && m.file_type().is_dir() && m.uid() == euid
        });
        if xdg_valid {
            let candidate = xdg_runtime.join("mihomo-party");
            if prepare_secure_unix_socket_dir(&candidate, euid).is_ok() {
                return Ok(candidate);
            }
        }
    }

    let fallback = PathBuf::from(format!("/tmp/mihomo-party-{euid}"));
    prepare_secure_unix_socket_dir(&fallback, euid)?;
    Ok(fallback)
}

#[cfg(unix)]
pub(crate) fn is_trusted_unix_socket(path: &Path, euid: u32) -> bool {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_socket() {
        return false;
    }
    let uid = meta.uid();
    uid == euid || uid == 0
}

/// Generates a unique IPC endpoint for a newly spawned local Mihomo child process.
pub fn build_managed_ipc_endpoint() -> Result<IpcEndpoint> {
    let pid = std::process::id();
    let seq = IPC_INSTANCE_SEQ.fetch_add(1, Ordering::Relaxed);

    #[cfg(windows)]
    {
        let role = if crate::platform::is_process_elevated() {
            "admin"
        } else {
            "user"
        };
        let pipe = format!(r"\\.\pipe\MihomoParty\mihomo-rust-{role}-{pid}-{seq}");
        Ok(IpcEndpoint::NamedPipe(pipe))
    }

    #[cfg(unix)]
    {
        let euid = current_euid();
        let sock_dir = resolve_managed_unix_socket_dir(euid)?;
        let sock = sock_dir.join(format!("mihomo-rust-{pid}-{seq}.sock"));
        Ok(IpcEndpoint::UnixSocket(sock))
    }

    #[cfg(not(any(windows, unix)))]
    {
        let _ = (pid, seq);
        Ok(IpcEndpoint::Http {
            base_url: "http://127.0.0.1:19090".to_string(),
            secret: None,
        })
    }
}

/// Discovers any already-running upstream Clash Party or Mihomo instance on this machine
/// (via Windows Named Pipe `\\.\pipe\MihomoParty\*`, Unix Socket `$XDG_RUNTIME_DIR/mihomo-party/*.sock`
/// or `/tmp/mihomo-party-*.sock`, or `external-controller` HTTP port) so we can safely attach
/// without disrupting active proxy traffic.
pub async fn discover_existing_mihomo(
    mihomo_cfg: &ControledMihomoConfig,
) -> Option<(MihomoClient, String)> {
    let mut candidates: Vec<IpcEndpoint> = Vec::new();

    #[cfg(windows)]
    {
        if let Ok(entries) = fs::read_dir(r"\\.\pipe\") {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let lower = name.to_ascii_lowercase();
                if lower.starts_with("mihomoparty\\")
                    || lower.starts_with("mihomoparty/")
                    || lower.contains("mihomo")
                {
                    let full_pipe = format!(r"\\.\pipe\{name}");
                    candidates.push(IpcEndpoint::NamedPipe(full_pipe));
                }
            }
        }
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        let euid = current_euid();
        let mut scan_dirs: Vec<(PathBuf, bool)> = Vec::new();
        if let Some(xdg_runtime) = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            scan_dirs.push((xdg_runtime.join("mihomo-party"), true));
        }
        scan_dirs.push((PathBuf::from(format!("/tmp/mihomo-party-{euid}")), true));
        if euid != 0 {
            scan_dirs.push((PathBuf::from("/tmp/mihomo-party-0"), true));
        }
        scan_dirs.push((PathBuf::from("/tmp"), false));

        for (dir_path, dedicated_dir) in scan_dirs {
            if dedicated_dir {
                let dir_trusted = fs::symlink_metadata(&dir_path).is_ok_and(|m| {
                    !m.file_type().is_symlink()
                        && m.file_type().is_dir()
                        && (m.uid() == euid || m.uid() == 0)
                });
                if !dir_trusted {
                    continue;
                }
            }

            if let Ok(entries) = fs::read_dir(&dir_path) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let is_sock_ext = Path::new(&name)
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("sock"));
                    if !is_sock_ext {
                        continue;
                    }
                    if !dedicated_dir
                        && name != "mihomo-party.sock"
                        && !name.starts_with("mihomo-party-")
                    {
                        continue;
                    }
                    let sock_path = entry.path();
                    if is_trusted_unix_socket(&sock_path, euid)
                        && !candidates
                            .iter()
                            .any(|ep| matches!(ep, IpcEndpoint::UnixSocket(p) if p == &sock_path))
                    {
                        candidates.push(IpcEndpoint::UnixSocket(sock_path));
                    }
                }
            }
        }
    }

    if let Some(ext_ctl) = mihomo_cfg
        .external_controller
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        if let Some(ep) = IpcEndpoint::parse(ext_ctl, mihomo_cfg.secret.clone()) {
            candidates.push(ep);
        }
    }

    for endpoint in candidates {
        let client = MihomoClient::new(endpoint);
        if let Ok(Ok(version)) =
            tokio::time::timeout(Duration::from_millis(1_500), client.get_version()).await
        {
            tracing::info!(
                endpoint = %client.endpoint().display_name(),
                version = %version,
                "discovered and attached to running Mihomo instance"
            );
            return Some((client, version));
        }
    }

    None
}

pub(crate) fn spawn_core_log_forwarder_with_limit<R>(
    mut reader: R,
    log_file_path: PathBuf,
    written_counter: Arc<AtomicU64>,
    max_bytes: u64,
) -> tokio::task::JoinHandle<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut file_opt = if written_counter.load(Ordering::Relaxed) < max_bytes {
            tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_file_path)
                .await
                .ok()
        } else {
            None
        };

        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    if let Some(f) = file_opt.as_mut() {
                        let prev = written_counter.load(Ordering::Relaxed);
                        if prev < max_bytes {
                            let remaining = (max_bytes - prev).min(buf.len() as u64) as usize;
                            let to_write = n.min(remaining);
                            if f.write_all(&buf[..to_write]).await.is_ok() {
                                written_counter.fetch_add(to_write as u64, Ordering::Relaxed);
                            } else {
                                file_opt = None;
                            }
                            if to_write < n {
                                if let Some(mut finished_file) = file_opt.take() {
                                    let _ = finished_file.flush().await;
                                }
                            }
                        } else if let Some(mut finished_file) = file_opt.take() {
                            let _ = finished_file.flush().await;
                        }
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        if let Some(mut f) = file_opt.take() {
            let _ = f.flush().await;
        }
    })
}

fn spawn_core_log_forwarder<R>(reader: R, log_file_path: PathBuf, written_counter: Arc<AtomicU64>)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    std::mem::drop(spawn_core_log_forwarder_with_limit(
        reader,
        log_file_path,
        written_counter,
        MAX_CORE_LOG_FILE_BYTES,
    ));
}

/// Manages either a safely-attached external Mihomo instance or a locally spawned child process.
pub struct CoreProcessManager {
    managed_child: Option<Child>,
    active_client: Option<MihomoClient>,
    attached_external: bool,
    allow_attach: bool,
    #[cfg(unix)]
    managed_unix_socket: Option<PathBuf>,
}

impl Default for CoreProcessManager {
    fn default() -> Self {
        Self::new()
    }
}

impl CoreProcessManager {
    pub fn new() -> Self {
        Self::with_allow_attach(true)
    }

    pub fn with_allow_attach(allow_attach: bool) -> Self {
        Self {
            managed_child: None,
            active_client: None,
            attached_external: false,
            allow_attach,
            #[cfg(unix)]
            managed_unix_socket: None,
        }
    }

    pub fn client(&self) -> Option<&MihomoClient> {
        self.active_client.as_ref()
    }

    pub fn is_attached_external(&self) -> bool {
        self.attached_external
    }

    /// Connects to an existing Mihomo instance if `allow_attach` is true, or spawns a managed local process.
    pub async fn connect_or_start(
        &mut self,
        data_dir: &Path,
        app_cfg: &AppConfig,
        mihomo_cfg: &ControledMihomoConfig,
        compiled_config: &Path,
        allow_attach: bool,
    ) -> Result<(MihomoClient, String)> {
        self.allow_attach = allow_attach;
        if allow_attach && self.managed_child.is_none() {
            if let Some((client, version)) = discover_existing_mihomo(mihomo_cfg).await {
                self.active_client = Some(client.clone());
                self.attached_external = true;
                return Ok((client, version));
            }
        }

        self.spawn_managed_core(data_dir, app_cfg.core, compiled_config)
            .await
    }

    /// Performs a safe configuration reload or full process restart without risking broken configs.
    pub async fn reload_or_restart(
        &mut self,
        data_dir: &Path,
        app_cfg: &AppConfig,
        mihomo_cfg: &ControledMihomoConfig,
        compiled_config: &Path,
        force_process_restart: bool,
    ) -> Result<(MihomoClient, String)> {
        dirs::sync_bundled_geo_files(data_dir);
        let work_dir = dirs::work_dir(data_dir);

        // Pre-flight check whenever local binary is available so we never feed broken YAML to a live core
        if let Some(core_bin) = locate_core_binary(data_dir, app_cfg.core) {
            validate_config_with_core(&core_bin, &work_dir, compiled_config).await?;
        }

        // If attached to an external core, hot-reload via REST rather than killing the user's external process
        if self.attached_external {
            if let Some(client) = self.active_client.clone() {
                if let Ok(ver) = client.get_version().await {
                    client.reload_configs(true, compiled_config).await?;
                    return Ok((client, ver));
                }
            }
            self.attached_external = false;
            self.active_client = None;
        }

        if !force_process_restart {
            if let Some(client) = self.active_client.clone() {
                if self.is_managed_child_alive() {
                    if let Ok(ver) = client.get_version().await {
                        client.reload_configs(true, compiled_config).await?;
                        return Ok((client, ver));
                    }
                }
            } else if self.allow_attach {
                if let Some((client, ver)) = discover_existing_mihomo(mihomo_cfg).await {
                    client.reload_configs(true, compiled_config).await?;
                    self.active_client = Some(client.clone());
                    self.attached_external = true;
                    return Ok((client, ver));
                }
            }
        }

        self.spawn_managed_core(data_dir, app_cfg.core, compiled_config)
            .await
    }

    fn is_managed_child_alive(&mut self) -> bool {
        let Some(child) = self.managed_child.as_mut() else {
            return false;
        };
        matches!(child.try_wait(), Ok(None))
    }

    async fn spawn_managed_core(
        &mut self,
        data_dir: &Path,
        variant: CoreVariant,
        compiled_config: &Path,
    ) -> Result<(MihomoClient, String)> {
        let core_bin = locate_core_binary(data_dir, variant).with_context(|| {
            format!(
                "未找到 Mihomo 内核可执行文件 '{}'（已检索 sidecar、cores 目录及系统 PATH）",
                variant.executable_stem()
            )
        })?;

        dirs::sync_bundled_geo_files(data_dir);
        let work_dir = dirs::work_dir(data_dir);
        validate_config_with_core(&core_bin, &work_dir, compiled_config).await?;

        // Stop any previous managed child only AFTER pre-flight validation succeeded
        self.stop_managed().await;

        let endpoint = build_managed_ipc_endpoint()?;

        #[cfg(unix)]
        if let IpcEndpoint::UnixSocket(ref sock_path) = endpoint {
            let _ = fs::remove_file(sock_path);
            self.managed_unix_socket = Some(sock_path.clone());
        }

        #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
        let mut std_cmd = std::process::Command::new(&core_bin);
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::process::CommandExt;
            let parent_pid = unsafe { libc::getpid() };
            // SAFETY: `prctl(PR_SET_PDEATHSIG, SIGTERM)` and `getppid` are async-signal-safe
            // syscalls invoked in the forked child before `exec` to prevent orphan cores on abort.
            unsafe {
                std_cmd.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::getppid() != parent_pid {
                        libc::_exit(1);
                    }
                    Ok(())
                });
            }
        }

        let mut cmd = Command::from(std_cmd);
        configure_hidden_command(&mut cmd);
        cmd.arg("-d").arg(&work_dir).arg("-f").arg(compiled_config);

        match &endpoint {
            #[cfg(windows)]
            IpcEndpoint::NamedPipe(pipe) => {
                cmd.arg("-ext-ctl-pipe").arg(pipe);
            }
            #[cfg(unix)]
            IpcEndpoint::UnixSocket(sock) => {
                cmd.arg("-ext-ctl-unix").arg(sock);
            }
            IpcEndpoint::Http { base_url, .. } => {
                let bind = base_url
                    .trim_start_matches("http://")
                    .trim_start_matches("https://");
                cmd.arg("-ext-ctl").arg(bind);
            }
        }

        cmd.kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .with_context(|| format!("拉起 Mihomo 内核进程失败: {}", core_bin.display()))?;

        let today = chrono::Local::now().format("%Y-%m-%d");
        let core_log_path = dirs::logs_dir(data_dir).join(format!("core-{today}.log"));
        let initial_log_len = fs::metadata(&core_log_path).map(|m| m.len()).unwrap_or(0);
        let written_counter = Arc::new(AtomicU64::new(initial_log_len));
        if let Some(stdout) = child.stdout.take() {
            spawn_core_log_forwarder(stdout, core_log_path.clone(), Arc::clone(&written_counter));
        }
        if let Some(stderr) = child.stderr.take() {
            spawn_core_log_forwarder(stderr, core_log_path, written_counter);
        }

        let client = MihomoClient::new(endpoint);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);

        loop {
            if let Some(status) = child.try_wait().context("检查 Mihomo 子进程状态失败")? {
                anyhow::bail!("Mihomo 内核进程启动后异常退出 (status={status})");
            }

            if let Ok(version) = client.get_version().await {
                self.managed_child = Some(child);
                self.active_client = Some(client.clone());
                self.attached_external = false;
                return Ok((client, version));
            }

            if tokio::time::Instant::now() >= deadline {
                let _ = child.kill().await;
                anyhow::bail!("等待 Mihomo 内核 IPC 控制端点就绪超时 (10s)");
            }

            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    }

    /// Terminates ONLY a locally spawned child process; never touches an externally attached Clash Party core.
    pub async fn stop_managed(&mut self) {
        if let Some(mut child) = self.managed_child.take() {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
        }
        if !self.attached_external {
            self.active_client = None;
        }

        #[cfg(unix)]
        if let Some(sock_path) = self.managed_unix_socket.take() {
            let _ = fs::remove_file(sock_path);
        }
    }
}
