use anyhow::{Context, Result};
use cp_types::{
    AppConfig, ControledMihomoConfig, DesktopWidgetSavedState, FloatingWindowSavedState,
    OverrideConfig, ProfileConfig, WindowSavedState,
};
use serde::{de::DeserializeOwned, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static ATOMIC_WRITE_SEQ: AtomicU64 = AtomicU64::new(1);

const REQUIRED_SUBDIRS: &[&str] = &["profiles", "override", "rules", "work", "logs", "cores"];

pub const BUNDLED_GEO_FILES: &[&str] = &[
    "country.mmdb",
    "geoip.metadb",
    "geoip.dat",
    "geosite.dat",
    "ASN.mmdb",
    "BundleMRS.7z",
];

/// Pure helper resolving data directory given an explicit executable directory and platform default base directory.
/// Returns `(resolved_data_dir, is_portable)`.
pub fn resolve_data_dir_from(
    exe_dir: Option<&Path>,
    platform_config_base: Option<&Path>,
    force_portable: bool,
) -> (PathBuf, bool) {
    if let Some(dir) = exe_dir {
        if force_portable || dir.join("PORTABLE").exists() {
            return (dir.join("data"), true);
        }
    } else if force_portable {
        let fallback = std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("data");
        return (fallback, true);
    }

    if let Some(base) = platform_config_base {
        return (base.join("mihomo-party"), false);
    }

    let fallback = exe_dir
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    (fallback.join("data"), true)
}

/// Resolves the XDG configuration base directory per XDG Base Directory Specification,
/// ignoring empty or relative `XDG_CONFIG_HOME` values.
pub fn resolve_xdg_config_base(
    xdg_config_home: Option<&std::ffi::OsStr>,
    home_dir: Option<&Path>,
) -> Option<PathBuf> {
    xdg_config_home
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home_dir.map(|h| h.join(".config")))
}

fn platform_default_config_base() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(dirs::config_dir)
    }

    #[cfg(target_os = "macos")]
    {
        dirs::home_dir()
            .map(|h| h.join("Library").join("Application Support"))
            .or_else(dirs::config_dir)
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let xdg = std::env::var_os("XDG_CONFIG_HOME");
        let home = dirs::home_dir();
        resolve_xdg_config_base(xdg.as_deref(), home.as_deref()).or_else(dirs::config_dir)
    }
}

/// Resolves the Clash Party compatible data directory and ensures required subdirectories exist.
///
/// - If `force_portable` is `true` or `<exe_dir>/PORTABLE` exists, uses `<exe_dir>/data` and returns `(path, true)`.
/// - Otherwise uses `%APPDATA%/mihomo-party` (Windows), `~/Library/Application Support/mihomo-party` (macOS),
///   or `~/.config/mihomo-party` (Linux) and returns `(path, false)`.
pub fn resolve_data_dir(force_portable: bool) -> (PathBuf, bool) {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let base = platform_default_config_base();
    let (data_dir, is_portable) =
        resolve_data_dir_from(exe_dir.as_deref(), base.as_deref(), force_portable);
    if let Err(err) = ensure_data_subdirs(&data_dir) {
        tracing::warn!(
            path = %data_dir.display(),
            error = %err,
            "failed to create one or more data subdirectories during resolve_data_dir"
        );
    }
    (data_dir, is_portable)
}

/// Ensures `profiles/`, `override/`, `rules/`, `work/`, `logs/`, and `cores/` exist under `data_dir`.
pub fn ensure_data_subdirs(data_dir: &Path) -> Result<()> {
    fs::create_dir_all(data_dir).with_context(|| {
        format!(
            "failed to create data root directory {}",
            data_dir.display()
        )
    })?;
    for sub in REQUIRED_SUBDIRS {
        let sub_path = data_dir.join(sub);
        fs::create_dir_all(&sub_path).with_context(|| {
            format!("failed to create data subdirectory {}", sub_path.display())
        })?;
    }
    Ok(())
}

/// On Unix, when running elevated (`euid == 0`) inside a non-root user's data directory, restores
/// the file's `(uid, gid)` to match its parent directory so subsequent normal-user launches can
/// still read and replace config, profile, lock, and runtime files cleanly.
#[cfg(unix)]
pub fn preserve_parent_owner_if_root(path: &Path) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    // SAFETY: `geteuid` is a thread-safe POSIX syscall taking no pointers.
    if unsafe { libc::geteuid() } != 0 {
        return;
    }
    let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return;
    };
    let Ok(parent_meta) = fs::metadata(parent) else {
        return;
    };
    let (target_uid, target_gid) = (parent_meta.uid(), parent_meta.gid());
    if target_uid == 0 {
        return;
    }
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return;
    };
    // SAFETY: `c_path` is a valid NUL-terminated path buffer; `lchown` avoids following symlinks
    // and failure is intentionally non-fatal.
    unsafe {
        let _ = libc::lchown(c_path.as_ptr(), target_uid, target_gid);
    }
}

#[cfg(not(unix))]
pub fn preserve_parent_owner_if_root(_path: &Path) {}

/// Atomically writes `bytes` to `path` using a sibling temporary file + `sync_all` + `rename`.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("failed to create parent directory {}", parent.display()))?;

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("target");
    let pid = std::process::id();
    let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{pid}.{seq}"));

    let write_res = (|| -> Result<()> {
        let mut file = File::create(&tmp_path)
            .with_context(|| format!("failed to create temp file {}", tmp_path.display()))?;
        file.write_all(bytes)
            .with_context(|| format!("failed to write temp file {}", tmp_path.display()))?;
        file.sync_all()
            .with_context(|| format!("failed to fsync temp file {}", tmp_path.display()))?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    preserve_parent_owner_if_root(&tmp_path);

    if let Err(rename_err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(rename_err).with_context(|| {
            format!(
                "failed to atomically replace {} from {}",
                path.display(),
                tmp_path.display()
            )
        });
    }

    Ok(())
}

/// Convenience wrapper to atomically write UTF-8 string content.
pub fn atomic_write_str(path: &Path, content: &str) -> Result<()> {
    atomic_write(path, content.as_bytes())
}

pub fn app_config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("config.yaml")
}

pub fn mihomo_config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("mihomo.yaml")
}

pub fn profile_config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("profile.yaml")
}

pub fn override_config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("override.yaml")
}

pub fn window_state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("window-state.json")
}

pub fn floating_window_state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("floating-window-state.json")
}

pub fn desktop_widget_state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("desktop-widget.yaml")
}

pub fn widget_snapshot_path(data_dir: &Path) -> PathBuf {
    data_dir.join("widget-snapshot.json")
}

pub fn selected_nodes_path(data_dir: &Path) -> PathBuf {
    data_dir.join("selected-nodes.json")
}

/// User-owned per-profile map of `group_name -> selected_proxy_name` persisted alongside
/// `work/cache.db` so proxy selections survive macOS pre-authorization launches (when a prior
/// `setuid root` core left `work/cache.db` unreadable to the normal user) and core engine
/// switches (`Mihomo` <-> `Clash RS`).
pub type SelectedNodesStore =
    std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>;

pub fn profiles_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("profiles")
}

pub fn profile_file_path(data_dir: &Path, id: &str) -> PathBuf {
    profiles_dir(data_dir).join(format!("{id}.yaml"))
}

/// Validates that `id` is a single safe path component free of traversal or separator characters.
pub fn validate_safe_id(id: &str) -> Result<&str> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains(['/', '\\', ':', '\0'])
    {
        anyhow::bail!("非法配置标识符 (包含路径分隔符或保留名称): '{id}'");
    }

    let mut comps = Path::new(trimmed).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(trimmed),
        _ => anyhow::bail!("非法配置标识符 (非单一安全文件名组件): '{id}'"),
    }
}

/// Normalizes an override file extension to the whitelist `yaml | yml | js | log`,
/// safely falling back to `"yaml"` for any unexpected value.
pub fn sanitize_override_ext(ext: &str) -> &'static str {
    match ext
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase()
        .as_str()
    {
        "yaml" => "yaml",
        "yml" => "yml",
        "js" => "js",
        "log" => "log",
        _ => "yaml",
    }
}

pub fn override_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("override")
}

pub fn override_file_path(data_dir: &Path, id: &str, ext: &str) -> PathBuf {
    let safe_ext = sanitize_override_ext(ext);
    override_dir(data_dir).join(format!("{id}.{safe_ext}"))
}

/// Resolves the on-disk file path for an override item:
/// checks `override_file_path(data_dir, safe_id, ext)` first; if absent and `ext` is `"yaml"`,
/// checks `"yml"` (and vice versa if `ext` is `"yml"`). Returns the existing path if found,
/// otherwise returns the primary path for `ext`.
pub fn resolve_existing_override_path(data_dir: &Path, safe_id: &str, ext: &str) -> PathBuf {
    let norm_ext = sanitize_override_ext(ext);
    let primary = override_file_path(data_dir, safe_id, norm_ext);
    if primary.exists() {
        return primary;
    }
    let alt_ext = match norm_ext {
        "yaml" => Some("yml"),
        "yml" => Some("yaml"),
        _ => None,
    };
    if let Some(alt) = alt_ext {
        let alt_path = override_file_path(data_dir, safe_id, alt);
        if alt_path.exists() {
            return alt_path;
        }
    }
    primary
}

pub fn rules_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("rules")
}

pub fn rule_file_path(data_dir: &Path, id: &str) -> PathBuf {
    rules_dir(data_dir).join(format!("{id}.yaml"))
}

pub fn custom_rules_file_path(data_dir: &Path, profile_id: &str) -> PathBuf {
    let trimmed = profile_id.trim();
    let effective = if trimmed.is_empty() {
        "default"
    } else {
        trimmed
    };
    rule_file_path(data_dir, effective)
}

pub fn work_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("work")
}

pub fn work_config_path(data_dir: &Path) -> PathBuf {
    work_dir(data_dir).join("config.yaml")
}

pub fn detached_core_marker_path(data_dir: &Path) -> PathBuf {
    work_dir(data_dir).join("detached-core.json")
}

pub fn logs_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("logs")
}

pub fn cores_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("cores")
}

/// Copies a non-empty corrupted YAML configuration file to `<filename>.bak.<unix_ts>`
/// and logs the failure with `tracing::error!` so user data is never silently lost.
pub fn backup_corrupted_yaml(path: &Path) -> Result<Option<PathBuf>> {
    if !path.is_file() {
        return Ok(None);
    }

    let raw_bytes = fs::read(path)
        .with_context(|| format!("failed to read corrupted YAML file {}", path.display()))?;
    if raw_bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }

    let unix_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config.yaml");
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let mut bak_path = parent.join(format!("{file_name}.bak.{unix_ts}"));
    if bak_path.exists() {
        let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
        bak_path = parent.join(format!("{file_name}.bak.{unix_ts}.{seq}"));
    }

    fs::copy(path, &bak_path).with_context(|| {
        format!(
            "failed to backup corrupted YAML {} to {}",
            path.display(),
            bak_path.display()
        )
    })?;

    tracing::error!(
        original = %path.display(),
        backup = %bak_path.display(),
        "detected corrupted YAML configuration file; backed up original file before fallback"
    );

    Ok(Some(bak_path))
}

/// Copies missing or 0-byte bundled Geo database files from `source_dirs` into `target_work_dir`.
pub fn sync_geo_files_from_dirs(source_dirs: &[PathBuf], target_work_dir: &Path) {
    if source_dirs.is_empty() {
        return;
    }
    if let Err(err) = fs::create_dir_all(target_work_dir) {
        tracing::warn!(
            work_dir = %target_work_dir.display(),
            error = %err,
            "failed to create work directory before syncing bundled geo files"
        );
        return;
    }

    for &geo_name in BUNDLED_GEO_FILES {
        let dest = target_work_dir.join(geo_name);
        if fs::metadata(&dest).is_ok_and(|m| m.is_file() && m.len() > 0) {
            continue;
        }

        for dir in source_dirs {
            let src = dir.join(geo_name);
            if !fs::metadata(&src).is_ok_and(|m| m.is_file() && m.len() > 0) {
                continue;
            }

            let pid = std::process::id();
            let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
            let tmp_dest = target_work_dir.join(format!(".{geo_name}.tmp.{pid}.{seq}"));
            match fs::copy(&src, &tmp_dest) {
                Ok(_) => {
                    if let Err(err) = fs::rename(&tmp_dest, &dest) {
                        let _ = fs::remove_file(&tmp_dest);
                        if let Err(copy_err) = fs::copy(&src, &dest) {
                            tracing::warn!(
                                file = geo_name,
                                src = %src.display(),
                                dest = %dest.display(),
                                rename_error = %err,
                                copy_error = %copy_err,
                                "failed to sync bundled geo database file"
                            );
                            continue;
                        }
                    }
                    tracing::debug!(
                        file = geo_name,
                        src = %src.display(),
                        dest = %dest.display(),
                        "synced bundled geo database file to work directory"
                    );
                    break;
                }
                Err(err) => {
                    let _ = fs::remove_file(&tmp_dest);
                    tracing::warn!(
                        file = geo_name,
                        src = %src.display(),
                        error = %err,
                        "failed to stage bundled geo database file"
                    );
                }
            }
        }
    }
}

pub(crate) fn collect_bundled_geo_dirs(exe_dir: Option<&Path>, cwd: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs_out = Vec::new();
    let mut push_if_dir = |p: PathBuf| {
        if p.is_dir() && !dirs_out.contains(&p) {
            dirs_out.push(p);
        }
    };

    if let Some(dir) = exe_dir {
        push_if_dir(dir.join("resources").join("files"));
        push_if_dir(dir.join("files"));
        // macOS `.app` bundle layout: `Contents/MacOS/clash-party` -> `Contents/Resources/files`
        if let Some(contents_dir) = dir.parent() {
            push_if_dir(contents_dir.join("Resources").join("files"));
        }
        for ancestor in dir.ancestors().take(6) {
            push_if_dir(ancestor.join("extra").join("files"));
            push_if_dir(ancestor.join("resources").join("files"));
        }
    }

    if let Some(current) = cwd {
        for ancestor in current.ancestors().take(5) {
            push_if_dir(ancestor.join("extra").join("files"));
            push_if_dir(ancestor.join("resources").join("files"));
        }
    }

    dirs_out
}

fn bundled_geo_candidate_dirs() -> Vec<PathBuf> {
    let exe_path = std::env::current_exe().ok();
    let exe_dir = exe_path.as_deref().and_then(Path::parent);
    let cwd = std::env::current_dir().ok();
    collect_bundled_geo_dirs(exe_dir, cwd.as_deref())
}

/// Synchronizes bundled Geo files (`country.mmdb`, `geoip.metadb`, `geoip.dat`, `geosite.dat`,
/// `ASN.mmdb`, `BundleMRS.7z`) into `target_work_dir` when absent or empty (0 bytes).
pub fn sync_bundled_geo_files_to_work_dir(target_work_dir: &Path) {
    let candidates = bundled_geo_candidate_dirs();
    sync_geo_files_from_dirs(&candidates, target_work_dir);
}

/// Synchronizes bundled Geo files from `<exe_dir>/resources/files/` (and dev paths) into `<data_dir>/work/`.
pub fn sync_bundled_geo_files(data_dir: &Path) {
    sync_bundled_geo_files_to_work_dir(&work_dir(data_dir));
}

fn load_or_init_yaml<T>(path: &Path) -> Result<T>
where
    T: DeserializeOwned + Serialize + Default,
{
    match path.try_exists() {
        Ok(false) => {
            let default_val = T::default();
            save_yaml(path, &default_val)?;
            return Ok(default_val);
        }
        Ok(true) => {}
        Err(err) => {
            tracing::error!(
                path = %path.display(),
                error = %err,
                "failed to stat YAML configuration file"
            );
            return Err(err)
                .with_context(|| format!("failed to access YAML config {}", path.display()));
        }
    }

    let raw = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(err) => {
            tracing::error!(
                path = %path.display(),
                error = %err,
                "failed to read YAML configuration file as UTF-8"
            );
            return Err(err)
                .with_context(|| format!("failed to read YAML config {}", path.display()));
        }
    };
    if raw.trim().is_empty() {
        let default_val = T::default();
        save_yaml(path, &default_val)?;
        return Ok(default_val);
    }

    let val_check: serde_yaml_ng::Value = match serde_yaml_ng::from_str(&raw) {
        Ok(v) => v,
        Err(err) => {
            tracing::error!(
                path = %path.display(),
                error = %err,
                "invalid YAML syntax in configuration file"
            );
            return Err(err).with_context(|| format!("invalid YAML syntax in {}", path.display()));
        }
    };
    if val_check.is_null() {
        let default_val = T::default();
        save_yaml(path, &default_val)?;
        return Ok(default_val);
    }

    match serde_yaml_ng::from_value(val_check) {
        Ok(parsed) => Ok(parsed),
        Err(err) => {
            tracing::error!(
                path = %path.display(),
                error = %err,
                "failed to deserialize YAML configuration into typed schema"
            );
            Err(err)
                .with_context(|| format!("failed to deserialize YAML config {}", path.display()))
        }
    }
}

fn save_yaml<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    // Guard against POSIX `rename(2)` silently destroying an existing unreadable file (e.g., a
    // `root:wheel 0600` config left inside a user-writable `data_dir` before macOS authorization).
    if let Err(err) = File::open(path) {
        if err.kind() == std::io::ErrorKind::PermissionDenied {
            return Err(err).with_context(|| {
                format!(
                    "配置文件 {} 暂无读取权限（请先完成权限授权，已拒绝写入以防覆盖原配置）",
                    path.display()
                )
            });
        }
    }
    let serialized = serde_yaml_ng::to_string(value)
        .with_context(|| format!("failed to serialize YAML for {}", path.display()))?;
    atomic_write_str(path, &serialized)
}

pub fn load_or_init_app_config(data_dir: &Path) -> Result<AppConfig> {
    load_or_init_yaml(&app_config_path(data_dir))
}

pub fn save_app_config(data_dir: &Path, cfg: &AppConfig) -> Result<()> {
    save_yaml(&app_config_path(data_dir), cfg)
}

pub fn load_or_init_mihomo_config(data_dir: &Path) -> Result<ControledMihomoConfig> {
    load_or_init_yaml(&mihomo_config_path(data_dir))
}

pub fn save_mihomo_config(data_dir: &Path, cfg: &ControledMihomoConfig) -> Result<()> {
    save_yaml(&mihomo_config_path(data_dir), cfg)
}

pub fn load_or_init_profile_config(data_dir: &Path) -> Result<ProfileConfig> {
    load_or_init_yaml(&profile_config_path(data_dir))
}

pub fn save_profile_config(data_dir: &Path, cfg: &ProfileConfig) -> Result<()> {
    save_yaml(&profile_config_path(data_dir), cfg)
}

pub fn load_or_init_override_config(data_dir: &Path) -> Result<OverrideConfig> {
    load_or_init_yaml(&override_config_path(data_dir))
}

pub fn save_override_config(data_dir: &Path, cfg: &OverrideConfig) -> Result<()> {
    save_yaml(&override_config_path(data_dir), cfg)
}

/// Loads saved window geometry from `<data_dir>/window-state.json`, safely falling back to defaults.
pub fn load_window_state(data_dir: &Path) -> WindowSavedState {
    let path = window_state_path(data_dir);
    let Ok(raw) = fs::read_to_string(&path) else {
        return WindowSavedState::default();
    };
    match serde_json::from_str::<WindowSavedState>(&raw) {
        Ok(mut state) => {
            if state.width < 400 {
                state.width = 400;
            }
            if state.height < 300 {
                state.height = 300;
            }
            state
        }
        Err(err) => {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "failed to parse window-state.json, falling back to default"
            );
            WindowSavedState::default()
        }
    }
}

/// Atomically persists window geometry to `<data_dir>/window-state.json`.
pub fn save_window_state(data_dir: &Path, state: &WindowSavedState) -> Result<()> {
    let path = window_state_path(data_dir);
    let json =
        serde_json::to_vec_pretty(state).context("failed to serialize WindowSavedState to JSON")?;
    atomic_write(&path, &json)
}

/// Loads saved floating window geometry from `<data_dir>/floating-window-state.json`,
/// safely falling back to defaults when missing or malformed.
pub fn load_floating_window_state(data_dir: &Path) -> FloatingWindowSavedState {
    let path = floating_window_state_path(data_dir);
    let Ok(raw) = fs::read_to_string(&path) else {
        return FloatingWindowSavedState::default();
    };
    match serde_json::from_str::<FloatingWindowSavedState>(&raw) {
        Ok(mut state) => {
            if state.width < 80 {
                state.width = 80;
            }
            if state.height < 28 {
                state.height = 28;
            }
            state
        }
        Err(err) => {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "failed to parse floating-window-state.json, falling back to default"
            );
            FloatingWindowSavedState::default()
        }
    }
}

/// Atomically persists floating window geometry to `<data_dir>/floating-window-state.json`.
pub fn save_floating_window_state(data_dir: &Path, state: &FloatingWindowSavedState) -> Result<()> {
    let path = floating_window_state_path(data_dir);
    let json = serde_json::to_vec_pretty(state)
        .context("failed to serialize FloatingWindowSavedState to JSON")?;
    atomic_write(&path, &json)
}

/// Loads saved desktop widget coordinates from `<data_dir>/desktop-widget.yaml`,
/// safely falling back to defaults when missing, empty, or malformed.
pub fn load_desktop_widget_state(data_dir: &Path) -> DesktopWidgetSavedState {
    let path = desktop_widget_state_path(data_dir);
    let Ok(raw) = fs::read_to_string(&path) else {
        return DesktopWidgetSavedState::default();
    };
    if raw.trim().is_empty() {
        return DesktopWidgetSavedState::default();
    }
    match serde_yaml_ng::from_str::<Option<DesktopWidgetSavedState>>(&raw) {
        Ok(Some(state)) => state,
        Ok(None) => DesktopWidgetSavedState::default(),
        Err(err) => {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "failed to parse desktop-widget.yaml, falling back to default"
            );
            DesktopWidgetSavedState::default()
        }
    }
}

/// Atomically persists desktop widget coordinates to `<data_dir>/desktop-widget.yaml`.
pub fn save_desktop_widget_state(data_dir: &Path, state: &DesktopWidgetSavedState) -> Result<()> {
    save_yaml(&desktop_widget_state_path(data_dir), state)
}

/// Loads GUI-owned proxy group selections from `<data_dir>/selected-nodes.json`, safely returning
/// an empty map when missing or malformed.
pub fn load_selected_nodes(data_dir: &Path) -> SelectedNodesStore {
    let path = selected_nodes_path(data_dir);
    let Ok(raw) = fs::read_to_string(&path) else {
        return SelectedNodesStore::new();
    };
    if raw.trim().is_empty() {
        return SelectedNodesStore::new();
    }
    serde_json::from_str::<SelectedNodesStore>(&raw).unwrap_or_default()
}

/// Atomically persists GUI-owned proxy group selections to `<data_dir>/selected-nodes.json`.
pub fn save_selected_nodes(data_dir: &Path, store: &SelectedNodesStore) -> Result<()> {
    let path = selected_nodes_path(data_dir);
    let json = serde_json::to_vec_pretty(store)
        .context("failed to serialize SelectedNodesStore to JSON")?;
    atomic_write(&path, &json)
}
