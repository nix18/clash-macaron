use crate::dirs;
use crate::ipc::{IpcEndpoint, MihomoClient};
use anyhow::{Context, Result};
use cp_types::{AppConfig, ControledMihomoConfig, CoreVariant};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio::io::AsyncReadExt;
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

pub fn is_clash_rs_binary(path: &Path) -> bool {
    path.file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|stem| stem.eq_ignore_ascii_case("clash-rs"))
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

    // `Mihomo` falls back only to `mihomo-specific`; `ClashRs` is strictly opt-in
    // (never silently hijacking `Mihomo` without Clash RS config adaptations and UI gating).
    let fallback_stems: &[&str] = match variant {
        CoreVariant::Mihomo => &["mihomo-specific"],
        CoreVariant::ClashRs => &[],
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

/// Builds candidate core binary directories prioritizing `<data_dir>/cores` (user-installed
/// `mihomo-specific` or upgraded cores) FIRST, followed by bundled sidecar directories relative
/// to `exe_dir` and `cwd` (`resources/sidecar`, `sidecar`, macOS `Contents/Resources/sidecar`,
/// and ancestor `resources/sidecar` / `extra/sidecar`).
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

    // Check `<data_dir>/cores` FIRST so `mihomo-specific` and user-upgraded cores take precedence
    let cores = dirs::cores_dir(data_dir);
    candidate_dirs.push(cores);

    if let Some(dir) = exe_dir {
        for sidecar in [dir.join("resources").join("sidecar"), dir.join("sidecar")] {
            if !candidate_dirs.contains(&sidecar) {
                candidate_dirs.push(sidecar);
            }
        }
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

    candidate_dirs
}

/// Searches for the Mihomo executable in priority order:
/// 1. `<data_dir>/cores/{stem}(.exe)` (including `mihomo-specific` and user-downloaded cores)
/// 2. `<exe_dir>/resources/sidecar/{mihomo|mihomo-alpha|mihomo-smart}(.exe)` (plus ancestor `resources/sidecar` & `extra/sidecar`)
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

/// Builds strictly app-controlled candidate core binary directories (`<data_dir>/cores` and
/// bundled `sidecar/` dirs directly adjacent to the executable or `.app/Contents/Resources/sidecar`).
/// Never inspects `cwd`, arbitrary ancestor directories, or system `PATH`.
/// Used for privileged operations (macOS `setuid root`, Linux `cap_net_admin`, Windows firewall)
/// and opt-in core installation checks.
pub(crate) fn collect_privileged_sidecar_candidate_dirs(
    exe_dir: Option<&Path>,
    data_dir: &Path,
) -> Vec<PathBuf> {
    let mut candidate_dirs = Vec::new();
    fn push_unique_if_dir(out: &mut Vec<PathBuf>, p: PathBuf) {
        if p.is_dir() && !out.contains(&p) {
            out.push(p);
        }
    }

    candidate_dirs.push(dirs::cores_dir(data_dir));

    if let Some(dir) = exe_dir {
        for sidecar in [dir.join("resources").join("sidecar"), dir.join("sidecar")] {
            push_unique_if_dir(&mut candidate_dirs, sidecar);
        }
        // macOS `.app` bundle layout: `Contents/MacOS/clash-macaron` -> `Contents/Resources/sidecar`
        if let Some(contents_dir) = dir.parent() {
            if contents_dir
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("Contents"))
            {
                push_unique_if_dir(
                    &mut candidate_dirs,
                    contents_dir.join("Resources").join("sidecar"),
                );
            }
        }
    }

    candidate_dirs
}

/// Searches ONLY strictly app-controlled directories (`<data_dir>/cores` and bundled `sidecar/`
/// dirs next to the executable / inside `.app/Contents/Resources/sidecar`), never `cwd`,
/// arbitrary ancestor directories, or system `PATH`.
pub(crate) fn locate_core_binary_app_dirs_only(
    data_dir: &Path,
    variant: CoreVariant,
) -> Option<PathBuf> {
    let exe_path = std::env::current_exe().ok();
    let exe_dir = exe_path.as_deref().and_then(Path::parent);
    let candidate_dirs = collect_privileged_sidecar_candidate_dirs(exe_dir, data_dir);
    locate_core_binary_in_dirs(variant, &candidate_dirs)
}

/// Searches ONLY bundled sidecar directories adjacent to the executable (excluding
/// `<data_dir>/cores`) for the exact primary binary of `variant` with NO fallback to `mihomo`.
/// Returns `None` for `CoreVariant::MihomoSpecific`.
pub(crate) fn locate_bundled_sidecar_binary(
    data_dir: &Path,
    variant: CoreVariant,
) -> Option<PathBuf> {
    if variant == CoreVariant::MihomoSpecific {
        return None;
    }
    let exe_path = std::env::current_exe().ok();
    let exe_dir = exe_path.as_deref().and_then(Path::parent);
    let cores_dir = dirs::cores_dir(data_dir);
    let primary_name = binary_filename(variant.executable_stem());
    for dir in collect_privileged_sidecar_candidate_dirs(exe_dir, data_dir) {
        if dir == cores_dir {
            continue;
        }
        let candidate = dir.join(&primary_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Decides whether a bundled sidecar binary of the same `variant` is strictly newer than a
/// user-installed binary in `<data_dir>/cores`, honoring explicit historical pins and Clash RS
/// repo source selection.
pub(crate) fn should_prefer_bundled_sidecar_over_user_core(
    variant: CoreVariant,
    clash_rs_source: cp_types::ClashRsRepoSource,
    clash_rs_pinned: bool,
    user_ver: &str,
    sidecar_ver: &str,
    app_upgraded: bool,
    sidecar_newer_mtime: bool,
) -> bool {
    match variant {
        CoreVariant::MihomoSpecific => false,
        CoreVariant::ClashRs => {
            if clash_rs_pinned || clash_rs_source != cp_types::ClashRsRepoSource::Fork {
                return false;
            }
            cp_types::compare_core_version_tuple(user_ver, sidecar_ver)
                == Some(std::cmp::Ordering::Less)
        }
        CoreVariant::Mihomo => {
            cp_types::compare_core_version_tuple(user_ver, sidecar_ver)
                == Some(std::cmp::Ordering::Less)
        }
        CoreVariant::MihomoAlpha | CoreVariant::MihomoSmart => {
            if let Some(ord) = cp_types::compare_core_version_tuple(user_ver, sidecar_ver) {
                return ord == std::cmp::Ordering::Less;
            }
            let user_norm = cp_types::normalize_core_version(user_ver);
            let sidecar_norm = cp_types::normalize_core_version(sidecar_ver);
            if user_norm.is_empty()
                || user_norm == "unknown"
                || sidecar_norm.is_empty()
                || sidecar_norm == "unknown"
            {
                return false;
            }
            app_upgraded
                && !cp_types::core_versions_match(user_ver, sidecar_ver)
                && sidecar_newer_mtime
        }
    }
}

#[derive(Debug, Clone)]
pub struct SidecarReconcileOutcome {
    pub user_version: String,
    pub sidecar_version: String,
    pub sidecar_path: PathBuf,
}

#[derive(Debug, Clone)]
pub(crate) struct PendingSidecarReconcile {
    pub user_path: PathBuf,
    pub sidecar_path: PathBuf,
    pub user_version: String,
    pub sidecar_version: String,
}

/// Returns `true` when `name` is a staging temp file created by this very process
/// (`clash-rs.<pid>.<nonce>.tmp[.exe]`), which may belong to an in-flight update.
fn is_own_process_staging_tmp(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("clash-rs.") else {
        return false;
    };
    let Some((pid, _)) = rest.split_once('.') else {
        return false;
    };
    pid.parse::<u32>().ok() == Some(std::process::id())
}

/// Best-effort startup cleanup for `<data_dir>/cores`:
/// - restores `<target>.bak` back to `<target>` when an interrupted commit left the target
///   missing (crash between backing up the old core and moving the new one into place);
/// - removes orphaned `<stem>.stale.<pid>` files left behind when retiring a previously running
///   Windows executable;
/// - removes orphaned `*.tmp` / `*.tmp.exe` staging files left by an interrupted or failed core
///   update (e.g. `clash-rs.<pid>.<nonce>.tmp.exe` or `mihomo-specific.tmp.exe`), never the
///   staging files of the current process.
///
/// Called once during real app startup (before any new staging begins). Never follows symlinks.
pub fn cleanup_stale_user_cores(data_dir: &Path) {
    let cores_dir = dirs::cores_dir(data_dir);

    // Recover an interrupted commit: `<target>` was renamed to `<target>.bak` but the new binary
    // never landed in `<target>`.
    for stem in ["clash-rs", "mihomo-specific"] {
        let target = cores_dir.join(binary_filename(stem));
        let mut bak_os = target.as_os_str().to_os_string();
        bak_os.push(".bak");
        let bak = PathBuf::from(bak_os);
        if !target.exists()
            && fs::symlink_metadata(&bak).is_ok_and(|meta| meta.file_type().is_file())
        {
            let _ = fs::rename(&bak, &target);
        }
    }

    let Ok(entries) = fs::read_dir(&cores_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let is_stale = name_str.contains(".stale.");
        let is_orphan_tmp = (name_str.ends_with(".tmp") || name_str.ends_with(".tmp.exe"))
            && !is_own_process_staging_tmp(name_str);
        if !is_stale && !is_orphan_tmp {
            continue;
        }
        let path = entry.path();
        if fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_file()) {
            let _ = fs::remove_file(&path);
        }
    }
}

pub(crate) async fn probe_newer_bundled_sidecar_paths(
    user_path: &Path,
    sidecar_path: &Path,
    variant: CoreVariant,
    clash_rs_source: cp_types::ClashRsRepoSource,
    clash_rs_pinned: bool,
    app_upgraded: bool,
) -> Option<PendingSidecarReconcile> {
    if variant == CoreVariant::MihomoSpecific {
        return None;
    }
    if variant == CoreVariant::ClashRs
        && (clash_rs_pinned || clash_rs_source != cp_types::ClashRsRepoSource::Fork)
    {
        return None;
    }
    if !user_path.is_file() || !sidecar_path.is_file() {
        return None;
    }
    let same_path = match (fs::canonicalize(user_path), fs::canonicalize(sidecar_path)) {
        (Ok(u), Ok(s)) => u == s,
        _ => user_path == sidecar_path,
    };
    if same_path {
        return None;
    }

    let (user_probe, sidecar_probe) = tokio::join!(
        crate::updater::smoke_test_core_binary(user_path),
        crate::updater::smoke_test_core_binary(sidecar_path),
    );
    let (Ok(user_ver), Ok(sidecar_ver)) = (user_probe, sidecar_probe) else {
        return None;
    };

    let sidecar_newer_mtime = match (
        fs::metadata(sidecar_path).and_then(|m| m.modified()),
        fs::metadata(user_path).and_then(|m| m.modified()),
    ) {
        (Ok(s_mtime), Ok(u_mtime)) => s_mtime > u_mtime,
        _ => false,
    };

    if !should_prefer_bundled_sidecar_over_user_core(
        variant,
        clash_rs_source,
        clash_rs_pinned,
        &user_ver,
        &sidecar_ver,
        app_upgraded,
        sidecar_newer_mtime,
    ) {
        return None;
    }

    Some(PendingSidecarReconcile {
        user_path: user_path.to_path_buf(),
        sidecar_path: sidecar_path.to_path_buf(),
        user_version: cp_types::normalize_core_version(&user_ver),
        sidecar_version: cp_types::normalize_core_version(&sidecar_ver),
    })
}

pub(crate) fn commit_sidecar_reconcile(
    pending: PendingSidecarReconcile,
) -> Option<SidecarReconcileOutcome> {
    let user_path = &pending.user_path;
    if let Err(remove_err) = fs::remove_file(user_path) {
        let mut stale_os = user_path.as_os_str().to_os_string();
        stale_os.push(format!(".stale.{}", std::process::id()));
        let stale_path = PathBuf::from(stale_os);
        let _ = fs::remove_file(&stale_path);
        match fs::rename(user_path, &stale_path) {
            Ok(()) => {
                let _ = fs::remove_file(&stale_path);
            }
            Err(rename_err) => {
                tracing::warn!(
                    user_path = %user_path.display(),
                    remove_error = %remove_err,
                    rename_error = %rename_err,
                    "failed to retire older user core binary in favor of bundled sidecar"
                );
                return None;
            }
        }
    }

    if !user_path.exists() {
        Some(SidecarReconcileOutcome {
            user_version: pending.user_version,
            sidecar_version: pending.sidecar_version,
            sidecar_path: pending.sidecar_path,
        })
    } else {
        None
    }
}

#[cfg(test)]
pub(crate) async fn reconcile_user_core_with_sidecar_paths(
    user_path: &Path,
    sidecar_path: &Path,
    variant: CoreVariant,
    clash_rs_source: cp_types::ClashRsRepoSource,
    clash_rs_pinned: bool,
    app_upgraded: bool,
) -> Option<SidecarReconcileOutcome> {
    let pending = probe_newer_bundled_sidecar_paths(
        user_path,
        sidecar_path,
        variant,
        clash_rs_source,
        clash_rs_pinned,
        app_upgraded,
    )
    .await?;
    commit_sidecar_reconcile(pending)
}

/// Probes whether the bundled sidecar for `variant` is strictly newer than `<data_dir>/cores/<stem>`
/// without modifying disk yet.
pub(crate) async fn probe_newer_bundled_sidecar(
    data_dir: &Path,
    variant: CoreVariant,
    clash_rs_source: cp_types::ClashRsRepoSource,
    clash_rs_pinned: bool,
    app_upgraded: bool,
) -> Option<PendingSidecarReconcile> {
    if variant == CoreVariant::MihomoSpecific {
        return None;
    }
    if variant == CoreVariant::ClashRs
        && (clash_rs_pinned || clash_rs_source != cp_types::ClashRsRepoSource::Fork)
    {
        return None;
    }
    let user_path = dirs::cores_dir(data_dir).join(binary_filename(variant.executable_stem()));
    if !user_path.is_file() {
        return None;
    }
    let sidecar_path = locate_bundled_sidecar_binary(data_dir, variant)?;
    probe_newer_bundled_sidecar_paths(
        &user_path,
        &sidecar_path,
        variant,
        clash_rs_source,
        clash_rs_pinned,
        app_upgraded,
    )
    .await
}

/// Compares a user-installed core binary in `<data_dir>/cores` against the bundled sidecar of the
/// same `variant`; if the bundled sidecar is strictly newer (and not overridden by a user pin or
/// non-Fork Clash RS source), retires the stale user binary so the bundled sidecar is launched.
pub async fn reconcile_user_core_with_newer_sidecar(
    data_dir: &Path,
    variant: CoreVariant,
    clash_rs_source: cp_types::ClashRsRepoSource,
    clash_rs_pinned: bool,
    app_upgraded: bool,
) -> Option<SidecarReconcileOutcome> {
    let pending = probe_newer_bundled_sidecar(
        data_dir,
        variant,
        clash_rs_source,
        clash_rs_pinned,
        app_upgraded,
    )
    .await?;
    commit_sidecar_reconcile(pending)
}

fn parent_dir_or_cores(data_dir: &Path, bin: Option<PathBuf>) -> PathBuf {
    bin.and_then(|p| {
        p.parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .map(Path::to_path_buf)
    })
    .unwrap_or_else(|| dirs::cores_dir(data_dir))
}

/// Pure helper resolving the active core directory from an explicit search directory list,
/// falling back to `<data_dir>/cores` when no binary is located.
#[cfg(test)]
pub(crate) fn resolve_active_core_dir_in_dirs(
    data_dir: &Path,
    variant: CoreVariant,
    search_dirs: &[PathBuf],
) -> PathBuf {
    parent_dir_or_cores(data_dir, locate_core_binary_in_dirs(variant, search_dirs))
}

/// Resolves the directory containing the currently located Mihomo core binary for `variant`,
/// falling back to `<data_dir>/cores` when no binary is located.
pub fn resolve_active_core_dir(data_dir: &Path, variant: CoreVariant) -> PathBuf {
    parent_dir_or_cores(data_dir, locate_core_binary(data_dir, variant))
}

/// Returns `true` if a user-installed `mihomo-specific(.exe)` binary exists inside `<data_dir>/cores`.
pub fn has_installed_specific_core(data_dir: &Path) -> bool {
    dirs::cores_dir(data_dir)
        .join(binary_filename("mihomo-specific"))
        .is_file()
}

/// Returns `true` if a `clash-rs(.exe)` binary is installed in strictly app-controlled
/// directories (`<data_dir>/cores` or bundled `sidecar/`), never `cwd` ancestors or `PATH`.
pub fn has_installed_clash_rs_core(data_dir: &Path) -> bool {
    locate_core_binary_app_dirs_only(data_dir, CoreVariant::ClashRs).is_some()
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
    let is_clash_rs = is_clash_rs_binary(core_binary);
    #[cfg(target_os = "macos")]
    precreate_user_owned_mihomo_cache_db(work_dir, is_clash_rs, core_binary);

    let mut cmd = Command::new(core_binary);
    configure_hidden_command(&mut cmd);
    if is_clash_rs {
        cmd.env("CLASH_RS_COMPATIBILITY_MODE", "1");
    }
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
fn current_egid() -> u32 {
    // SAFETY: `getegid` is a thread-safe POSIX syscall with no pointer arguments.
    unsafe { libc::getegid() }
}

#[cfg(unix)]
fn prepare_secure_unix_socket_dir_with_gid(dir: &Path, euid: u32, egid: u32) -> Result<bool> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};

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

    let c_dir = CString::new(dir.as_os_str().as_bytes())
        .with_context(|| format!("Unix Socket 目录路径包含非法 NUL 字节: {}", dir.display()))?;
    // Open with `O_DIRECTORY | O_NOFOLLOW` so ownership/permission checks and adjustments operate on
    // the exact directory inode without TOCTOU symlink swaps.
    let raw_fd = unsafe {
        libc::open(
            c_dir.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if raw_fd < 0 {
        let err = std::io::Error::last_os_error();
        if matches!(err.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) {
            anyhow::bail!(
                "Unix Socket 目录不是安全真实目录（拒绝符号链接或非目录）: {}",
                dir.display()
            );
        }
        return Err(err)
            .with_context(|| format!("打开 Unix Socket 安全目录失败: {}", dir.display()));
    }
    // SAFETY: `raw_fd >= 0` is a freshly opened owned file descriptor from `libc::open`.
    let dir_fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(dir_fd.as_raw_fd(), &mut st) } != 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("读取 Unix Socket 目录元数据失败: {}", dir.display()));
    }
    if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
        anyhow::bail!(
            "Unix Socket 目录不是安全真实目录（拒绝符号链接或非目录）: {}",
            dir.display()
        );
    }
    if st.st_uid != euid as libc::uid_t {
        anyhow::bail!(
            "Unix Socket 目录属主不匹配 (expected uid={}, actual uid={}): {}",
            euid,
            st.st_uid,
            dir.display()
        );
    }
    if (st.st_mode & 0o7777) != 0o700 && unsafe { libc::fchmod(dir_fd.as_raw_fd(), 0o700) } != 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("收敛 Unix Socket 目录 0o700 权限失败: {}", dir.display()));
    }

    // Align the directory group to `egid` so on macOS/BSD (where `/tmp` defaults to group `wheel`),
    // a `setuid root` core (`clash-rs`) creating sockets inside this `0700` directory assigns them
    // group `egid` (`staff`), letting `umask(0o007)` produce `0770 root:<egid>` sockets without
    // ever setting world-writable bits.
    let mut gid_aligned = st.st_gid == egid as libc::gid_t;
    if !gid_aligned {
        let rc = unsafe { libc::fchown(dir_fd.as_raw_fd(), libc::uid_t::MAX, egid as libc::gid_t) };
        if rc == 0 {
            gid_aligned = true;
        } else {
            let err = std::io::Error::last_os_error();
            tracing::warn!(
                dir = %dir.display(),
                expected_gid = egid,
                actual_gid = st.st_gid,
                error = %err,
                "failed to align Unix Socket directory group to current egid"
            );
        }
    }
    Ok(gid_aligned)
}

#[cfg(all(unix, test))]
pub(crate) fn prepare_secure_unix_socket_dir(dir: &Path, euid: u32) -> Result<()> {
    let _ = prepare_secure_unix_socket_dir_with_gid(dir, euid, current_egid())?;
    Ok(())
}

#[cfg(unix)]
fn resolve_managed_unix_socket_dir(euid: u32) -> Result<PathBuf> {
    use std::os::unix::fs::MetadataExt;

    let egid = current_egid();
    let mut unaligned_xdg: Option<PathBuf> = None;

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
            if let Ok(gid_aligned) = prepare_secure_unix_socket_dir_with_gid(&candidate, euid, egid)
            {
                if gid_aligned {
                    return Ok(candidate);
                }
                unaligned_xdg = Some(candidate);
            }
        }
    }

    let fallback = PathBuf::from(format!("/tmp/mihomo-party-{euid}"));
    match prepare_secure_unix_socket_dir_with_gid(&fallback, euid, egid) {
        Ok(true) => Ok(fallback),
        Ok(false) => Ok(unaligned_xdg.unwrap_or(fallback)),
        Err(err) => unaligned_xdg.ok_or(err),
    }
}

/// Ensures `dir` is a real non-symlink directory owned by `euid` with strict `0o700` permissions
/// and aligns its group to `egid` (best-effort) so files created inside by a `setuid root`
/// `clash-rs` core under `umask(0o007)` inherit the GUI user's primary group (`staff` on macOS)
/// and remain readable/writable on subsequent unprivileged launches.
#[cfg(unix)]
fn ensure_private_dir_0700(dir: &Path, euid: u32) -> Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};

    match fs::symlink_metadata(dir) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .with_context(|| format!("创建私有工作目录失败: {}", dir.display()))?;
        }
        Err(err) => {
            return Err(err).with_context(|| format!("检查私有目录状态失败: {}", dir.display()));
        }
    }

    let c_dir = CString::new(dir.as_os_str().as_bytes())
        .with_context(|| format!("目录路径包含非法 NUL 字节: {}", dir.display()))?;
    let raw_fd = unsafe {
        libc::open(
            c_dir.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if raw_fd < 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("拒绝非真实目录或符号链接: {}", dir.display()));
    }
    // SAFETY: `raw_fd >= 0` is a freshly opened owned file descriptor from `libc::open`.
    let dir_fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(dir_fd.as_raw_fd(), &mut st) } != 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("读取私有目录元数据失败: {}", dir.display()));
    }
    if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR || st.st_uid != euid as libc::uid_t {
        anyhow::bail!(
            "私有目录类型或属主校验失败 (expected uid={}, actual uid={}): {}",
            euid,
            st.st_uid,
            dir.display()
        );
    }
    if (st.st_mode & 0o7777) != 0o700 && unsafe { libc::fchmod(dir_fd.as_raw_fd(), 0o700) } != 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("收敛目录 0o700 权限失败: {}", dir.display()));
    }
    let egid = current_egid();
    if st.st_gid != egid as libc::gid_t {
        let _ = unsafe { libc::fchown(dir_fd.as_raw_fd(), libc::uid_t::MAX, egid as libc::gid_t) };
    }
    Ok(())
}

/// On macOS, before spawning a `setuid root` Mihomo core from an unprivileged GUI user, pre-creates
/// an absent `<work_dir>/cache.db` as an empty `0o600` file owned by the normal GUI user so Go's
/// `bbolt` initializes it in-place without leaving a `root:wheel 0600` cache file that would lock
/// out future pre-authorization launches. Skipped for `clash-rs` (which rejects 0-byte DB files).
#[cfg(target_os = "macos")]
fn precreate_user_owned_mihomo_cache_db(work_dir: &Path, is_clash_rs: bool, core_bin: &Path) {
    use std::os::unix::fs::OpenOptionsExt;

    if is_clash_rs
        || crate::platform::is_process_elevated()
        || !crate::platform::is_macos_binary_setuid_root(core_bin)
    {
        return;
    }
    if fs::create_dir_all(work_dir).is_err() {
        return;
    }
    let cache_path = work_dir.join("cache.db");
    if let Err(err) = fs::symlink_metadata(&cache_path) {
        if err.kind() == std::io::ErrorKind::NotFound {
            let _ = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&cache_path);
        }
    }
}

/// Returns `true` when `<data_dir>/work/cache.db` exists (or its parent cannot be read) yet the
/// current user lacks read/write access (e.g. `root:wheel 0600` left by a `setuid root` core).
pub fn is_work_cache_unreadable_by_current_user(data_dir: &Path) -> bool {
    let cache_path = dirs::work_dir(data_dir).join("cache.db");
    match fs::symlink_metadata(&cache_path) {
        Ok(meta) => {
            if !meta.file_type().is_file() {
                return false;
            }
            matches!(
                fs::OpenOptions::new().read(true).write(true).open(&cache_path),
                Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied
            )
        }
        Err(err) => err.kind() == std::io::ErrorKind::PermissionDenied,
    }
}

/// Path of the profile cache used by the managed core. Clash RS runs with
/// compatibility mode enabled and stores its cache as `clash-rs-cache.db`;
/// Mihomo variants use `cache.db`.
pub fn profile_cache_path(data_dir: &Path, variant: CoreVariant) -> PathBuf {
    let name = if variant.is_clash_rs() {
        "clash-rs-cache.db"
    } else {
        "cache.db"
    };
    dirs::work_dir(data_dir).join(name)
}

fn cache_file_unreadable_or_missing(cache_path: &Path) -> bool {
    match fs::symlink_metadata(cache_path) {
        Ok(meta) => {
            if !meta.file_type().is_file() || meta.len() == 0 {
                return true;
            }
            matches!(
                fs::OpenOptions::new().read(true).write(true).open(cache_path),
                Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied
            )
        }
        Err(_) => true,
    }
}

/// Returns `true` when the selected core's profile cache is missing, empty
/// (0 bytes), or unreadable by the current user — meaning the core cannot
/// restore prior selections on its own.
pub fn is_profile_cache_unreadable_or_missing(data_dir: &Path, variant: CoreVariant) -> bool {
    cache_file_unreadable_or_missing(&profile_cache_path(data_dir, variant))
}

/// Returns `true` when `<data_dir>/work/cache.db` is missing, empty (0 bytes), or unreadable by
/// the current user — meaning Mihomo cannot restore prior selections from `cache.db` on its own.
pub fn is_work_cache_unreadable_or_missing(data_dir: &Path) -> bool {
    cache_file_unreadable_or_missing(&dirs::work_dir(data_dir).join("cache.db"))
}

#[cfg(unix)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct UnixIpcPermContext {
    pub is_clash_rs: bool,
    pub bin_uid: u32,
    pub bin_mode: u32,
    pub sock_dir_uid: u32,
    pub sock_dir_gid: u32,
    pub sock_dir_mode: u32,
    pub euid: u32,
    pub egid: u32,
}

#[cfg(unix)]
pub(crate) const fn needs_group_writable_ipc_umask_from_meta(ctx: UnixIpcPermContext) -> bool {
    ctx.is_clash_rs
        && (ctx.bin_mode & 0o4000) != 0
        && ctx.bin_uid != ctx.euid
        && ctx.sock_dir_uid == ctx.euid
        && ctx.sock_dir_gid == ctx.egid
        && (ctx.sock_dir_mode & 0o7777) == 0o700
}

#[cfg(unix)]
fn needs_group_writable_ipc_umask(
    is_clash_rs: bool,
    core_bin: &Path,
    endpoint: &IpcEndpoint,
    euid: u32,
    egid: u32,
) -> bool {
    use std::os::unix::fs::MetadataExt;

    if !is_clash_rs {
        return false;
    }
    let IpcEndpoint::UnixSocket(sock_path) = endpoint else {
        return false;
    };
    let Some(sock_dir) = sock_path.parent() else {
        return false;
    };
    let Ok(bin_meta) = fs::metadata(core_bin) else {
        return false;
    };
    let Ok(dir_meta) = fs::symlink_metadata(sock_dir) else {
        return false;
    };
    if dir_meta.file_type().is_symlink() || !dir_meta.file_type().is_dir() {
        return false;
    }
    needs_group_writable_ipc_umask_from_meta(UnixIpcPermContext {
        is_clash_rs: true,
        bin_uid: bin_meta.uid(),
        bin_mode: bin_meta.mode(),
        sock_dir_uid: dir_meta.uid(),
        sock_dir_gid: dir_meta.gid(),
        sock_dir_mode: dir_meta.mode(),
        euid,
        egid,
    })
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

/// Persistent marker written to `<data_dir>/work/detached-core.json` during `QuitWithoutCore`
/// so the next GUI session reclaims the surviving Mihomo process as its own managed core
/// (`attached_external = false`) instead of treating it as an untouchable foreign process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetachedCoreMarker {
    pub endpoint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tun_suppressed: Option<bool>,
}

pub(crate) fn load_detached_core_marker(data_dir: &Path) -> Option<DetachedCoreMarker> {
    let path = dirs::detached_core_marker_path(data_dir);
    let raw = fs::read_to_string(&path).ok()?;
    serde_json::from_str::<DetachedCoreMarker>(&raw)
        .ok()
        .filter(|m| !m.endpoint.trim().is_empty())
}

pub(crate) fn save_detached_core_marker(
    data_dir: &Path,
    marker: &DetachedCoreMarker,
) -> Result<()> {
    let path = dirs::detached_core_marker_path(data_dir);
    let bytes =
        serde_json::to_vec_pretty(marker).context("failed to serialize DetachedCoreMarker")?;
    dirs::atomic_write(&path, &bytes)
}

pub(crate) fn remove_detached_core_marker(data_dir: &Path) {
    let _ = fs::remove_file(dirs::detached_core_marker_path(data_dir));
}

/// Probes and reclaims a previously detached core recorded in `<data_dir>/work/detached-core.json`,
/// removing the marker file once probed (whether alive and reclaimed, or stale and dead).
pub(crate) async fn try_reclaim_detached_core(
    data_dir: &Path,
) -> Option<(MihomoClient, String, DetachedCoreMarker)> {
    let marker = load_detached_core_marker(data_dir)?;
    let Some(endpoint) = IpcEndpoint::parse(&marker.endpoint, marker.secret.clone()) else {
        remove_detached_core_marker(data_dir);
        return None;
    };
    let client = MihomoClient::new(endpoint);
    if let Ok(Ok(version)) =
        tokio::time::timeout(Duration::from_millis(1_500), client.get_version()).await
    {
        remove_detached_core_marker(data_dir);
        tracing::info!(
            endpoint = %client.endpoint().display_name(),
            version = %version,
            pid = ?marker.pid,
            "reclaimed previously detached Mihomo core as managed instance"
        );
        Some((client, version, marker))
    } else {
        remove_detached_core_marker(data_dir);
        None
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

/// Opens `log_path` directly in append mode (rotating to `<log_path>.old` or truncating first when
/// size `>= max_bytes`) and clones the OS file handle for `(stdout, stderr)`.
/// Redirecting child stdio directly to OS file descriptors ensures a detached Go `mihomo` process
/// never receives `SIGPIPE` when the GUI process exits.
pub(crate) fn open_rotated_core_log_stdio(log_path: &Path, max_bytes: u64) -> (Stdio, Stdio) {
    if let Some(parent) = log_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if fs::metadata(log_path).is_ok_and(|m| m.len() >= max_bytes) {
        let mut rotated_os = log_path.as_os_str().to_os_string();
        rotated_os.push(".old");
        let rotated_path = PathBuf::from(rotated_os);
        let _ = fs::remove_file(&rotated_path);
        if fs::rename(log_path, &rotated_path).is_err() {
            let _ = fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(log_path);
        }
    }

    match fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
    {
        Ok(out_file) => match out_file.try_clone() {
            Ok(err_file) => (Stdio::from(out_file), Stdio::from(err_file)),
            Err(_) => (Stdio::from(out_file), Stdio::null()),
        },
        Err(_) => (Stdio::null(), Stdio::null()),
    }
}

async fn terminate_reclaimed_pid(pid: u32) {
    #[cfg(unix)]
    {
        if pid <= 1 || pid == std::process::id() {
            return;
        }
        let target = pid as libc::pid_t;
        // SAFETY: `kill` sends `SIGTERM`/`0`/`SIGKILL` to the PID previously recorded from our own
        // spawned `Child::id()` in `detached-core.json` and verified live over its dedicated IPC socket.
        unsafe {
            if libc::kill(target, libc::SIGTERM) == 0 {
                for _ in 0..25 {
                    if libc::kill(target, 0) != 0 {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(80)).await;
                }
                let _ = libc::kill(target, libc::SIGKILL);
            }
        }
    }

    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};

        const PROCESS_TERMINATE_RIGHT: u32 = 0x0001;
        const PROCESS_SYNCHRONIZE_RIGHT: u32 = 0x0010_0000;

        #[link(name = "kernel32")]
        extern "system" {
            fn OpenProcess(
                dw_desired_access: u32,
                b_inherit_handle: i32,
                dw_process_id: u32,
            ) -> HANDLE;
            fn TerminateProcess(h_process: HANDLE, u_exit_code: u32) -> i32;
            fn WaitForSingleObject(h_handle: HANDLE, dw_milliseconds: u32) -> u32;
        }

        if pid <= 4 || pid == std::process::id() {
            return;
        }
        // SAFETY: `pid` comes from our own `detached-core.json` verified via its unique Named Pipe;
        // handle is checked non-null and closed before returning.
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE_RIGHT | PROCESS_SYNCHRONIZE_RIGHT, 0, pid);
            if !handle.is_null() {
                let _ = TerminateProcess(handle, 0);
                let _ = WaitForSingleObject(handle, 2_000);
                CloseHandle(handle);
            }
        }
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
    }
}

#[cfg(test)]
pub(crate) fn spawn_core_log_forwarder_with_limit<R>(
    mut reader: R,
    log_file_path: PathBuf,
    written_counter: std::sync::Arc<std::sync::atomic::AtomicU64>,
    max_bytes: u64,
) -> tokio::task::JoinHandle<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    use tokio::io::AsyncWriteExt;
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

/// Manages either a safely-attached external Mihomo instance or a locally spawned/reclaimed child process.
pub struct CoreProcessManager {
    managed_child: Option<Child>,
    reclaimed_pid: Option<u32>,
    reclaimed_tun_suppressed: Option<bool>,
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
            reclaimed_pid: None,
            reclaimed_tun_suppressed: None,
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

    /// Returns the OS PID of the currently managed (spawned or reclaimed) core process, or `None`
    /// when stopped or attached to an external core.
    pub fn active_managed_pid(&self) -> Option<u32> {
        if self.attached_external {
            return None;
        }
        self.managed_child
            .as_ref()
            .and_then(Child::id)
            .or(self.reclaimed_pid)
    }

    pub fn take_reclaimed_tun_suppressed(&mut self) -> Option<bool> {
        self.reclaimed_tun_suppressed.take()
    }

    fn adopt_reclaimed_detached(&mut self, client: MihomoClient, marker: DetachedCoreMarker) {
        self.active_client = Some(client.clone());
        self.attached_external = false;
        self.reclaimed_pid = marker.pid.filter(|&p| p > 1 && p != std::process::id());
        self.reclaimed_tun_suppressed = marker.tun_suppressed;
        #[cfg(unix)]
        if let IpcEndpoint::UnixSocket(ref sock_path) = client.endpoint() {
            self.managed_unix_socket = Some(sock_path.clone());
        }
    }

    /// Reclaims and immediately stops a previously detached own core so a newer bundled sidecar
    /// can cleanly replace a locked `<data_dir>/cores/<stem>` binary and launch fresh.
    pub(crate) async fn stop_detached_core_if_alive(&mut self, data_dir: &Path) -> bool {
        if let Some((client, _version, marker)) = try_reclaim_detached_core(data_dir).await {
            self.adopt_reclaimed_detached(client, marker);
            self.stop_managed().await;
            true
        } else {
            false
        }
    }

    /// Connects to a previously detached own core (`<data_dir>/work/detached-core.json`), attaches
    /// to an existing external Mihomo instance if `allow_attach` is true, or spawns a managed process.
    pub async fn connect_or_start(
        &mut self,
        data_dir: &Path,
        app_cfg: &AppConfig,
        mihomo_cfg: &ControledMihomoConfig,
        compiled_config: &Path,
        allow_attach: bool,
    ) -> Result<(MihomoClient, String)> {
        self.allow_attach = allow_attach;
        if self.managed_child.is_none() && self.reclaimed_pid.is_none() {
            if let Some((client, version, marker)) = try_reclaim_detached_core(data_dir).await {
                self.adopt_reclaimed_detached(client.clone(), marker);
                return Ok((client, version));
            }
            if allow_attach {
                if let Some((client, version)) = discover_existing_mihomo(mihomo_cfg).await {
                    self.active_client = Some(client.clone());
                    self.attached_external = true;
                    return Ok((client, version));
                }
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
                if self.is_managed_child_alive() || self.reclaimed_pid.is_some() {
                    if let Ok(ver) = client.get_version().await {
                        client.reload_configs(true, compiled_config).await?;
                        return Ok((client, ver));
                    }
                }
            } else {
                if let Some((client, ver, marker)) = try_reclaim_detached_core(data_dir).await {
                    client.reload_configs(true, compiled_config).await?;
                    self.adopt_reclaimed_detached(client.clone(), marker);
                    return Ok((client, ver));
                }
                if self.allow_attach {
                    if let Some((client, ver)) = discover_existing_mihomo(mihomo_cfg).await {
                        client.reload_configs(true, compiled_config).await?;
                        self.active_client = Some(client.clone());
                        self.attached_external = true;
                        return Ok((client, ver));
                    }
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
                "未找到内核可执行文件 '{}'（已检索 sidecar、cores 目录及系统 PATH）",
                variant.executable_stem()
            )
        })?;

        dirs::sync_bundled_geo_files(data_dir);
        let work_dir = dirs::work_dir(data_dir);
        validate_config_with_core(&core_bin, &work_dir, compiled_config).await?;

        // Stop any previous managed child only AFTER pre-flight validation succeeded
        self.stop_managed().await;
        remove_detached_core_marker(data_dir);

        let endpoint = build_managed_ipc_endpoint()?;

        #[cfg(unix)]
        if let IpcEndpoint::UnixSocket(ref sock_path) = endpoint {
            let _ = fs::remove_file(sock_path);
            self.managed_unix_socket = Some(sock_path.clone());
        }

        let is_clash_rs = variant.is_clash_rs() || is_clash_rs_binary(&core_bin);
        let core_label = if is_clash_rs { "Clash RS" } else { "Mihomo" };

        #[cfg(target_os = "macos")]
        precreate_user_owned_mihomo_cache_db(&work_dir, is_clash_rs, &core_bin);

        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut std_cmd = std::process::Command::new(&core_bin);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            std_cmd.process_group(0);
            let euid = current_euid();
            let egid = current_egid();
            if needs_group_writable_ipc_umask(is_clash_rs, &core_bin, &endpoint, euid, egid) {
                // Harden `work_dir` to `0700` owned by `euid` before setting child `umask(0o007)`
                // so any files created by `setuid root` `clash-rs` inside `work_dir` (even in
                // portable mode or custom `--data-dir`) remain strictly unreachable to other local
                // users sharing primary group `staff`/`users`.
                match ensure_private_dir_0700(&work_dir, euid) {
                    Ok(()) => {
                        // `clash-rs` binds its Unix IPC socket without calling `chmod` (unlike
                        // Mihomo's `0o666`), so a `setuid root` binary under default `umask 022`
                        // produces a `0755 root:<gid>` socket that rejects `connect()` from the
                        // unprivileged GUI with `EACCES`. Both `sock_dir` and `work_dir` are now
                        // verified `0700` owned by `euid`, and `sock_dir` has `gid == egid`, so
                        // `umask(0o007)` yields a `0770 root:<egid>` socket connectable by the GUI
                        // and invisible to all other users.
                        // SAFETY: `libc::umask` is async-signal-safe per POSIX.1-2008 and only
                        // affects the forked child process before `execve`.
                        unsafe {
                            std_cmd.pre_exec(|| {
                                libc::umask(0o007);
                                Ok(())
                            });
                        }
                    }
                    Err(err) => {
                        tracing::warn!(
                            work_dir = %work_dir.display(),
                            error = %err,
                            "skipping child umask(0o007) because work_dir could not be hardened to 0700"
                        );
                    }
                }
            }
        }

        let mut cmd = Command::from(std_cmd);
        configure_hidden_command(&mut cmd);
        if is_clash_rs {
            cmd.env("CLASH_RS_COMPATIBILITY_MODE", "1");
            // Tune smoltcp TUN per-connection TCP ring/socket buffers (64 KiB instead of 256 KiB)
            // so desktop TUN workloads use ~4x less memory per active connection while sustaining
            // multi-Gbps local utun throughput. Honor any explicit user override from the environment.
            if std::env::var_os("CLASH_RS_NETSTACK_TCP_BUFFER_BYTES").is_none() {
                cmd.env("CLASH_RS_NETSTACK_TCP_BUFFER_BYTES", "65536");
            }
        }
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

        let today = chrono::Local::now().format("%Y-%m-%d");
        let core_log_path = dirs::logs_dir(data_dir).join(format!("core-{today}.log"));
        let (stdout_stdio, stderr_stdio) =
            open_rotated_core_log_stdio(&core_log_path, MAX_CORE_LOG_FILE_BYTES);

        cmd.kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(stdout_stdio)
            .stderr(stderr_stdio);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(err) => {
                #[cfg(unix)]
                if let Some(sock_path) = self.managed_unix_socket.take() {
                    let _ = fs::remove_file(sock_path);
                }
                return Err(err).with_context(|| {
                    format!("拉起 {core_label} 内核进程失败: {}", core_bin.display())
                });
            }
        };

        let client = MihomoClient::new(endpoint);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);

        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    #[cfg(unix)]
                    if let Some(sock_path) = self.managed_unix_socket.take() {
                        let _ = fs::remove_file(sock_path);
                    }
                    anyhow::bail!("{core_label} 内核进程启动后异常退出 (status={status})");
                }
                Ok(None) => {}
                Err(err) => {
                    #[cfg(unix)]
                    if let Some(sock_path) = self.managed_unix_socket.take() {
                        let _ = fs::remove_file(sock_path);
                    }
                    return Err(err).with_context(|| format!("检查 {core_label} 子进程状态失败"));
                }
            }

            let last_probe_err = match client.get_version().await {
                Ok(version) => {
                    self.managed_child = Some(child);
                    self.reclaimed_pid = None;
                    self.reclaimed_tun_suppressed = None;
                    self.active_client = Some(client.clone());
                    self.attached_external = false;
                    return Ok((client, version));
                }
                Err(err) => format!("{err:#}"),
            };

            if tokio::time::Instant::now() >= deadline {
                #[cfg(unix)]
                {
                    if let Some(pid) = child.id().filter(|&p| p > 1 && p != std::process::id()) {
                        // SAFETY: `pid` is our own live child process; send SIGINT first so the
                        // core can cleanly tear down TUN routes before falling back to SIGKILL.
                        unsafe {
                            let _ = libc::kill(pid as libc::pid_t, libc::SIGINT);
                        }
                        if tokio::time::timeout(Duration::from_millis(600), child.wait())
                            .await
                            .is_err()
                        {
                            let _ = child.start_kill();
                            let _ =
                                tokio::time::timeout(Duration::from_millis(1_000), child.wait())
                                    .await;
                        }
                    } else {
                        let _ = child.start_kill();
                        let _ =
                            tokio::time::timeout(Duration::from_millis(1_000), child.wait()).await;
                    }
                    if let Some(sock_path) = self.managed_unix_socket.take() {
                        let _ = fs::remove_file(sock_path);
                    }
                }
                #[cfg(not(unix))]
                {
                    let _ = child.start_kill();
                    let _ = tokio::time::timeout(Duration::from_millis(1_000), child.wait()).await;
                }
                anyhow::bail!(
                    "等待 {core_label} 内核 IPC 控制端点就绪超时 (10s)（最后探测错误: {last_probe_err}）"
                );
            }

            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    }

    /// Detaches any locally spawned (or previously reclaimed) Mihomo process so it continues running
    /// after GUI exit (`CoreCommand::QuitWithoutCore`), recording `<data_dir>/work/detached-core.json`
    /// so the next GUI launch reclaims full ownership of it.
    pub fn detach_core_on_exit(&mut self, data_dir: &Path) {
        self.detach_core_on_exit_with_tun_suppressed(data_dir, None);
    }

    pub fn detach_core_on_exit_with_tun_suppressed(
        &mut self,
        data_dir: &Path,
        tun_suppressed: Option<bool>,
    ) {
        let child_pid = if let Some(child) = self.managed_child.take() {
            let pid = child.id();
            std::mem::forget(child);
            pid
        } else {
            self.reclaimed_pid.take()
        };

        if !self.attached_external {
            if let Some(ref client) = self.active_client {
                let marker = DetachedCoreMarker {
                    endpoint: client.endpoint().display_name(),
                    secret: client.endpoint().secret().map(str::to_string),
                    pid: child_pid,
                    tun_suppressed,
                };
                if let Err(err) = save_detached_core_marker(data_dir, &marker) {
                    tracing::warn!(
                        error = %err,
                        "failed to write detached-core.json marker during QuitWithoutCore"
                    );
                }
            }
        }

        self.attached_external = true;
        self.reclaimed_pid = None;
        self.reclaimed_tun_suppressed = None;
        #[cfg(unix)]
        {
            self.managed_unix_socket = None;
        }
    }

    /// Terminates ONLY a locally spawned or reclaimed own Mihomo process; never touches an externally attached foreign core.
    pub async fn stop_managed(&mut self) {
        if let Some(mut child) = self.managed_child.take() {
            #[cfg(unix)]
            if let Some(pid) = child.id().filter(|&p| p > 1 && p != std::process::id()) {
                // SAFETY: `pid` is our own live child process; send SIGINT first so Mihomo cleanly
                // restores TUN/DNS routes before falling back to SIGKILL.
                unsafe {
                    let _ = libc::kill(pid as libc::pid_t, libc::SIGINT);
                }
                if tokio::time::timeout(Duration::from_millis(2_500), child.wait())
                    .await
                    .is_err()
                {
                    let _ = child.start_kill();
                    let _ = tokio::time::timeout(Duration::from_millis(1_000), child.wait()).await;
                }
            } else {
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
            }

            #[cfg(not(unix))]
            {
                let pid = child.id();
                let _ = child.start_kill();
                if tokio::time::timeout(Duration::from_secs(3), child.wait())
                    .await
                    .is_err()
                {
                    // The caller may immediately replace the core binary; surface the still-held
                    // image lock instead of silently swallowing it (renames also retry briefly).
                    tracing::warn!(
                        pid = pid.unwrap_or_default(),
                        "managed core did not exit within 3s after kill; continuing"
                    );
                }
            }
        }
        if let Some(pid) = self.reclaimed_pid.take() {
            terminate_reclaimed_pid(pid).await;
        }
        self.reclaimed_tun_suppressed = None;
        if !self.attached_external {
            self.active_client = None;
        }

        #[cfg(unix)]
        if let Some(sock_path) = self.managed_unix_socket.take() {
            let _ = fs::remove_file(sock_path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static MGR_TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    #[test]
    fn cores_dir_mihomo_specific_and_custom_cores_take_precedence_over_sidecar() {
        let seq = MGR_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("cp_mgr_precedence_{}_{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&root);

        let exe_dir = root.join("app");
        let sidecar_dir = exe_dir.join("resources").join("sidecar");
        let data_dir = root.join("data");
        let cores_dir = dirs::cores_dir(&data_dir);
        fs::create_dir_all(&sidecar_dir).unwrap();
        fs::create_dir_all(&cores_dir).unwrap();

        let ext = if cfg!(windows) { ".exe" } else { "" };
        let sidecar_mihomo = sidecar_dir.join(format!("mihomo{ext}"));
        let sidecar_alpha = sidecar_dir.join(format!("mihomo-alpha{ext}"));
        let sidecar_specific = sidecar_dir.join(format!("mihomo-specific{ext}"));
        let cores_specific = cores_dir.join(format!("mihomo-specific{ext}"));
        let cores_alpha = cores_dir.join(format!("mihomo-alpha{ext}"));

        fs::write(&sidecar_mihomo, b"bundled-mihomo").unwrap();
        fs::write(&sidecar_alpha, b"bundled-alpha").unwrap();
        fs::write(&sidecar_specific, b"bundled-specific").unwrap();
        fs::write(&cores_specific, b"downloaded-specific").unwrap();
        fs::write(&cores_alpha, b"downloaded-alpha").unwrap();

        let search_dirs = collect_sidecar_candidate_dirs(Some(&exe_dir), None, &data_dir);
        assert_eq!(search_dirs.first(), Some(&cores_dir));

        // `<data_dir>/cores/mihomo-specific` takes precedence over `sidecar/mihomo-specific`
        assert_eq!(
            locate_core_binary_in_dirs(CoreVariant::MihomoSpecific, &search_dirs),
            Some(cores_specific)
        );
        // User-downloaded `<data_dir>/cores/mihomo-alpha` takes precedence over `sidecar/mihomo-alpha`
        assert_eq!(
            locate_core_binary_in_dirs(CoreVariant::MihomoAlpha, &search_dirs),
            Some(cores_alpha)
        );
        // Bundled `sidecar/mihomo` remains the fallback when `<data_dir>/cores/mihomo` is absent
        assert_eq!(
            locate_core_binary_in_dirs(CoreVariant::Mihomo, &search_dirs),
            Some(sidecar_mihomo)
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn unix_socket_dir_aligns_group_to_egid_and_rejects_symlinks() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let seq = MGR_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("cp_mgr_sock_gid_{}_{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let euid = current_euid();
        let egid = current_egid();

        let sock_dir = root.join("ipc");
        fs::create_dir(&sock_dir).unwrap();
        fs::set_permissions(&sock_dir, fs::Permissions::from_mode(0o755)).unwrap();

        let aligned = prepare_secure_unix_socket_dir_with_gid(&sock_dir, euid, egid).unwrap();
        assert!(
            aligned,
            "dir owned by current euid must align to current egid"
        );

        let meta = fs::symlink_metadata(&sock_dir).unwrap();
        assert_eq!(meta.mode() & 0o7777, 0o700);
        assert_eq!(meta.uid(), euid);
        assert_eq!(meta.gid(), egid);

        // `ensure_private_dir_0700` tightens 0755 -> 0700 and rejects symlinks & regular files
        let work_dir = root.join("work");
        fs::create_dir(&work_dir).unwrap();
        fs::set_permissions(&work_dir, fs::Permissions::from_mode(0o755)).unwrap();
        ensure_private_dir_0700(&work_dir, euid).unwrap();
        let work_meta = fs::symlink_metadata(&work_dir).unwrap();
        assert_eq!(work_meta.mode() & 0o7777, 0o700);
        assert_eq!(work_meta.gid(), egid);

        // Symlinked directory must be rejected without following
        let link_dir = root.join("ipc-link");
        std::os::unix::fs::symlink(&sock_dir, &link_dir).unwrap();
        assert!(prepare_secure_unix_socket_dir_with_gid(&link_dir, euid, egid).is_err());
        assert!(ensure_private_dir_0700(&link_dir, euid).is_err());

        // Regular file must be rejected
        let fake_file = root.join("not-a-dir");
        fs::write(&fake_file, b"x").unwrap();
        assert!(prepare_secure_unix_socket_dir_with_gid(&fake_file, euid, egid).is_err());
        assert!(ensure_private_dir_0700(&fake_file, euid).is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn setuid_clash_rs_group_writable_ipc_umask_matrix() {
        let base = UnixIpcPermContext {
            is_clash_rs: true,
            bin_uid: 0,
            bin_mode: 0o104755,
            sock_dir_uid: 501,
            sock_dir_gid: 20,
            sock_dir_mode: 0o040700,
            euid: 501,
            egid: 20,
        };
        // Setuid root clash-rs launched by uid=501 gid=20 with 0700 501:20 dir -> true
        assert!(needs_group_writable_ipc_umask_from_meta(base));
        // Mihomo (not clash-rs) -> false
        assert!(!needs_group_writable_ipc_umask_from_meta(
            UnixIpcPermContext {
                is_clash_rs: false,
                ..base
            }
        ));
        // Non-setuid clash-rs -> false
        assert!(!needs_group_writable_ipc_umask_from_meta(
            UnixIpcPermContext {
                bin_uid: 501,
                bin_mode: 0o100755,
                ..base
            }
        ));
        // Already running as root (bin_uid == euid) -> false
        assert!(!needs_group_writable_ipc_umask_from_meta(
            UnixIpcPermContext {
                sock_dir_uid: 0,
                sock_dir_gid: 0,
                euid: 0,
                egid: 0,
                ..base
            }
        ));
        // Directory still owned by group wheel (gid=0 != egid=20) -> false
        assert!(!needs_group_writable_ipc_umask_from_meta(
            UnixIpcPermContext {
                sock_dir_gid: 0,
                ..base
            }
        ));
        // Directory not strictly 0700 (e.g. 0755) -> false
        assert!(!needs_group_writable_ipc_umask_from_meta(
            UnixIpcPermContext {
                sock_dir_mode: 0o040755,
                ..base
            }
        ));
    }

    #[test]
    fn should_prefer_bundled_sidecar_decision_matrix() {
        use cp_types::ClashRsRepoSource;

        // 1. Mihomo Stable: strictly newer numeric tuple wins regardless of `app_upgraded`
        assert!(should_prefer_bundled_sidecar_over_user_core(
            CoreVariant::Mihomo,
            ClashRsRepoSource::Fork,
            false,
            "Mihomo Meta v1.19.1",
            "Mihomo Meta v1.19.3",
            false,
            false
        ));
        // Equal or older sidecar never overrides user binary
        assert!(!should_prefer_bundled_sidecar_over_user_core(
            CoreVariant::Mihomo,
            ClashRsRepoSource::Fork,
            false,
            "Mihomo Meta v1.19.3",
            "Mihomo Meta v1.19.3",
            true,
            true
        ));
        assert!(!should_prefer_bundled_sidecar_over_user_core(
            CoreVariant::Mihomo,
            ClashRsRepoSource::Fork,
            false,
            "Mihomo Meta v1.19.5",
            "Mihomo Meta v1.19.3",
            true,
            true
        ));

        // 2. MihomoSpecific: never overridden
        assert!(!should_prefer_bundled_sidecar_over_user_core(
            CoreVariant::MihomoSpecific,
            ClashRsRepoSource::Fork,
            false,
            "v1.18.0",
            "v1.19.9",
            true,
            true
        ));

        // 3. ClashRs: only Fork + unpinned + strictly newer numeric tuple
        assert!(should_prefer_bundled_sidecar_over_user_core(
            CoreVariant::ClashRs,
            ClashRsRepoSource::Fork,
            false,
            "clash-rs 0.13.0.3",
            "clash-rs 0.13.0.4",
            false,
            false
        ));
        assert!(!should_prefer_bundled_sidecar_over_user_core(
            CoreVariant::ClashRs,
            ClashRsRepoSource::Fork,
            false,
            "clash-rs 0.13.0.4",
            "clash-rs 0.13.0.4",
            true,
            true
        ));
        assert!(!should_prefer_bundled_sidecar_over_user_core(
            CoreVariant::ClashRs,
            ClashRsRepoSource::Fork,
            false,
            "clash-rs 0.13.0.5",
            "clash-rs 0.13.0.4",
            true,
            true
        ));
        // Pinned Clash RS must NEVER be overridden
        assert!(!should_prefer_bundled_sidecar_over_user_core(
            CoreVariant::ClashRs,
            ClashRsRepoSource::Fork,
            true,
            "clash-rs 0.13.0.1",
            "clash-rs 0.13.0.4",
            true,
            true
        ));
        // Official Clash RS source must NEVER be overridden by bundled Fork sidecar
        assert!(!should_prefer_bundled_sidecar_over_user_core(
            CoreVariant::ClashRs,
            ClashRsRepoSource::Official,
            false,
            "clash-rs 0.12.2",
            "clash-rs 0.13.0.4",
            true,
            true
        ));

        // 4. MihomoAlpha / MihomoSmart: numeric tuple if parseable, else `app_upgraded && diff && newer_mtime`
        for variant in [CoreVariant::MihomoAlpha, CoreVariant::MihomoSmart] {
            assert!(should_prefer_bundled_sidecar_over_user_core(
                variant,
                ClashRsRepoSource::Fork,
                false,
                "Mihomo Meta v1.19.1",
                "Mihomo Meta v1.19.2",
                false,
                false
            ));
            assert!(should_prefer_bundled_sidecar_over_user_core(
                variant,
                ClashRsRepoSource::Fork,
                false,
                "Mihomo Meta alpha-d46a8e8",
                "Mihomo Meta alpha-f9012bc",
                true,
                true
            ));
            assert!(!should_prefer_bundled_sidecar_over_user_core(
                variant,
                ClashRsRepoSource::Fork,
                false,
                "Mihomo Meta alpha-d46a8e8",
                "Mihomo Meta alpha-f9012bc",
                false,
                true
            ));
            assert!(!should_prefer_bundled_sidecar_over_user_core(
                variant,
                ClashRsRepoSource::Fork,
                false,
                "Mihomo Meta alpha-d46a8e8",
                "Mihomo Meta alpha-f9012bc",
                true,
                false
            ));
            assert!(!should_prefer_bundled_sidecar_over_user_core(
                variant,
                ClashRsRepoSource::Fork,
                false,
                "Mihomo Meta alpha-d46a8e8",
                "Mihomo Meta alpha-d46a8e8",
                true,
                true
            ));
        }
    }

    #[tokio::test]
    async fn reconcile_user_core_with_sidecar_paths_retires_stale_and_respects_guards() {
        use cp_types::ClashRsRepoSource;

        let seq = MGR_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("cp_mgr_reconcile_{}_{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let cores_dir = root.join("cores");
        let sidecar_dir = root.join("sidecar");
        fs::create_dir_all(&cores_dir).unwrap();
        fs::create_dir_all(&sidecar_dir).unwrap();

        let write_fake_bin = |path: &Path, version_line: &str| {
            #[cfg(windows)]
            {
                fs::write(path, format!("@echo off\r\necho {version_line}\r\n")).unwrap();
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::write(path, format!("#!/bin/sh\necho \"{version_line}\"\n")).unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        };

        let script_ext = if cfg!(windows) { ".cmd" } else { "" };

        // 1. Older user Mihomo is retired when bundled sidecar is strictly newer
        let user_mihomo = cores_dir.join(format!("mihomo{script_ext}"));
        let sidecar_mihomo = sidecar_dir.join(format!("mihomo{script_ext}"));
        write_fake_bin(&user_mihomo, "Mihomo Meta v1.19.1");
        write_fake_bin(&sidecar_mihomo, "Mihomo Meta v1.19.3");

        let outcome = reconcile_user_core_with_sidecar_paths(
            &user_mihomo,
            &sidecar_mihomo,
            CoreVariant::Mihomo,
            ClashRsRepoSource::Fork,
            false,
            false,
        )
        .await
        .expect("expected older user binary to be retired");
        assert_eq!(outcome.user_version, "1.19.1");
        assert_eq!(outcome.sidecar_version, "1.19.3");
        assert_eq!(outcome.sidecar_path, sidecar_mihomo);
        assert!(
            !user_mihomo.exists(),
            "stale user binary must be removed after reconciliation"
        );
        assert!(
            sidecar_mihomo.exists(),
            "bundled sidecar must remain intact"
        );

        // 2. Newer user binary must NOT be removed
        let user_newer = cores_dir.join(format!("mihomo-newer{script_ext}"));
        write_fake_bin(&user_newer, "Mihomo Meta v1.19.9");
        assert!(reconcile_user_core_with_sidecar_paths(
            &user_newer,
            &sidecar_mihomo,
            CoreVariant::Mihomo,
            ClashRsRepoSource::Fork,
            false,
            true,
        )
        .await
        .is_none());
        assert!(user_newer.exists(), "newer user binary must be preserved");

        // 3. Pinned or Official Clash RS must NOT be removed even when sidecar is newer
        let user_crs = cores_dir.join(format!("clash-rs{script_ext}"));
        let sidecar_crs = sidecar_dir.join(format!("clash-rs{script_ext}"));
        write_fake_bin(&user_crs, "clash-rs 0.13.0.2");
        write_fake_bin(&sidecar_crs, "clash-rs 0.13.0.4");

        assert!(reconcile_user_core_with_sidecar_paths(
            &user_crs,
            &sidecar_crs,
            CoreVariant::ClashRs,
            ClashRsRepoSource::Fork,
            true,
            true,
        )
        .await
        .is_none());
        assert!(user_crs.exists(), "pinned Clash RS must be preserved");

        assert!(reconcile_user_core_with_sidecar_paths(
            &user_crs,
            &sidecar_crs,
            CoreVariant::ClashRs,
            ClashRsRepoSource::Official,
            false,
            true,
        )
        .await
        .is_none());
        assert!(
            user_crs.exists(),
            "Official source Clash RS must be preserved"
        );

        // 4. Unpinned Fork Clash RS older than sidecar IS retired
        let crs_outcome = reconcile_user_core_with_sidecar_paths(
            &user_crs,
            &sidecar_crs,
            CoreVariant::ClashRs,
            ClashRsRepoSource::Fork,
            false,
            true,
        )
        .await
        .expect("unpinned Fork Clash RS older than sidecar should retire");
        assert_eq!(crs_outcome.user_version, "0.13.0.2");
        assert_eq!(crs_outcome.sidecar_version, "0.13.0.4");
        assert!(!user_crs.exists());

        // 5. Same canonical path must be ignored
        assert!(reconcile_user_core_with_sidecar_paths(
            &sidecar_crs,
            &sidecar_crs,
            CoreVariant::ClashRs,
            ClashRsRepoSource::Fork,
            false,
            true,
        )
        .await
        .is_none());
        assert!(sidecar_crs.exists());

        // 6. cleanup_stale_user_cores removes `.stale.` and orphaned `*.tmp(.exe)` staging files
        // while keeping real cores, rollback `.bak` next to a live target, and this process's own
        // in-flight staging temp file intact; an interrupted commit (`.bak` without a target) is
        // restored.
        let stale_file = cores_dir.join("clash-rs.exe.stale.99999");
        fs::write(&stale_file, b"stale").unwrap();
        let own_pid = std::process::id();
        let foreign_pid = own_pid.wrapping_add(1);
        let orphan_clash_rs_tmp = cores_dir.join(format!(
            "clash-rs.{foreign_pid}.1798549951532004300.tmp.exe"
        ));
        fs::write(&orphan_clash_rs_tmp, b"orphan-tmp").unwrap();
        let orphan_specific_tmp = cores_dir.join("mihomo-specific.tmp.exe");
        fs::write(&orphan_specific_tmp, b"orphan-specific-tmp").unwrap();
        let orphan_unix_tmp =
            cores_dir.join(format!("clash-rs.{foreign_pid}.1798549951532004301.tmp"));
        fs::write(&orphan_unix_tmp, b"orphan-unix-tmp").unwrap();
        let own_inflight_tmp =
            cores_dir.join(format!("clash-rs.{own_pid}.1798549951532004302.tmp.exe"));
        fs::write(&own_inflight_tmp, b"in-flight-tmp").unwrap();
        let active_file = cores_dir.join("mihomo.exe");
        fs::write(&active_file, b"active").unwrap();
        let specific_target = cores_dir.join(binary_filename("mihomo-specific"));
        fs::write(&specific_target, b"specific-core").unwrap();
        let mut backup_os = specific_target.as_os_str().to_os_string();
        backup_os.push(".bak");
        let backup_file = PathBuf::from(backup_os);
        fs::write(&backup_file, b"rollback-backup").unwrap();
        let interrupted_target = cores_dir.join(binary_filename("clash-rs"));
        let mut interrupted_bak_os = interrupted_target.as_os_str().to_os_string();
        interrupted_bak_os.push(".bak");
        let interrupted_bak = PathBuf::from(interrupted_bak_os);
        fs::write(&interrupted_bak, b"previous-clash-rs").unwrap();
        cleanup_stale_user_cores(&root);
        assert!(!stale_file.exists(), "stale core file must be cleaned up");
        assert!(
            !orphan_clash_rs_tmp.exists(),
            "orphaned clash-rs staging temp file must be cleaned up"
        );
        assert!(
            !orphan_specific_tmp.exists(),
            "orphaned mihomo-specific staging temp file must be cleaned up"
        );
        assert!(
            !orphan_unix_tmp.exists(),
            "orphaned unix staging temp file must be cleaned up"
        );
        assert!(
            own_inflight_tmp.exists(),
            "this process's own in-flight staging temp file must be kept"
        );
        assert!(active_file.exists(), "normal core file must remain intact");
        assert!(
            backup_file.exists(),
            "rollback .bak next to a live target must remain intact"
        );
        assert_eq!(
            fs::read(&interrupted_target).unwrap(),
            b"previous-clash-rs",
            "interrupted-commit .bak must be restored to the target path"
        );
        assert!(
            !interrupted_bak.exists(),
            "restored interrupted-commit .bak must be gone"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
