use crate::dirs;
use anyhow::{Context, Result};
use cp_types::{ClashRsRepoSource, CoreVariant, FourPartVersion};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::str::FromStr;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::process::Command;

pub const DEFAULT_RELEASE_REPO: &str = "nix18/clash-macaron";
pub const GITHUB_PROXIES: &[&str] = &["", "https://gh-proxy.org/", "https://ghfast.top/"];

const USER_AGENT: &str = "clash-macaron";
const MIHOMO_STABLE_VERSION_URL: &str =
    "https://github.com/MetaCubeX/mihomo/releases/latest/download/version.txt";
const MIHOMO_ALPHA_VERSION_URL: &str =
    "https://github.com/MetaCubeX/mihomo/releases/download/Prerelease-Alpha/version.txt";
const MIHOMO_SMART_VERSION_URL: &str =
    "https://github.com/vernesong/mihomo/releases/download/Prerelease-Alpha/version.txt";
const MIHOMO_TAGS_API_URL: &str = "https://api.github.com/repos/MetaCubeX/mihomo/tags?per_page=100";

pub fn clash_rs_latest_api_url(source: ClashRsRepoSource) -> String {
    format!(
        "https://api.github.com/repos/{}/releases/latest",
        source.repo_slug()
    )
}

pub fn clash_rs_releases_api_url(source: ClashRsRepoSource) -> String {
    format!(
        "https://api.github.com/repos/{}/releases?per_page=30",
        source.repo_slug()
    )
}

pub fn clash_rs_release_by_tag_api_url(source: ClashRsRepoSource, encoded_tag: &str) -> String {
    format!(
        "https://api.github.com/repos/{}/releases/tags/{encoded_tag}",
        source.repo_slug()
    )
}

pub fn clash_rs_version_url(source: ClashRsRepoSource) -> String {
    format!(
        "https://github.com/{}/releases/latest/download/version.txt",
        source.repo_slug()
    )
}

pub fn clash_rs_download_base_url(source: ClashRsRepoSource) -> String {
    format!(
        "https://github.com/{}/releases/download",
        source.repo_slug()
    )
}
const TAGS_CACHE_TTL: Duration = Duration::from_secs(300);
const MAX_CORE_ARCHIVE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_EXTRACTED_CORE_BYTES: u64 = 160 * 1024 * 1024;
const MAX_APP_INSTALLER_BYTES: u64 = 256 * 1024 * 1024;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

type TagsCacheSlot = Mutex<Option<(Instant, Vec<String>)>>;
static MIHOMO_TAGS_CACHE: OnceLock<TagsCacheSlot> = OnceLock::new();
type ClashRsTagsCacheSlot = Mutex<HashMap<&'static str, (Instant, Vec<String>)>>;
static CLASH_RS_TAGS_CACHE: OnceLock<ClashRsTagsCacheSlot> = OnceLock::new();

#[derive(Debug, Clone, Default)]
pub struct UpdaterNetworkConfig {
    /// Local running Mihomo mixed/HTTP proxy port (if core is running and port > 0).
    pub mixed_port: Option<u16>,
    /// Optional user-configured GitHub reverse-proxy prefix (tried before built-in fallbacks).
    pub github_proxy: String,
}

#[derive(Debug, Clone, Default)]
pub struct LatestCoreVersions {
    pub stable: Option<String>,
    pub clash_rs: Option<String>,
    pub alpha: Option<String>,
    pub smart: Option<String>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct StagedSpecificCore {
    pub tag: String,
    pub tmp_path: PathBuf,
    pub target_path: PathBuf,
    pub backup_path: PathBuf,
    pub smoke_version: String,
}

#[derive(Debug, Clone)]
pub enum ClashRsStageOutcome {
    AlreadyLatest { tag: String, version: String },
    Staged(StagedSpecificCore),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseManifestFile {
    pub url: String,
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LatestRustManifest {
    pub version: String,
    #[serde(default)]
    pub upstream_base: Option<String>,
    #[serde(default)]
    pub cargo_version: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default)]
    pub files: Vec<ReleaseManifestFile>,
}

#[derive(Debug, Clone)]
pub struct CheckedAppUpdate {
    pub release_repo: String,
    pub manifest: LatestRustManifest,
    pub release_tag: String,
    pub release_url: String,
    pub release_notes: Option<String>,
    pub is_newer: bool,
    pub asset: Option<ReleaseManifestFile>,
    pub asset_download_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubReleaseMeta {
    #[serde(default)]
    body: String,
}

#[derive(Debug, Deserialize)]
struct GitHubTagItem {
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct GitHubReleaseAssetItem {
    #[serde(default)]
    name: String,
    #[serde(default)]
    digest: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubReleaseListItem {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GitHubReleaseAssetItem>,
}

fn normalize_proxy_prefix(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return None;
    }
    if trimmed.ends_with('/') {
        Some(trimmed.to_string())
    } else {
        Some(format!("{trimmed}/"))
    }
}

/// Builds deduplicated download URL candidates applying `custom_proxy` (if valid) first,
/// followed by [`GITHUB_PROXIES`].
pub fn build_github_url_candidates(raw_url: &str, custom_proxy: &str) -> Vec<String> {
    let mut out = Vec::with_capacity(GITHUB_PROXIES.len() + 1);
    if let Some(custom) = normalize_proxy_prefix(custom_proxy) {
        out.push(format!("{custom}{raw_url}"));
    }
    for &prefix in GITHUB_PROXIES {
        let candidate = if prefix.is_empty() {
            raw_url.to_string()
        } else {
            format!("{prefix}{raw_url}")
        };
        if !out.contains(&candidate) {
            out.push(candidate);
        }
    }
    out
}

fn build_http_client(
    proxy_port: Option<u16>,
    connect_timeout: Duration,
    request_timeout: Duration,
) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(connect_timeout)
        .timeout(request_timeout);

    if let Some(port) = proxy_port.filter(|&p| p > 0) {
        let proxy = reqwest::Proxy::all(format!("http://127.0.0.1:{port}"))
            .context("构造本地 HTTP 代理配置失败")?;
        builder = builder.proxy(proxy);
    } else {
        builder = builder.no_proxy();
    }

    builder.build().context("初始化更新 HTTP 客户端失败")
}

/// Builds ordered `(client, url)` attempts: tries via local `127.0.0.1:{mixed_port}` first when running,
/// then falls back to direct requests across user `github_proxy` + built-in `GITHUB_PROXIES`.
fn build_request_attempts(
    raw_url: &str,
    net: &UpdaterNetworkConfig,
    use_github_mirrors: bool,
    connect_timeout: Duration,
    request_timeout: Duration,
) -> Result<Vec<(reqwest::Client, String)>> {
    let urls = if use_github_mirrors {
        build_github_url_candidates(raw_url, &net.github_proxy)
    } else {
        vec![raw_url.to_string()]
    };

    let mut attempts = Vec::new();
    if let Some(port) = net.mixed_port.filter(|&p| p > 0) {
        if let Ok(proxy_client) = build_http_client(Some(port), connect_timeout, request_timeout) {
            if let Some(first_url) = urls.first() {
                attempts.push((proxy_client.clone(), first_url.clone()));
            }
            if urls.first().map(String::as_str) != Some(raw_url) {
                attempts.push((proxy_client, raw_url.to_string()));
            }
        }
    }

    let direct_client = build_http_client(None, connect_timeout, request_timeout)?;
    for url in urls {
        attempts.push((direct_client.clone(), url));
    }
    Ok(attempts)
}

async fn fetch_text_with_fallback(
    raw_url: &str,
    net: &UpdaterNetworkConfig,
    use_github_mirrors: bool,
    accept_header: Option<&str>,
    timeout: Duration,
) -> Result<String> {
    let attempts = build_request_attempts(
        raw_url,
        net,
        use_github_mirrors,
        Duration::from_secs(8),
        timeout,
    )?;
    let mut last_err = None;

    for (client, url) in attempts {
        let mut req = client.get(&url);
        if let Some(accept) = accept_header {
            req = req.header(reqwest::header::ACCEPT, accept);
        }
        match req.send().await {
            Ok(mut resp) => {
                let status = resp.status();
                if status.is_success() {
                    const MAX_TEXT_BYTES: u64 = 2 * 1024 * 1024;
                    if let Some(len) = resp.content_length() {
                        if len > MAX_TEXT_BYTES {
                            last_err = Some(anyhow::anyhow!(
                                "读取 {url} 响应大小 ({len} bytes) 超出上限 ({MAX_TEXT_BYTES} bytes)"
                            ));
                            continue;
                        }
                    }
                    let mut buf = Vec::new();
                    let mut stream_err = None;
                    loop {
                        match resp.chunk().await {
                            Ok(Some(chunk)) => {
                                let next_len =
                                    (buf.len() as u64).saturating_add(chunk.len() as u64);
                                if next_len > MAX_TEXT_BYTES {
                                    stream_err = Some(anyhow::anyhow!(
                                        "读取 {url} 实际响应大小超出上限 ({MAX_TEXT_BYTES} bytes)"
                                    ));
                                    break;
                                }
                                buf.extend_from_slice(&chunk);
                            }
                            Ok(None) => break,
                            Err(err) => {
                                stream_err =
                                    Some(anyhow::anyhow!("读取 {url} 响应正文失败: {err}"));
                                break;
                            }
                        }
                    }
                    if let Some(err) = stream_err {
                        last_err = Some(err);
                        continue;
                    }
                    match String::from_utf8(buf) {
                        Ok(body) => return Ok(body),
                        Err(err) => {
                            last_err = Some(anyhow::anyhow!("响应正文非有效 UTF-8 ({url}): {err}"));
                        }
                    }
                } else {
                    last_err = Some(anyhow::anyhow!("请求 {url} 返回 HTTP {status}"));
                }
            }
            Err(err) => {
                last_err = Some(anyhow::anyhow!("请求 {url} 失败: {err}"));
            }
        }
    }

    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("无法连接到 {raw_url}")))
}

async fn download_bytes_with_options(
    raw_url: &str,
    net: &UpdaterNetworkConfig,
    use_github_mirrors: bool,
    timeout: Duration,
) -> Result<Vec<u8>> {
    let attempts = build_request_attempts(
        raw_url,
        net,
        use_github_mirrors,
        Duration::from_secs(10),
        timeout,
    )?;
    let mut last_err = None;

    for (client, url) in attempts {
        match client.get(&url).send().await {
            Ok(mut resp) => {
                let status = resp.status();
                if !status.is_success() {
                    last_err = Some(anyhow::anyhow!("下载 {url} 返回 HTTP {status}"));
                    continue;
                }
                if let Some(len) = resp.content_length() {
                    if len > MAX_CORE_ARCHIVE_BYTES {
                        last_err = Some(anyhow::anyhow!(
                            "下载 {url} 响应大小 ({len} bytes) 超出上限 ({MAX_CORE_ARCHIVE_BYTES} bytes)"
                        ));
                        continue;
                    }
                }

                let mut buf = Vec::new();
                let mut stream_err = None;
                loop {
                    match resp.chunk().await {
                        Ok(Some(chunk)) => {
                            let next_len = (buf.len() as u64).saturating_add(chunk.len() as u64);
                            if next_len > MAX_CORE_ARCHIVE_BYTES {
                                stream_err = Some(anyhow::anyhow!(
                                    "下载 {url} 实际大小超出上限 ({MAX_CORE_ARCHIVE_BYTES} bytes)"
                                ));
                                break;
                            }
                            buf.extend_from_slice(&chunk);
                        }
                        Ok(None) => break,
                        Err(err) => {
                            stream_err = Some(anyhow::anyhow!("读取 {url} 下载流失败: {err}"));
                            break;
                        }
                    }
                }

                if let Some(err) = stream_err {
                    last_err = Some(err);
                    continue;
                }
                if buf.is_empty() {
                    last_err = Some(anyhow::anyhow!("下载 {url} 返回空文件"));
                    continue;
                }
                return Ok(buf);
            }
            Err(err) => {
                last_err = Some(anyhow::anyhow!("下载 {url} 失败: {err}"));
            }
        }
    }

    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("无法下载 {raw_url}")))
}

async fn download_bytes_with_fallback(
    raw_url: &str,
    net: &UpdaterNetworkConfig,
    timeout: Duration,
) -> Result<Vec<u8>> {
    download_bytes_with_options(raw_url, net, true, timeout).await
}

async fn download_file_streaming_with_fallback<F>(
    raw_url: &str,
    dest_part_path: &Path,
    net: &UpdaterNetworkConfig,
    mut on_progress: F,
) -> Result<u64>
where
    F: FnMut(u64, Option<u64>),
{
    let attempts = build_request_attempts(
        raw_url,
        net,
        true,
        Duration::from_secs(12),
        Duration::from_secs(300),
    )?;
    let mut last_err = None;

    for (client, url) in attempts {
        let _ = fs::remove_file(dest_part_path);
        match client.get(&url).send().await {
            Ok(mut resp) => {
                let status = resp.status();
                if !status.is_success() {
                    last_err = Some(anyhow::anyhow!("下载 {url} 返回 HTTP {status}"));
                    continue;
                }

                let total_len = resp.content_length();
                if let Some(len) = total_len {
                    if len > MAX_APP_INSTALLER_BYTES {
                        last_err = Some(anyhow::anyhow!(
                            "下载 {url} 响应大小 ({len} bytes) 超出安装包上限 ({MAX_APP_INSTALLER_BYTES} bytes)"
                        ));
                        continue;
                    }
                }

                let mut file = match File::create(dest_part_path) {
                    Ok(f) => f,
                    Err(err) => {
                        return Err(err).with_context(|| {
                            format!("创建更新临时文件失败: {}", dest_part_path.display())
                        });
                    }
                };

                let mut downloaded = 0u64;
                let mut last_reported_bytes = 0u64;
                let mut last_report_at = Instant::now();
                let mut stream_err = None;

                on_progress(0, total_len);
                loop {
                    match resp.chunk().await {
                        Ok(Some(chunk)) => {
                            let next_downloaded = downloaded.saturating_add(chunk.len() as u64);
                            if next_downloaded > MAX_APP_INSTALLER_BYTES {
                                stream_err = Some(anyhow::anyhow!(
                                    "下载 {url} 实际写入大小超出安装包上限 ({MAX_APP_INSTALLER_BYTES} bytes)"
                                ));
                                break;
                            }
                            if let Err(err) = file.write_all(&chunk) {
                                stream_err = Some(anyhow::anyhow!("写入更新临时文件失败: {err}"));
                                break;
                            }
                            downloaded = next_downloaded;
                            if downloaded.saturating_sub(last_reported_bytes) >= 128 * 1024
                                || last_report_at.elapsed() >= Duration::from_millis(80)
                            {
                                last_reported_bytes = downloaded;
                                last_report_at = Instant::now();
                                on_progress(downloaded, total_len);
                            }
                        }
                        Ok(None) => break,
                        Err(err) => {
                            stream_err = Some(anyhow::anyhow!("读取 {url} 数据块失败: {err}"));
                            break;
                        }
                    }
                }

                if let Some(err) = stream_err {
                    drop(file);
                    let _ = fs::remove_file(dest_part_path);
                    last_err = Some(err);
                    continue;
                }

                if downloaded == 0 {
                    drop(file);
                    let _ = fs::remove_file(dest_part_path);
                    last_err = Some(anyhow::anyhow!("下载 {url} 得到 0 字节文件"));
                    continue;
                }

                if let Err(err) = file.sync_all() {
                    drop(file);
                    let _ = fs::remove_file(dest_part_path);
                    return Err(err).with_context(|| {
                        format!("刷新更新临时文件失败: {}", dest_part_path.display())
                    });
                }
                drop(file);
                on_progress(downloaded, total_len);
                return Ok(downloaded);
            }
            Err(err) => {
                last_err = Some(anyhow::anyhow!("下载 {url} 失败: {err}"));
            }
        }
    }

    let _ = fs::remove_file(dest_part_path);
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("无法下载更新文件 {raw_url}")))
}

fn sanitize_version_token(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        anyhow::bail!("版本响应内容为空或长度异常");
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("<!doctype") || lower.starts_with("<html") {
        anyhow::bail!("收到 HTML 页面而非版本号文本");
    }
    let first_line = trimmed.lines().next().unwrap_or("").trim();
    if first_line.is_empty()
        || first_line.contains("..")
        || !first_line
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        anyhow::bail!("版本字符串格式非法: '{first_line}'");
    }
    Ok(first_line.to_string())
}

fn sanitize_clash_rs_version_token(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 96 {
        anyhow::bail!("Clash RS 版本响应内容为空或长度异常");
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("<!doctype") || lower.starts_with("<html") {
        anyhow::bail!("收到 HTML 页面而非版本号文本");
    }
    let first_line = trimmed.lines().next().unwrap_or("").trim();
    if first_line.is_empty()
        || !first_line
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        || first_line.contains("..")
        || !first_line
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
    {
        anyhow::bail!("Clash RS 版本字符串格式非法: '{first_line}'");
    }
    Ok(first_line.to_string())
}

/// Validates a Clash RS release tag (`latest` or `v*`/`V*`, allowing `+` for nightly builds).
pub fn validate_clash_rs_tag(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let is_latest = trimmed == "latest";
    let is_version_tag = (trimmed.starts_with('v') || trimmed.starts_with('V'))
        && trimmed
            .as_bytes()
            .get(1)
            .is_some_and(u8::is_ascii_alphanumeric);
    if (!is_latest && !is_version_tag)
        || trimmed.len() > 96
        || trimmed.contains("..")
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
    {
        anyhow::bail!("无效的 Clash RS 发布标签: '{raw}'");
    }
    Ok(trimmed.to_string())
}

fn encode_clash_rs_tag_path_segment(tag: &str) -> String {
    tag.replace('+', "%2B")
}

async fn resolve_clash_rs_latest_tag(
    net: &UpdaterNetworkConfig,
    source: ClashRsRepoSource,
) -> Result<String> {
    #[derive(serde::Deserialize)]
    struct LatestRelease {
        tag_name: String,
    }
    let latest_api_url = clash_rs_latest_api_url(source);
    if let Ok(json_text) = fetch_text_with_fallback(
        &latest_api_url,
        net,
        false,
        Some("application/vnd.github+json"),
        Duration::from_secs(15),
    )
    .await
    {
        if let Ok(rel) = serde_json::from_str::<LatestRelease>(&json_text) {
            if let Ok(safe_tag) = validate_clash_rs_tag(&rel.tag_name) {
                return Ok(safe_tag);
            }
        }
    }

    // Fallback when GitHub API is unreachable or rate-limited: fetch `version.txt` directly.
    // Nightly/alpha builds include `+sha.*` and publish under tag `latest`.
    let version_url = clash_rs_version_url(source);
    let raw_ver = fetch_text_with_fallback(&version_url, net, false, None, Duration::from_secs(15))
        .await
        .with_context(|| format!("直连 GitHub 拉取 {} 最新版本信息失败", source.repo_slug()))?;
    let clean_ver = sanitize_clash_rs_version_token(&raw_ver)?;
    let tag = if clean_ver == "latest" || clean_ver.contains('+') {
        "latest".to_string()
    } else if clean_ver.starts_with('v') || clean_ver.starts_with('V') {
        clean_ver
    } else {
        format!("v{clean_ver}")
    };
    validate_clash_rs_tag(&tag)
}

/// Fetches the latest version token for the selected Clash RS release source.
pub async fn fetch_latest_clash_rs_version(
    net: &UpdaterNetworkConfig,
    source: ClashRsRepoSource,
) -> Result<String> {
    let url = clash_rs_version_url(source);
    let raw = fetch_text_with_fallback(&url, net, true, None, Duration::from_secs(15)).await?;
    sanitize_clash_rs_version_token(&raw)
}

/// Fetches the latest upstream version string for a Mihomo channel (`Stable`, `Alpha`, or `Smart`).
/// Returns `Ok(None)` for `MihomoSpecific` and `ClashRs`.
pub async fn fetch_latest_mihomo_channel_version(
    net: &UpdaterNetworkConfig,
    variant: CoreVariant,
) -> Result<Option<String>> {
    let url = match variant {
        CoreVariant::Mihomo => MIHOMO_STABLE_VERSION_URL,
        CoreVariant::MihomoAlpha => MIHOMO_ALPHA_VERSION_URL,
        CoreVariant::MihomoSmart => MIHOMO_SMART_VERSION_URL,
        CoreVariant::MihomoSpecific | CoreVariant::ClashRs => return Ok(None),
    };
    let raw = fetch_text_with_fallback(url, net, true, None, Duration::from_secs(15)).await?;
    Ok(Some(sanitize_version_token(&raw)?))
}

/// Pure check deciding whether an already-installed Clash RS binary matches the target release:
/// - Matching SHA-256 digest (covers Windows/Linux, `<data_dir>/cores/clash-rs`, and `latest` tags)
/// - Or, when `allow_version_fallback` is true (macOS ad-hoc `codesign` on bundled
///   `Contents/Resources/sidecar/clash-rs` whose file digest differs from GitHub's unsigned asset)
///   and the remote tag is versioned (not `latest`), an exact normalized version match (preserving
///   intentional Fork <-> Official source switches).
pub(crate) fn is_installed_clash_rs_already_latest(
    local_sha256: Option<&str>,
    expected_sha256: &str,
    local_version: Option<&str>,
    remote_tag: &str,
    allow_version_fallback: bool,
) -> bool {
    if local_sha256.is_some_and(|h| h.eq_ignore_ascii_case(expected_sha256)) {
        return true;
    }
    if allow_version_fallback && !remote_tag.trim().eq_ignore_ascii_case("latest") {
        if let Some(lv) = local_version {
            if cp_types::is_core_version_up_to_date(lv, remote_tag, false) {
                return true;
            }
        }
    }
    false
}

pub(crate) fn format_clash_rs_already_latest_version(
    local_ver: Option<&str>,
    safe_tag: &str,
) -> String {
    local_ver
        .map(cp_types::normalize_core_version)
        .filter(|v| !v.is_empty() && v != "unknown")
        .map(|v| {
            if v.as_bytes().first().is_some_and(u8::is_ascii_digit) {
                format!("v{v}")
            } else {
                v
            }
        })
        .unwrap_or_else(|| safe_tag.to_string())
}

/// Fetches latest upstream version strings for Mihomo Stable, Clash RS, Alpha, and Smart cores concurrently.
pub async fn check_latest_core_versions(
    net: &UpdaterNetworkConfig,
    clash_rs_source: ClashRsRepoSource,
) -> LatestCoreVersions {
    let clash_rs_ver_url = clash_rs_version_url(clash_rs_source);
    let (stable_res, clash_rs_res, alpha_res, smart_res) = tokio::join!(
        fetch_text_with_fallback(
            MIHOMO_STABLE_VERSION_URL,
            net,
            true,
            None,
            Duration::from_secs(15)
        ),
        fetch_text_with_fallback(&clash_rs_ver_url, net, true, None, Duration::from_secs(15)),
        fetch_text_with_fallback(
            MIHOMO_ALPHA_VERSION_URL,
            net,
            true,
            None,
            Duration::from_secs(15)
        ),
        fetch_text_with_fallback(
            MIHOMO_SMART_VERSION_URL,
            net,
            true,
            None,
            Duration::from_secs(15)
        ),
    );

    let mut out = LatestCoreVersions::default();

    match stable_res.and_then(|s| sanitize_version_token(&s)) {
        Ok(ver) => out.stable = Some(ver),
        Err(err) => out.errors.push(format!("Stable: {err}")),
    }
    match clash_rs_res.and_then(|s| sanitize_clash_rs_version_token(&s)) {
        Ok(ver) => out.clash_rs = Some(ver),
        Err(err) => out.errors.push(format!("Clash RS: {err}")),
    }
    match alpha_res.and_then(|s| sanitize_version_token(&s)) {
        Ok(ver) => out.alpha = Some(ver),
        Err(err) => out.errors.push(format!("Alpha: {err}")),
    }
    match smart_res.and_then(|s| sanitize_version_token(&s)) {
        Ok(ver) => out.smart = Some(ver),
        Err(err) => out.errors.push(format!("Smart: {err}")),
    }

    out
}

/// Maps `(os, arch)` to the official `oxi-proxy/clash-rs` release binary asset name.
pub fn clash_rs_release_asset_name(os: &str, arch: &str) -> Result<&'static str> {
    match (os, arch) {
        ("windows", "x86_64") => Ok("clash-rs-x86_64-pc-windows-msvc.exe"),
        ("windows", "aarch64") => Ok("clash-rs-aarch64-pc-windows-msvc.exe"),
        ("windows", "x86") => Ok("clash-rs-i686-pc-windows-msvc.exe"),
        ("macos", "aarch64") => Ok("clash-rs-aarch64-apple-darwin"),
        ("macos", "x86_64") => Ok("clash-rs-x86_64-apple-darwin"),
        ("linux", "x86_64") => Ok("clash-rs-x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Ok("clash-rs-aarch64-unknown-linux-gnu"),
        _ => anyhow::bail!("暂不支持当前平台架构 ({os}/{arch}) 的 Clash RS 自动下载"),
    }
}

/// Parses a `SHA256SUMS` file and returns the validated 64-hex SHA-256 digest matching `asset_name`.
/// Rejects conflicting duplicate entries for the same asset name.
pub fn parse_sha256sums_for_asset(sums_text: &str, asset_name: &str) -> Result<String> {
    let target = asset_name.trim();
    let mut found: Option<String> = None;
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let (Some(digest), Some(raw_name), None) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let clean_name = raw_name
            .strip_prefix("*./")
            .or_else(|| raw_name.strip_prefix("./*"))
            .or_else(|| raw_name.strip_prefix("./"))
            .or_else(|| raw_name.strip_prefix('*'))
            .unwrap_or(raw_name);
        if clean_name == target {
            let lower = digest.to_ascii_lowercase();
            if lower.len() != 64 || !lower.bytes().all(|b| b.is_ascii_hexdigit()) {
                anyhow::bail!("SHA256SUMS 中 {target} 的摘要格式无效");
            }
            if let Some(ref prev) = found {
                if prev != &lower {
                    anyhow::bail!("SHA256SUMS 中 {target} 存在冲突的重复摘要");
                }
            } else {
                found = Some(lower);
            }
        }
    }
    found.with_context(|| format!("未在 SHA256SUMS 中找到 {target} 的校验摘要"))
}

/// Parses a GitHub Release asset digest string of the form `"sha256:<64-hex>"`
/// (trimmed, case-insensitive) into a lowercase 64-character hex string.
pub fn parse_github_asset_sha256_digest(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let prefix = trimmed.get(..7)?;
    if !prefix.eq_ignore_ascii_case("sha256:") {
        return None;
    }
    let hex = trimmed.get(7..)?;
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(hex.to_ascii_lowercase())
    } else {
        None
    }
}

/// Parses a GitHub Releases API JSON array into validated, deduplicated Clash RS release tags
/// in release order, skipping drafts and releases whose asset list lacks `expected_asset_name`.
pub(crate) fn parse_clash_rs_release_tags_json(
    raw_json: &str,
    expected_asset_name: &str,
) -> Result<Vec<String>> {
    let releases: Vec<GitHubReleaseListItem> =
        serde_json::from_str(raw_json).context("解析 GitHub Releases API JSON 响应失败")?;
    let mut tags = Vec::new();
    for rel in releases {
        if rel.draft {
            continue;
        }
        if !rel.assets.iter().any(|a| a.name == expected_asset_name) {
            continue;
        }
        if let Ok(clean_tag) = validate_clash_rs_tag(&rel.tag_name) {
            if !tags.contains(&clean_tag) {
                tags.push(clean_tag);
            }
        }
    }
    Ok(tags)
}

pub(crate) fn parse_clash_rs_release_asset_sha256_json(
    raw_json: &str,
    expected_asset_name: &str,
) -> Option<String> {
    let rel: GitHubReleaseListItem = serde_json::from_str(raw_json).ok()?;
    rel.assets
        .iter()
        .find(|a| a.name == expected_asset_name)
        .and_then(|a| a.digest.as_deref())
        .and_then(parse_github_asset_sha256_digest)
}

/// Fetches published Clash RS release tags for `source` matching the current platform asset,
/// with a 5-minute in-memory cache per source.
pub async fn fetch_clash_rs_tags(
    net: &UpdaterNetworkConfig,
    source: ClashRsRepoSource,
    force_refresh: bool,
) -> Result<Vec<String>> {
    let cache = CLASH_RS_TAGS_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if !force_refresh {
        let guard = cache.lock();
        if let Some((fetched_at, tags)) = guard.get(source.as_str()) {
            if fetched_at.elapsed() < TAGS_CACHE_TTL && !tags.is_empty() {
                return Ok(tags.clone());
            }
        }
    }

    let asset_name = clash_rs_release_asset_name(std::env::consts::OS, std::env::consts::ARCH)?;
    let api_url = clash_rs_releases_api_url(source);
    let raw_json = fetch_text_with_fallback(
        &api_url,
        net,
        false,
        Some("application/vnd.github+json"),
        Duration::from_secs(20),
    )
    .await
    .with_context(|| format!("获取 {} 历史版本标签失败", source.repo_slug()))?;

    let tags = parse_clash_rs_release_tags_json(&raw_json, asset_name)?;
    if tags.is_empty() {
        anyhow::bail!(
            "未在 {} 仓库中发现适用于当前平台的可用版本标签",
            source.repo_slug()
        );
    }

    cache
        .lock()
        .insert(source.as_str(), (Instant::now(), tags.clone()));
    Ok(tags)
}

async fn resolve_clash_rs_tag_sha256(
    net: &UpdaterNetworkConfig,
    source: ClashRsRepoSource,
    safe_tag: &str,
    asset_name: &str,
    require_checksum: bool,
) -> Result<Option<String>> {
    let encoded_tag = encode_clash_rs_tag_path_segment(safe_tag);
    let download_base = clash_rs_download_base_url(source);
    let pinned_sums_url = format!("{download_base}/{encoded_tag}/SHA256SUMS");

    match fetch_text_with_fallback(&pinned_sums_url, net, false, None, Duration::from_secs(15))
        .await
    {
        Ok(sums_text) => {
            let digest = parse_sha256sums_for_asset(&sums_text, asset_name)?;
            Ok(Some(digest))
        }
        Err(sums_err) => {
            if require_checksum {
                return Err(sums_err).with_context(|| {
                    format!(
                        "直连 GitHub 拉取 {} 固定版本 SHA256SUMS 失败",
                        source.repo_slug()
                    )
                });
            }
            let tag_api_url = clash_rs_release_by_tag_api_url(source, &encoded_tag);
            if let Ok(json_text) = fetch_text_with_fallback(
                &tag_api_url,
                net,
                false,
                Some("application/vnd.github+json"),
                Duration::from_secs(15),
            )
            .await
            {
                if let Some(digest) =
                    parse_clash_rs_release_asset_sha256_json(&json_text, asset_name)
                {
                    return Ok(Some(digest));
                }
            }
            Ok(None)
        }
    }
}

/// Checks whether the installed Clash RS binary already matches `explicit_tag` (or the latest
/// release when `explicit_tag` is `None`) from `source`, returning
/// `ClashRsStageOutcome::AlreadyLatest` without downloading when up to date. Otherwise invokes
/// `on_download_start(&safe_tag)`, downloads the release binary, verifies its SHA-256 in memory
/// against `SHA256SUMS` (or GitHub API asset `digest` for historical tags lacking `SHA256SUMS`,
/// falling back to direct-from-GitHub-only download without third-party mirrors when no digest is
/// published), writes to a unique non-symlink temp file, sets `0o755` on Unix, and smoke-tests `-v`.
pub async fn stage_clash_rs_core_tag_checked<F>(
    data_dir: &Path,
    net: &UpdaterNetworkConfig,
    source: ClashRsRepoSource,
    explicit_tag: Option<&str>,
    active_clash_rs_version: Option<&str>,
    on_download_start: F,
) -> Result<ClashRsStageOutcome>
where
    F: FnOnce(&str) + Send,
{
    let asset_name = clash_rs_release_asset_name(std::env::consts::OS, std::env::consts::ARCH)?;
    // Resolve the authoritative release tag directly from GitHub (local proxy allowed, third-party
    // mirrors skipped) and pin checksum + binary download to that exact tag so `latest` nightly
    // releases and version tags cannot skew across releases.
    let (safe_tag, expected_sha_opt) = match explicit_tag {
        Some(raw) => {
            let tag = validate_clash_rs_tag(raw)?;
            let sha = resolve_clash_rs_tag_sha256(net, source, &tag, asset_name, false).await?;
            (tag, sha)
        }
        None => {
            let tag = resolve_clash_rs_latest_tag(net, source).await?;
            let sha = resolve_clash_rs_tag_sha256(net, source, &tag, asset_name, true).await?;
            (tag, sha)
        }
    };
    let encoded_tag = encode_clash_rs_tag_path_segment(&safe_tag);
    let download_base = clash_rs_download_base_url(source);

    if let Some(ref expected_sha256) = expected_sha_opt {
        if let Some(existing_bin) =
            crate::manager::locate_core_binary_app_dirs_only(data_dir, CoreVariant::ClashRs)
        {
            let existing_for_hash = existing_bin.clone();
            let local_sha256 = tokio::task::spawn_blocking(move || {
                compute_file_sha256_hex(&existing_for_hash).ok()
            })
            .await
            .ok()
            .flatten();

            let active_ver = active_clash_rs_version
                .map(str::trim)
                .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("unknown"))
                .map(str::to_string);
            // Only permit macOS version-string fallback for the ad-hoc codesigned bundled Fork
            // sidecar (or an identical copy). Never bypass SHA-256 comparison for Official source
            // so Fork <-> Official switches on matching version tags (e.g. `v0.13.0`) always install
            // the target repository's binary.
            let allow_ver_fallback = if cfg!(target_os = "macos")
                && source == ClashRsRepoSource::Fork
            {
                crate::manager::locate_bundled_sidecar_binary(data_dir, CoreVariant::ClashRs)
                    .is_some_and(|bundled| {
                        let same_path =
                            match (fs::canonicalize(&existing_bin), fs::canonicalize(&bundled)) {
                                (Ok(a), Ok(b)) => a == b,
                                _ => existing_bin == bundled,
                            };
                        if same_path {
                            true
                        } else if let Some(ref lsha) = local_sha256 {
                            compute_file_sha256_hex(&bundled)
                                .is_ok_and(|bsha| bsha.eq_ignore_ascii_case(lsha))
                        } else {
                            false
                        }
                    })
            } else {
                false
            };

            let sha_matches = local_sha256
                .as_deref()
                .is_some_and(|h| h.eq_ignore_ascii_case(expected_sha256));

            let local_ver = if sha_matches {
                if active_ver.is_some() {
                    active_ver
                } else if safe_tag.eq_ignore_ascii_case("latest") {
                    smoke_test_core_binary(&existing_bin).await.ok()
                } else {
                    Some(safe_tag.clone())
                }
            } else if allow_ver_fallback
                && !safe_tag.eq_ignore_ascii_case("latest")
                && active_ver.is_none()
            {
                smoke_test_core_binary(&existing_bin).await.ok()
            } else {
                active_ver
            };

            if is_installed_clash_rs_already_latest(
                local_sha256.as_deref(),
                expected_sha256,
                local_ver.as_deref(),
                &safe_tag,
                allow_ver_fallback,
            ) {
                let version =
                    format_clash_rs_already_latest_version(local_ver.as_deref(), &safe_tag);
                return Ok(ClashRsStageOutcome::AlreadyLatest {
                    tag: safe_tag,
                    version,
                });
            }
        }
    }

    on_download_start(&safe_tag);
    let download_url = format!("{download_base}/{encoded_tag}/{asset_name}");

    let bin_bytes = if let Some(ref expected_sha256) = expected_sha_opt {
        let bytes =
            download_bytes_with_fallback(&download_url, net, Duration::from_secs(180)).await?;
        if bytes.is_empty() {
            anyhow::bail!("下载的 Clash RS 二进制为空");
        }
        // Verify digest directly in memory before creating or chmod'ing any file on disk.
        let computed_sha256 = {
            let mut hasher = Sha256::new();
            hasher.update(&bytes);
            format!("{:x}", hasher.finalize())
        };
        if !computed_sha256.eq_ignore_ascii_case(expected_sha256) {
            anyhow::bail!(
                "Clash RS SHA-256 校验失败: 期望 {expected_sha256}，实际 {computed_sha256}"
            );
        }
        bytes
    } else {
        // Historical release without `SHA256SUMS` or GitHub API digest: download directly from
        // GitHub only (never third-party mirrors), enforcing `MAX_CORE_ARCHIVE_BYTES`, followed by
        // mandatory `-v` smoke test before committing.
        let bytes =
            download_bytes_with_options(&download_url, net, false, Duration::from_secs(180))
                .await?;
        if bytes.is_empty() {
            anyhow::bail!("下载的 Clash RS 二进制为空");
        }
        bytes
    };

    let cores_dir = dirs::cores_dir(data_dir);
    fs::create_dir_all(&cores_dir)
        .with_context(|| format!("创建 cores 目录失败: {}", cores_dir.display()))?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let (tmp_name, target_name, backup_name) = if cfg!(windows) {
        (
            format!("clash-rs.{pid}.{nonce}.tmp.exe"),
            "clash-rs.exe",
            "clash-rs.exe.bak",
        )
    } else {
        (
            format!("clash-rs.{pid}.{nonce}.tmp"),
            "clash-rs",
            "clash-rs.bak",
        )
    };
    let tmp_path = cores_dir.join(tmp_name);
    let target_path = cores_dir.join(target_name);
    let backup_path = cores_dir.join(backup_name);

    let tmp_for_write = tmp_path.clone();
    let write_res = tokio::task::spawn_blocking(move || -> Result<()> {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o755).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = opts
            .open(&tmp_for_write)
            .with_context(|| format!("创建 Clash RS 临时文件失败: {}", tmp_for_write.display()))?;
        file.write_all(&bin_bytes)
            .with_context(|| format!("写入 Clash RS 临时文件失败: {}", tmp_for_write.display()))?;
        file.sync_all()
            .with_context(|| format!("刷新 Clash RS 临时文件失败: {}", tmp_for_write.display()))?;
        Ok(())
    })
    .await;
    match write_res {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        Err(join_err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(anyhow::anyhow!(
                "写入 Clash RS 临时文件任务异常中断: {join_err}"
            ));
        }
    }

    let smoke_version = match smoke_test_core_binary(&tmp_path).await {
        Ok(ver) => ver,
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    };

    Ok(ClashRsStageOutcome::Staged(StagedSpecificCore {
        tag: safe_tag,
        tmp_path,
        target_path,
        backup_path,
        smoke_version,
    }))
}

/// Checks whether the installed Clash RS binary already matches the latest release from `source`,
/// returning `ClashRsStageOutcome::AlreadyLatest` without downloading when up to date. Otherwise
/// invokes `on_download_start(&safe_tag)`, downloads the release binary, verifies its SHA-256 in
/// memory against `SHA256SUMS` pinned to `{safe_tag}` fetched directly from GitHub (no third-party
/// mirror trust for checksum metadata), writes to a unique non-symlink temp file, sets `0o755` on
/// Unix, and smoke-tests `-v`.
pub async fn stage_clash_rs_core_checked<F>(
    data_dir: &Path,
    net: &UpdaterNetworkConfig,
    source: ClashRsRepoSource,
    active_clash_rs_version: Option<&str>,
    on_download_start: F,
) -> Result<ClashRsStageOutcome>
where
    F: FnOnce(&str) + Send,
{
    stage_clash_rs_core_tag_checked(
        data_dir,
        net,
        source,
        None,
        active_clash_rs_version,
        on_download_start,
    )
    .await
}

/// Convenience wrapper running [`stage_clash_rs_core_checked`] with default no-op progress callback.
pub async fn stage_clash_rs_core(
    data_dir: &Path,
    net: &UpdaterNetworkConfig,
    source: ClashRsRepoSource,
) -> Result<ClashRsStageOutcome> {
    stage_clash_rs_core_checked(data_dir, net, source, None, |_| {}).await
}

/// Validates a `MetaCubeX/mihomo` release tag (must start with `v` and contain only safe filename chars).
pub fn validate_mihomo_tag(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('v')
        || trimmed.len() < 2
        || trimmed.len() > 64
        || trimmed.contains("..")
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        anyhow::bail!("无效的 Mihomo 历史版本标签: '{raw}'");
    }
    Ok(trimmed.to_string())
}

/// Fetches official `MetaCubeX/mihomo` release tags (`v*`) with a 5-minute in-memory cache.
pub async fn fetch_mihomo_tags(
    net: &UpdaterNetworkConfig,
    force_refresh: bool,
) -> Result<Vec<String>> {
    let cache = MIHOMO_TAGS_CACHE.get_or_init(|| Mutex::new(None));
    if !force_refresh {
        let guard = cache.lock();
        if let Some((fetched_at, tags)) = guard.as_ref() {
            if fetched_at.elapsed() < TAGS_CACHE_TTL && !tags.is_empty() {
                return Ok(tags.clone());
            }
        }
    }

    let raw_json = fetch_text_with_fallback(
        MIHOMO_TAGS_API_URL,
        net,
        false,
        Some("application/vnd.github+json"),
        Duration::from_secs(20),
    )
    .await
    .context("获取 MetaCubeX/mihomo 历史版本标签失败")?;

    let items: Vec<GitHubTagItem> =
        serde_json::from_str(&raw_json).context("解析 GitHub Tags API JSON 响应失败")?;
    let mut tags = Vec::new();
    for item in items {
        if let Ok(clean) = validate_mihomo_tag(&item.name) {
            if !tags.contains(&clean) {
                tags.push(clean);
            }
        }
    }
    if tags.is_empty() {
        anyhow::bail!("未在 MetaCubeX/mihomo 仓库中发现可用的 v* 版本标签");
    }

    *cache.lock() = Some((Instant::now(), tags.clone()));
    Ok(tags)
}

/// Resolves the official `MetaCubeX/mihomo` release asset filename for `(os, arch, tag)`.
pub fn mihomo_release_asset_name(tag: &str, os: &str, arch: &str) -> Result<String> {
    let clean_tag = validate_mihomo_tag(tag)?;
    let name = match (os, arch) {
        ("windows", "x86_64") => format!("mihomo-windows-amd64-compatible-{clean_tag}.zip"),
        ("windows", "aarch64") => format!("mihomo-windows-arm64-{clean_tag}.zip"),
        ("windows", "x86") => format!("mihomo-windows-386-{clean_tag}.zip"),
        ("macos", "aarch64") => format!("mihomo-darwin-arm64-{clean_tag}.gz"),
        ("macos", "x86_64") => format!("mihomo-darwin-amd64-compatible-{clean_tag}.gz"),
        ("linux", "x86_64") => format!("mihomo-linux-amd64-compatible-{clean_tag}.gz"),
        ("linux", "aarch64") => format!("mihomo-linux-arm64-{clean_tag}.gz"),
        _ => anyhow::bail!("当前平台暂不支持自动下载指定内核版本: {os}/{arch}"),
    };
    Ok(name)
}

fn extract_core_archive_to_file(archive_bytes: &[u8], is_zip: bool, tmp_path: &Path) -> Result<()> {
    if let Some(parent) = tmp_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("创建内核目录失败: {}", parent.display()))?;
    }

    let mut out = File::create(tmp_path)
        .with_context(|| format!("创建内核临时文件失败: {}", tmp_path.display()))?;

    let write_res = if is_zip {
        (|| -> Result<u64> {
            let mut archive = zip::ZipArchive::new(Cursor::new(archive_bytes))
                .context("打开 Mihomo .zip 压缩包失败")?;
            let mut chosen_idx: Option<usize> = None;
            let mut fallback_idx: Option<(usize, u64)> = None;

            for i in 0..archive.len() {
                let entry = archive.by_index(i).context("读取 zip 条目失败")?;
                let raw_name = entry.name();
                if raw_name.contains("..") {
                    anyhow::bail!("Mihomo .zip 包含非法路径穿越条目: '{raw_name}'");
                }
                if entry.is_dir() || entry.is_symlink() {
                    continue;
                }
                let Some(enclosed) = entry.enclosed_name() else {
                    continue;
                };
                let lower = raw_name.to_ascii_lowercase();
                if lower.ends_with(".exe")
                    || enclosed
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.to_ascii_lowercase().starts_with("mihomo"))
                {
                    chosen_idx = Some(i);
                    break;
                }
                let size = entry.size();
                if fallback_idx.is_none_or(|(_, best_sz)| size > best_sz) {
                    fallback_idx = Some((i, size));
                }
            }

            let idx = chosen_idx
                .or_else(|| fallback_idx.map(|(i, _)| i))
                .context("Mihomo .zip 压缩包中未找到内核可执行文件")?;
            let entry = archive.by_index(idx).context("提取 zip 内核条目失败")?;
            let mut limited = entry.take(MAX_EXTRACTED_CORE_BYTES + 1);
            let written = std::io::copy(&mut limited, &mut out).context("解压 zip 内核文件失败")?;
            if written > MAX_EXTRACTED_CORE_BYTES {
                anyhow::bail!(
                    "解压后的 Mihomo 内核体积超出上限 ({MAX_EXTRACTED_CORE_BYTES} bytes)"
                );
            }
            Ok(written)
        })()
    } else {
        (|| -> Result<u64> {
            let decoder = flate2::read::GzDecoder::new(Cursor::new(archive_bytes));
            let mut limited = decoder.take(MAX_EXTRACTED_CORE_BYTES + 1);
            let written = std::io::copy(&mut limited, &mut out).context("解压 .gz 内核文件失败")?;
            if written > MAX_EXTRACTED_CORE_BYTES {
                anyhow::bail!(
                    "解压后的 Mihomo 内核体积超出上限 ({MAX_EXTRACTED_CORE_BYTES} bytes)"
                );
            }
            Ok(written)
        })()
    };

    match write_res {
        Ok(0) => {
            drop(out);
            let _ = fs::remove_file(tmp_path);
            anyhow::bail!("解压后的 Mihomo 内核文件为空 (0 bytes)");
        }
        Ok(_) => {
            if let Err(err) = out.sync_all() {
                drop(out);
                let _ = fs::remove_file(tmp_path);
                return Err(err)
                    .with_context(|| format!("刷新内核临时文件失败: {}", tmp_path.display()));
            }
            drop(out);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Err(err) = fs::set_permissions(tmp_path, fs::Permissions::from_mode(0o755)) {
                    let _ = fs::remove_file(tmp_path);
                    return Err(err).with_context(|| {
                        format!("设置内核可执行权限失败: {}", tmp_path.display())
                    });
                }
            }
            Ok(())
        }
        Err(err) => {
            drop(out);
            let _ = fs::remove_file(tmp_path);
            Err(err)
        }
    }
}

fn is_transient_etxtbsy(err: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        err.raw_os_error() == Some(libc::ETXTBSY)
    }
    #[cfg(not(unix))]
    {
        let _ = err;
        false
    }
}

pub(crate) async fn smoke_test_core_binary(bin_path: &Path) -> Result<String> {
    let mut attempt = 0u8;
    let output = loop {
        let mut cmd = Command::new(bin_path);
        #[cfg(windows)]
        {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd.kill_on_drop(true)
            .arg("-v")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        match tokio::time::timeout(Duration::from_secs(8), cmd.output())
            .await
            .context("执行内核 -v 冒烟校验超时")?
        {
            Ok(out) => break out,
            Err(err) if is_transient_etxtbsy(&err) && attempt < 3 => {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(20 * u64::from(attempt))).await;
            }
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("执行内核冒烟校验失败: {}", bin_path.display()));
            }
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !output.status.success() {
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        anyhow::bail!(
            "下载的内核未通过 -v 冒烟校验 (exit={}): {detail}",
            output.status
        );
    }

    let first_line = stdout
        .lines()
        .next()
        .or_else(|| stderr.lines().next())
        .unwrap_or("")
        .trim()
        .to_string();
    if first_line.is_empty() {
        anyhow::bail!("内核 -v 冒烟校验输出为空，已拒绝安装");
    }
    Ok(first_line)
}

/// Downloads, extracts, `chmod 0755`s, and `-v` smoke-tests a specific `MetaCubeX/mihomo` tag
/// into `<data_dir>/cores/mihomo-specific.tmp(.exe)` WITHOUT touching the live binary yet.
pub async fn stage_specific_core(
    tag: &str,
    data_dir: &Path,
    net: &UpdaterNetworkConfig,
) -> Result<StagedSpecificCore> {
    let clean_tag = validate_mihomo_tag(tag)?;
    let asset_name =
        mihomo_release_asset_name(&clean_tag, std::env::consts::OS, std::env::consts::ARCH)?;
    let is_zip = asset_name.ends_with(".zip");
    let download_url =
        format!("https://github.com/MetaCubeX/mihomo/releases/download/{clean_tag}/{asset_name}");

    let archive_bytes =
        download_bytes_with_fallback(&download_url, net, Duration::from_secs(180)).await?;

    let cores_dir = dirs::cores_dir(data_dir);
    let (tmp_name, target_name, backup_name) = if cfg!(windows) {
        (
            "mihomo-specific.tmp.exe",
            "mihomo-specific.exe",
            "mihomo-specific.exe.bak",
        )
    } else {
        (
            "mihomo-specific.tmp",
            "mihomo-specific",
            "mihomo-specific.bak",
        )
    };
    let tmp_path = cores_dir.join(tmp_name);
    let target_path = cores_dir.join(target_name);
    let backup_path = cores_dir.join(backup_name);

    let tmp_for_extract = tmp_path.clone();
    tokio::task::spawn_blocking(move || {
        extract_core_archive_to_file(&archive_bytes, is_zip, &tmp_for_extract)
    })
    .await
    .context("内核解压后台任务异常中断")??;

    let smoke_version = match smoke_test_core_binary(&tmp_path).await {
        Ok(ver) => ver,
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    };

    Ok(StagedSpecificCore {
        tag: clean_tag,
        tmp_path,
        target_path,
        backup_path,
        smoke_version,
    })
}

/// Maximum number of retries when a Windows rename/unlink hits a transient sharing violation.
#[cfg(windows)]
const MAX_TRANSIENT_FS_RETRIES: u32 = 20;

/// Returns `true` for Windows error codes that a freshly written/executed executable commonly
/// reports while antivirus real-time scanning or kernel image teardown still holds the file.
#[cfg(any(windows, test))]
fn is_transient_sharing_violation_code(code: i32) -> bool {
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    matches!(
        code,
        ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION
    )
}

#[cfg(windows)]
fn is_transient_sharing_violation(err: &std::io::Error) -> bool {
    err.raw_os_error()
        .is_some_and(is_transient_sharing_violation_code)
}

/// Exponential backoff (25ms → 50ms → 100ms → 200ms → 400ms → 500ms cap) for transient FS
/// retries; 20 retries add up to roughly 8.3s of total wait.
#[cfg(any(windows, test))]
fn transient_fs_retry_delay(attempt: u32) -> Duration {
    let shift = attempt.min(5);
    Duration::from_millis((25u64 << shift).min(500))
}

/// Runs `op`, retrying transient Windows sharing violations (antivirus scan / image teardown)
/// with bounded exponential backoff instead of failing on the first lock.
#[cfg(windows)]
async fn retry_transient_fs<F>(mut op: F) -> std::io::Result<()>
where
    F: FnMut() -> std::io::Result<()>,
{
    let mut attempt: u32 = 0;
    loop {
        match op() {
            Ok(()) => return Ok(()),
            Err(err)
                if is_transient_sharing_violation(&err) && attempt < MAX_TRANSIENT_FS_RETRIES =>
            {
                tokio::time::sleep(transient_fs_retry_delay(attempt)).await;
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

#[cfg(not(windows))]
async fn retry_transient_fs<F>(mut op: F) -> std::io::Result<()>
where
    F: FnMut() -> std::io::Result<()>,
{
    op()
}

pub(crate) async fn rename_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    retry_transient_fs(|| fs::rename(from, to)).await
}

pub(crate) async fn remove_file_with_retry(path: &Path) -> std::io::Result<()> {
    retry_transient_fs(|| fs::remove_file(path)).await
}

/// Atomically installs a staged core binary, backing up any existing file to `.bak`
/// and automatically rolling back from `.bak` if replacement fails.
///
/// On Windows the staged binary was just executed for the `-v` smoke test and the previous core
/// was just terminated, so either file can be briefly held (antivirus real-time scan, image
/// teardown, slow process exit). All renames/unlinks retry transient sharing violations with
/// backoff so those short locks do not fail the update or leave orphaned `.tmp` files behind.
pub async fn commit_staged_core_binary(staged: &StagedSpecificCore) -> Result<bool> {
    let mut had_backup = false;
    if fs::symlink_metadata(&staged.target_path).is_ok() {
        let _ = remove_file_with_retry(&staged.backup_path).await;
        if let Err(err) = rename_with_retry(&staged.target_path, &staged.backup_path).await {
            let _ = remove_file_with_retry(&staged.tmp_path).await;
            return Err(err).with_context(|| {
                format!(
                    "备份旧内核 {} 至 {} 失败",
                    staged.target_path.display(),
                    staged.backup_path.display()
                )
            });
        }
        had_backup = true;
    }

    if let Err(err) = rename_with_retry(&staged.tmp_path, &staged.target_path).await {
        if had_backup {
            // Restore the previous core first so the target path stays missing for as short a
            // window as possible; only then clean up the (possibly still locked) staging file.
            let rollback_err = if fs::symlink_metadata(&staged.backup_path).is_ok() {
                rename_with_retry(&staged.backup_path, &staged.target_path)
                    .await
                    .err()
            } else {
                Some(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "备份文件不存在",
                ))
            };
            let _ = remove_file_with_retry(&staged.tmp_path).await;
            return match rollback_err {
                None => Err(err).with_context(|| {
                    format!(
                        "替换内核文件 {} 失败（已回滚旧版本）",
                        staged.target_path.display()
                    )
                }),
                Some(rb_err) => Err(err).with_context(|| {
                    format!(
                        "替换内核文件 {} 失败且回滚旧版本失败: {rb_err}",
                        staged.target_path.display()
                    )
                }),
            };
        }
        let _ = remove_file_with_retry(&staged.tmp_path).await;
        return Err(err).with_context(|| {
            format!(
                "写入新内核 {} 失败（现有内核未改动）",
                staged.target_path.display()
            )
        });
    }

    Ok(had_backup)
}

/// Rolls back the previous core binary from `.bak` if starting the newly installed core fails.
/// Uses direct atomic `rename` on Unix to avoid leaving a missing-target gap; on Windows the
/// just-terminated new core may still be releasing its image lock, so retries apply.
pub async fn rollback_core_binary_backup(staged: &StagedSpecificCore) -> Result<()> {
    if fs::symlink_metadata(&staged.backup_path).is_err() {
        anyhow::bail!("回滚备份文件不存在: {}", staged.backup_path.display());
    }
    #[cfg(windows)]
    if fs::symlink_metadata(&staged.target_path).is_ok() {
        remove_file_with_retry(&staged.target_path)
            .await
            .with_context(|| {
                format!("移除失败的新内核文件 {} 失败", staged.target_path.display())
            })?;
    }
    rename_with_retry(&staged.backup_path, &staged.target_path)
        .await
        .with_context(|| {
            format!(
                "回滚内核 {} 至 {} 失败",
                staged.backup_path.display(),
                staged.target_path.display()
            )
        })
}

/// Removes the `.bak` file after the newly installed specific core boots cleanly.
pub fn cleanup_core_binary_backup(staged: &StagedSpecificCore) {
    let _ = fs::remove_file(&staged.backup_path);
}

/// Convenience one-shot helper: downloads, extracts, smoke-tests, and commits `mihomo-specific`.
pub async fn install_specific_core(
    tag: &str,
    data_dir: &Path,
    net: &UpdaterNetworkConfig,
) -> Result<StagedSpecificCore> {
    let staged = stage_specific_core(tag, data_dir, net).await?;
    commit_staged_core_binary(&staged).await?;
    cleanup_core_binary_backup(&staged);
    Ok(staged)
}

/// Parses `latest-rust.yml` published by `.github/workflows/release-rust.yml`.
pub fn parse_latest_rust_manifest(raw_yaml: &str) -> Result<LatestRustManifest> {
    let trimmed = raw_yaml.trim();
    if trimmed.is_empty() {
        anyhow::bail!("latest-rust.yml 内容为空");
    }
    let head_lower = trimmed
        .chars()
        .take(128)
        .collect::<String>()
        .to_ascii_lowercase();
    if head_lower.starts_with("<!doctype") || head_lower.starts_with("<html") {
        anyhow::bail!("收到 HTML 页面而非 latest-rust.yml 清单");
    }

    let manifest: LatestRustManifest =
        serde_yaml_ng::from_str(trimmed).context("解析 latest-rust.yml 失败")?;
    FourPartVersion::from_str(&manifest.version)
        .with_context(|| format!("latest-rust.yml 中版本号格式非法: '{}'", manifest.version))?;
    if let Some(tag) = manifest.tag.as_deref() {
        if !tag.is_empty() {
            validate_release_tag(tag)?;
        }
    }
    Ok(manifest)
}

/// Returns `true` when `remote_version` is strictly newer than `current_version` under [`FourPartVersion`].
pub fn is_newer_app_version(current_version: &str, remote_version: &str) -> Result<bool> {
    let current = FourPartVersion::from_str(current_version)
        .with_context(|| format!("解析当前版本号失败: '{current_version}'"))?;
    let remote = FourPartVersion::from_str(remote_version)
        .with_context(|| format!("解析远端版本号失败: '{remote_version}'"))?;
    Ok(remote > current)
}

fn filename_has_token(lower_name: &str, accepted: &[&str]) -> bool {
    lower_name
        .split(['-', '.'])
        .any(|tok| accepted.contains(&tok) || tok.split('_').any(|sub| accepted.contains(&sub)))
}

/// Selects the best matching release artifact from `latest-rust.yml` for `(os, arch, is_portable)`.
pub fn select_platform_asset<'a>(
    files: &'a [ReleaseManifestFile],
    os: &str,
    arch: &str,
    is_portable: bool,
) -> Option<&'a ReleaseManifestFile> {
    let os_lower = os.to_ascii_lowercase();
    let arch_lower = arch.to_ascii_lowercase();

    let arch_tokens: &[&str] = match arch_lower.as_str() {
        "x86_64" | "amd64" | "x64" => &["x64", "amd64", "x86_64"],
        "aarch64" | "arm64" => &["arm64", "aarch64"],
        "x86" | "ia32" | "i686" | "386" => &["ia32", "x86", "386"],
        _ => return None,
    };

    let os_tokens: &[&str] = match os_lower.as_str() {
        "windows" | "win32" => &["windows", "win32"],
        "macos" | "darwin" => &["macos", "darwin"],
        "linux" => &["linux"],
        _ => return None,
    };

    let matching: Vec<&ReleaseManifestFile> = files
        .iter()
        .filter(|f| {
            let lower = f.url.to_ascii_lowercase();
            let base = lower.rsplit('/').next().unwrap_or(lower.as_str());
            filename_has_token(base, os_tokens) && filename_has_token(base, arch_tokens)
        })
        .collect();

    if matching.is_empty() {
        return None;
    }

    let suffixes: &[&str] = match os_lower.as_str() {
        "windows" | "win32" => {
            if is_portable {
                &["-portable.7z", "-portable.zip", ".7z", ".zip"]
            } else {
                &["-setup.exe", ".exe"]
            }
        }
        "macos" | "darwin" => &[".dmg", ".app.tar.gz", ".tar.gz"],
        "linux" => {
            if is_portable {
                &[".appimage", ".tar.gz", ".deb", ".rpm", ".pkg.tar.zst"]
            } else {
                &[".appimage", ".deb", ".tar.gz", ".rpm", ".pkg.tar.zst"]
            }
        }
        _ => return None,
    };

    for suffix in suffixes {
        if let Some(&found) = matching
            .iter()
            .find(|f| f.url.to_ascii_lowercase().ends_with(suffix))
        {
            return Some(found);
        }
    }

    None
}

fn normalize_sha256_hex(raw: &str, label: &str) -> Result<String> {
    let token = raw
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        anyhow::bail!("{label} 不是合法的 64 位 SHA-256 十六进制摘要: '{token}'");
    }
    Ok(token)
}

/// Extracts and validates the 64-char hex digest from a `.sha256` sidecar file.
pub fn parse_sha256_sidecar(raw: &str) -> Result<String> {
    normalize_sha256_hex(raw, "侧车 .sha256 校验文件")
}

/// Computes the lowercase 64-character SHA-256 hex digest of a local file.
pub fn compute_file_sha256_hex(path: &Path) -> Result<String> {
    let mut file =
        File::open(path).with_context(|| format!("打开待校验文件失败: {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .with_context(|| format!("读取待校验文件失败: {}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

/// Strictly enforces triple SHA-256 equality:
/// `computed_hex == manifest_sha256 && computed_hex == sidecar_sha256`.
pub fn verify_triple_sha256(
    computed_hex: &str,
    manifest_sha256: &str,
    sidecar_sha256: &str,
) -> Result<()> {
    let computed = normalize_sha256_hex(computed_hex, "本地计算 SHA-256")?;
    let manifest = normalize_sha256_hex(manifest_sha256, "latest-rust.yml 清单 SHA-256")?;
    let sidecar = normalize_sha256_hex(sidecar_sha256, "远端 .sha256 校验值")?;

    if computed != manifest || computed != sidecar {
        anyhow::bail!(
            "SHA-256 三方校验失败 (computed={computed}, manifest={manifest}, sidecar={sidecar})"
        );
    }
    Ok(())
}

fn sanitize_release_repo(raw: &str) -> &str {
    let trimmed = raw.trim().trim_matches('/');
    let mut parts = trimmed.split('/');
    let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) else {
        return DEFAULT_RELEASE_REPO;
    };
    let valid_part = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s != "."
            && s != ".."
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    };
    if valid_part(owner) && valid_part(repo) {
        trimmed
    } else {
        DEFAULT_RELEASE_REPO
    }
}

/// Strictly validates a GitHub release tag (`1..=64` ASCII `[A-Za-z0-9._-]`, no `".."`,
/// no path/URL delimiters or whitespace).
pub fn validate_release_tag(tag: &str) -> Result<&str> {
    if tag.is_empty()
        || tag.len() > 64
        || tag == "."
        || tag.contains("..")
        || !tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        anyhow::bail!("无效的发布版本标签: '{tag}'");
    }
    Ok(tag)
}

fn validate_asset_filename(asset_url: &str) -> Result<&str> {
    if asset_url.is_empty()
        || asset_url.len() > 255
        || asset_url == "."
        || asset_url == ".."
        || asset_url.contains("://")
        || asset_url.contains("..")
        || asset_url.contains(['/', '\\', '?', '#'])
        || asset_url.chars().any(char::is_whitespace)
        || !asset_url
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        anyhow::bail!("无效的安装包文件名 (必须为纯安全文件名): '{asset_url}'");
    }
    Ok(asset_url)
}

pub fn build_release_page_url(release_repo: &str, release_tag: Option<&str>) -> String {
    let repo = sanitize_release_repo(release_repo);
    match release_tag.and_then(|t| validate_release_tag(t).ok()) {
        Some(tag) => format!("https://github.com/{repo}/releases/tag/{tag}"),
        None => format!("https://github.com/{repo}/releases/latest"),
    }
}

fn build_asset_download_url(repo: &str, tag: &str, asset_url: &str) -> Result<String> {
    let safe_repo = sanitize_release_repo(repo);
    let safe_tag = validate_release_tag(tag)?;
    let safe_filename = validate_asset_filename(asset_url)?;
    Ok(format!(
        "https://github.com/{safe_repo}/releases/download/{safe_tag}/{safe_filename}"
    ))
}

/// Strips the bulky SHA-256 artifact checksum table from GitHub Release markdown so
/// the update dialog shows concise human-readable notes.
pub fn clean_release_notes_for_dialog(raw: &str) -> Option<String> {
    let mut lines = Vec::new();
    let mut prev_blank = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if trimmed.starts_with("### 产物与校验")
            || lower.starts_with("### artifacts")
            || lower.starts_with("### checksums")
        {
            break;
        }
        if trimmed.is_empty() {
            if !lines.is_empty() && !prev_blank {
                lines.push(String::new());
            }
            prev_blank = true;
        } else {
            lines.push(line.trim_end().to_string());
            prev_blank = false;
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    let joined = lines.join("\n").trim().to_string();
    if joined.is_empty() {
        return None;
    }
    const MAX_NOTES_CHARS: usize = 4000;
    if joined.chars().count() > MAX_NOTES_CHARS {
        let mut truncated: String = joined.chars().take(MAX_NOTES_CHARS).collect();
        truncated.push_str("\n...");
        Some(truncated)
    } else {
        Some(joined)
    }
}

async fn fetch_release_notes(
    repo: &str,
    release_tag: &str,
    net: &UpdaterNetworkConfig,
) -> Option<String> {
    let safe_repo = sanitize_release_repo(repo);
    let safe_tag = validate_release_tag(release_tag).ok()?;
    let api_url = format!("https://api.github.com/repos/{safe_repo}/releases/tags/{safe_tag}");
    let raw_json = fetch_text_with_fallback(
        &api_url,
        net,
        false,
        Some("application/vnd.github+json"),
        Duration::from_secs(10),
    )
    .await
    .ok()?;
    let meta: GitHubReleaseMeta = serde_json::from_str(&raw_json).ok()?;
    clean_release_notes_for_dialog(&meta.body)
}

/// Checks `https://github.com/{release_repo}/releases/latest/download/latest-rust.yml`
/// and resolves version comparison, platform asset metadata, and release notes.
pub async fn check_app_update(
    release_repo: &str,
    current_display_version: &str,
    is_portable: bool,
    net: &UpdaterNetworkConfig,
) -> Result<CheckedAppUpdate> {
    let repo = sanitize_release_repo(release_repo).to_string();
    let manifest_url =
        format!("https://github.com/{repo}/releases/latest/download/latest-rust.yml");
    let raw_yaml =
        fetch_text_with_fallback(&manifest_url, net, true, None, Duration::from_secs(20))
            .await
            .context("拉取 latest-rust.yml 更新清单失败")?;

    let manifest = parse_latest_rust_manifest(&raw_yaml)?;
    let is_newer = is_newer_app_version(current_display_version, &manifest.version)?;
    let release_tag = match manifest.tag.as_deref() {
        Some(raw_tag) if !raw_tag.is_empty() => validate_release_tag(raw_tag)?.to_string(),
        _ => {
            let fallback = format!("v{}", manifest.version);
            validate_release_tag(&fallback)?.to_string()
        }
    };
    let release_url = build_release_page_url(&repo, Some(&release_tag));
    let asset = select_platform_asset(
        &manifest.files,
        std::env::consts::OS,
        std::env::consts::ARCH,
        is_portable,
    )
    .cloned();
    let asset_download_url = match asset.as_ref() {
        Some(a) => Some(build_asset_download_url(&repo, &release_tag, &a.url)?),
        None => None,
    };
    let release_notes = if is_newer {
        fetch_release_notes(&repo, &release_tag, net).await
    } else {
        None
    };

    Ok(CheckedAppUpdate {
        release_repo: repo,
        manifest,
        release_tag,
        release_url,
        release_notes,
        is_newer,
        asset,
        asset_download_url,
    })
}

/// Downloads the selected app release asset to `<data_dir>/updates/<asset_name>`, fetches
/// `<asset_url>.sha256`, and enforces strict triple SHA-256 verification. Deletes the file
/// immediately if verification fails.
pub async fn download_and_verify_app_update<FProg, FPhase>(
    checked: &CheckedAppUpdate,
    data_dir: &Path,
    net: &UpdaterNetworkConfig,
    on_progress: FProg,
    on_verifying: FPhase,
) -> Result<PathBuf>
where
    FProg: FnMut(u64, Option<u64>),
    FPhase: FnOnce(),
{
    let asset = checked
        .asset
        .as_ref()
        .context("未在 latest-rust.yml 中找到适配当前平台的安装包")?;
    let _ = checked
        .asset_download_url
        .as_deref()
        .context("缺少安装包下载地址")?;
    let safe_asset_name = validate_asset_filename(&asset.url)?;
    let safe_file_name = dirs::validate_safe_id(safe_asset_name)?.to_string();
    let download_url =
        build_asset_download_url(&checked.release_repo, &checked.release_tag, &safe_file_name)?;

    let updates_dir = data_dir.join("updates");
    fs::create_dir_all(&updates_dir)
        .with_context(|| format!("创建更新缓存目录失败: {}", updates_dir.display()))?;
    let safe_updates_dir = validate_updates_dir_canonical(&updates_dir)?;
    let part_file_name = format!("{safe_file_name}.part");
    let _active_part_guard = ActiveUpdatePartGuard::acquire(&safe_updates_dir, &part_file_name);
    let part_path = safe_updates_dir.join(&part_file_name);
    let final_path = safe_updates_dir.join(&safe_file_name);

    download_file_streaming_with_fallback(&download_url, &part_path, net, on_progress).await?;

    on_verifying();

    let sidecar_url = format!("{download_url}.sha256");
    let sidecar_raw = match fetch_text_with_fallback(
        &sidecar_url,
        net,
        true,
        None,
        Duration::from_secs(20),
    )
    .await
    {
        Ok(text) => text,
        Err(err) => {
            let _ = fs::remove_file(&part_path);
            return Err(err).context("拉取远端 .sha256 校验文件失败");
        }
    };

    let sidecar_sha256 = match parse_sha256_sidecar(&sidecar_raw) {
        Ok(hex) => hex,
        Err(err) => {
            let _ = fs::remove_file(&part_path);
            return Err(err);
        }
    };

    let part_for_hash = part_path.clone();
    let computed_sha256 =
        match tokio::task::spawn_blocking(move || compute_file_sha256_hex(&part_for_hash)).await {
            Ok(Ok(hex)) => hex,
            Ok(Err(err)) => {
                let _ = fs::remove_file(&part_path);
                return Err(err);
            }
            Err(join_err) => {
                let _ = fs::remove_file(&part_path);
                anyhow::bail!("SHA-256 校验线程异常中断: {join_err}");
            }
        };

    if let Err(err) = verify_triple_sha256(&computed_sha256, &asset.sha256, &sidecar_sha256) {
        let _ = fs::remove_file(&part_path);
        let _ = fs::remove_file(&final_path);
        return Err(err);
    }

    let _ = fs::remove_file(&final_path);
    fs::rename(&part_path, &final_path)
        .with_context(|| format!("保存已校验的更新安装包失败: {}", final_path.display()))?;
    drop(_active_part_guard);

    let prune_data_dir = data_dir.to_path_buf();
    let prune_version = checked.manifest.version.clone();
    let prune_keep = safe_file_name.clone();
    match tokio::task::spawn_blocking(move || {
        prune_update_packages_after_download(&prune_data_dir, &prune_version, &prune_keep)
    })
    .await
    {
        Ok(Ok(report)) => {
            if report.removed_files > 0 {
                tracing::info!(
                    removed_files = report.removed_files,
                    freed_bytes = report.freed_bytes,
                    failed_files = report.failed_files,
                    kept = %safe_file_name,
                    "pruned historical update packages after verified download"
                );
            }
            if report.failed_files > 0 {
                tracing::warn!(
                    removed_files = report.removed_files,
                    failed_files = report.failed_files,
                    kept = %safe_file_name,
                    "some historical update packages could not be pruned after download"
                );
            }
        }
        Ok(Err(err)) => {
            tracing::warn!(
                error = %err,
                kept = %safe_file_name,
                "failed to prune historical update packages after download"
            );
        }
        Err(join_err) => {
            tracing::warn!(
                error = %join_err,
                kept = %safe_file_name,
                "post-download update cleanup task interrupted"
            );
        }
    }

    #[cfg(windows)]
    {
        Ok(crate::platform::strip_windows_extended_prefix(&final_path))
    }
    #[cfg(not(windows))]
    {
        Ok(final_path)
    }
}

/// Returns `true` when `path` is a macOS installer package (`.dmg` or `.pkg`) suitable for
/// automatic opening after triple SHA-256 verification completes.
pub fn is_macos_auto_open_installer(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("dmg") || ext.eq_ignore_ascii_case("pkg"))
}

fn is_symlink_or_reparse_point(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        meta.file_type().is_symlink()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

/// Validates that `installer_path` is a non-symlink regular file directly inside `updates_dir`
/// with a safe single-segment filename, returning the validated path (stripped of Windows `\\?\`
/// verbatim prefix so shell launchers like `open::that` accept it).
pub fn validate_verified_update_installer_path(
    updates_dir: &Path,
    installer_path: &Path,
) -> Result<PathBuf> {
    let file_name = installer_path
        .file_name()
        .and_then(|n| n.to_str())
        .context("更新安装包路径缺少合法文件名")?;
    let safe_name = dirs::validate_safe_id(file_name)?;

    let dir_meta = fs::symlink_metadata(updates_dir)
        .with_context(|| format!("读取更新目录状态失败: {}", updates_dir.display()))?;
    if is_symlink_or_reparse_point(&dir_meta) || !dir_meta.file_type().is_dir() {
        anyhow::bail!(
            "拒绝通过非真实更新目录打开安装包: {}",
            updates_dir.display()
        );
    }

    let orig_meta = fs::symlink_metadata(installer_path)
        .with_context(|| format!("更新安装包不存在或无法读取: {}", installer_path.display()))?;
    if is_symlink_or_reparse_point(&orig_meta) || !orig_meta.file_type().is_file() {
        anyhow::bail!(
            "拒绝打开符号链接或非普通文件形式的安装包: {}",
            installer_path.display()
        );
    }

    let canon_dir = fs::canonicalize(updates_dir)
        .with_context(|| format!("规范化更新目录失败: {}", updates_dir.display()))?;
    let expected_path = canon_dir.join(safe_name);
    let file_meta = fs::symlink_metadata(&expected_path)
        .with_context(|| format!("更新安装包不存在或无法读取: {}", expected_path.display()))?;
    if is_symlink_or_reparse_point(&file_meta) || !file_meta.file_type().is_file() {
        anyhow::bail!(
            "拒绝打开符号链接或非普通文件形式的安装包: {}",
            expected_path.display()
        );
    }

    let canon_file = fs::canonicalize(installer_path)
        .with_context(|| format!("规范化更新安装包路径失败: {}", installer_path.display()))?;
    if canon_file != expected_path {
        anyhow::bail!(
            "拒绝打开位于更新目录之外的文件: {}",
            installer_path.display()
        );
    }

    #[cfg(windows)]
    {
        Ok(crate::platform::strip_windows_extended_prefix(
            &expected_path,
        ))
    }
    #[cfg(not(windows))]
    {
        Ok(expected_path)
    }
}

/// Validates that `updates_dir` is a real non-symlink/non-reparse-point directory and returns its
/// canonical path (retaining Windows `\\?\` extended prefix for internal FS operations >260 chars).
fn validate_updates_dir_canonical(updates_dir: &Path) -> Result<PathBuf> {
    let dir_meta = fs::symlink_metadata(updates_dir)
        .with_context(|| format!("读取更新目录状态失败: {}", updates_dir.display()))?;
    if is_symlink_or_reparse_point(&dir_meta) || !dir_meta.file_type().is_dir() {
        anyhow::bail!(
            "拒绝打开符号链接或非真实更新目录: {}",
            updates_dir.display()
        );
    }
    fs::canonicalize(updates_dir)
        .with_context(|| format!("规范化更新目录失败: {}", updates_dir.display()))
}

/// Validates that `updates_dir` is a real non-symlink/non-reparse-point directory and returns a
/// normalized path safe to pass to OS shell openers.
pub fn validate_updates_dir_path(updates_dir: &Path) -> Result<PathBuf> {
    let canon_dir = validate_updates_dir_canonical(updates_dir)?;
    #[cfg(windows)]
    {
        Ok(crate::platform::strip_windows_extended_prefix(&canon_dir))
    }
    #[cfg(not(windows))]
    {
        Ok(canon_dir)
    }
}

const MANAGED_UPDATE_PREFIXES: &[&str] = &["clash-macaron-", "clash-party-rust-"];

// Ordered longest-first so compound archive suffixes match before shorter ones.
const MANAGED_UPDATE_PACKAGE_SUFFIXES: &[&str] = &[
    ".pkg.tar.zst",
    ".app.tar.gz",
    ".tar.gz",
    ".appimage",
    ".exe",
    ".7z",
    ".zip",
    ".dmg",
    ".pkg",
    ".deb",
    ".rpm",
];

// Bounded retry backoff (~9.5s total) for transient Windows file locks when a just-finished
// NSIS setup `.exe` is still releasing its image handle right after launching the updated app.
const UPDATE_CLEANUP_RETRY_DELAYS: &[Duration] = &[
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(2),
    Duration::from_secs(2),
    Duration::from_secs(2),
];

/// Tracks in-flight `.part` files currently written by `download_and_verify_app_update`, keyed by
/// `(canonical_updates_dir, file_name)`. Cleanup holds this mutex across the active-check and
/// `fs::remove_file` for `.part` targets so concurrent cleanup and downloads are strictly
/// linearizable on Windows, macOS (case-insensitive APFS/HFS+), and Linux.
static ACTIVE_UPDATE_PART_FILES: OnceLock<Mutex<HashMap<(String, String), usize>>> =
    OnceLock::new();

fn active_update_part_key(canonical_updates_dir: &Path, file_name: &str) -> (String, String) {
    let dir_str = canonical_updates_dir.to_string_lossy();
    #[cfg(any(windows, target_os = "macos"))]
    {
        (dir_str.to_ascii_lowercase(), file_name.to_ascii_lowercase())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        (dir_str.into_owned(), file_name.to_string())
    }
}

struct ActiveUpdatePartGuard {
    key: (String, String),
}

impl ActiveUpdatePartGuard {
    fn acquire(canonical_updates_dir: &Path, file_name: &str) -> Self {
        let key = active_update_part_key(canonical_updates_dir, file_name);
        let map = ACTIVE_UPDATE_PART_FILES.get_or_init(|| Mutex::new(HashMap::new()));
        *map.lock().entry(key.clone()).or_insert(0) += 1;
        Self { key }
    }
}

impl Drop for ActiveUpdatePartGuard {
    fn drop(&mut self) {
        if let Some(map) = ACTIVE_UPDATE_PART_FILES.get() {
            let mut guard = map.lock();
            if let Some(count) = guard.get_mut(&self.key) {
                if *count <= 1 {
                    guard.remove(&self.key);
                } else {
                    *count -= 1;
                }
            }
        }
    }
}

enum PartAwareRemoveResult {
    Removed,
    Skipped,
    Error(std::io::Error),
}

/// Removes `path`, holding `ACTIVE_UPDATE_PART_FILES` across the active-download check and
/// `fs::remove_file` whenever `is_part` is true so an in-flight download can never be unlinked
/// between check and removal.
fn remove_update_file_respecting_active_parts(
    canonical_updates_dir: &Path,
    file_name: &str,
    path: &Path,
    is_part: bool,
) -> PartAwareRemoveResult {
    let do_remove = || match fs::remove_file(path) {
        Ok(()) => PartAwareRemoveResult::Removed,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => PartAwareRemoveResult::Skipped,
        Err(err) => PartAwareRemoveResult::Error(err),
    };

    if is_part {
        let map = ACTIVE_UPDATE_PART_FILES.get_or_init(|| Mutex::new(HashMap::new()));
        let key = active_update_part_key(canonical_updates_dir, file_name);
        let guard = map.lock();
        if guard.contains_key(&key) {
            return PartAwareRemoveResult::Skipped;
        }
        do_remove()
    } else {
        do_remove()
    }
}

/// Summary returned by historical update package cleanup operations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateCleanupReport {
    pub removed_files: usize,
    pub freed_bytes: u64,
    pub failed_files: usize,
}

#[derive(Debug, Default)]
struct CleanupPassOutcome {
    report: UpdateCleanupReport,
    hard_failed_files: usize,
    retryable_files: Vec<String>,
}

#[derive(Debug, Default)]
struct RetryRemoveStep {
    removed_files: usize,
    freed_bytes: u64,
    hard_failed_files: usize,
    still_retryable: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ManagedUpdateFileKind {
    StagingPart,
    VersionedPackage(FourPartVersion),
}

fn is_transient_update_cleanup_error(err: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        is_transient_sharing_violation(err)
    }
    #[cfg(not(windows))]
    {
        let _ = err;
        false
    }
}

fn should_keep_update_file(file_name: &str, keep_file_names: &[&str]) -> bool {
    #[cfg(any(windows, target_os = "macos"))]
    {
        keep_file_names
            .iter()
            .any(|keep| file_name.eq_ignore_ascii_case(keep))
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        keep_file_names.iter().any(|keep| file_name == *keep)
    }
}

fn parse_cutoff_version(raw: &str) -> Option<FourPartVersion> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed.strip_prefix(['v', 'V']).unwrap_or(trimmed);
    FourPartVersion::from_str(normalized).ok()
}

fn parse_managed_update_version(lower_stem: &str) -> Option<FourPartVersion> {
    let mut parsed: Option<FourPartVersion> = None;
    for seg in lower_stem.split('-') {
        let candidate = seg.strip_prefix('v').unwrap_or(seg);
        if candidate.is_empty()
            || !candidate.as_bytes()[0].is_ascii_digit()
            || candidate.chars().any(char::is_whitespace)
        {
            continue;
        }
        if let Ok(ver) = FourPartVersion::from_str(candidate) {
            if parsed.is_some() {
                return None;
            }
            parsed = Some(ver);
        }
    }
    parsed
}

fn classify_managed_update_file(file_name: &str) -> Option<ManagedUpdateFileKind> {
    let lower = file_name.to_ascii_lowercase();
    let after_prefix = MANAGED_UPDATE_PREFIXES
        .iter()
        .find_map(|prefix| lower.strip_prefix(prefix))?;
    if after_prefix.is_empty() {
        return None;
    }

    if let Some(part_stem) = after_prefix.strip_suffix(".part") {
        return if part_stem.is_empty() {
            None
        } else {
            Some(ManagedUpdateFileKind::StagingPart)
        };
    }

    let without_sidecar = after_prefix.strip_suffix(".sha256").unwrap_or(after_prefix);
    let package_stem = MANAGED_UPDATE_PACKAGE_SUFFIXES
        .iter()
        .find_map(|suffix| without_sidecar.strip_suffix(suffix))?;
    if package_stem.is_empty() {
        return None;
    }

    parse_managed_update_version(package_stem).map(ManagedUpdateFileKind::VersionedPackage)
}

fn cleanup_historical_update_packages_inner(
    data_dir: &Path,
    current_app_version: Option<&str>,
    keep_file_names: &[&str],
) -> Result<CleanupPassOutcome> {
    let updates_dir = data_dir.join("updates");
    match fs::symlink_metadata(&updates_dir) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CleanupPassOutcome::default());
        }
        Err(err) => {
            return Err(err)
                .with_context(|| format!("读取更新目录状态失败: {}", updates_dir.display()));
        }
    }

    let safe_updates_dir = validate_updates_dir_canonical(&updates_dir)?;
    let cutoff_version = current_app_version.and_then(parse_cutoff_version);

    let mut outcome = CleanupPassOutcome::default();
    let entries = fs::read_dir(&safe_updates_dir)
        .with_context(|| format!("读取更新目录列表失败: {}", safe_updates_dir.display()))?;

    for entry_res in entries {
        let entry = match entry_res {
            Ok(e) => e,
            Err(err) => {
                tracing::warn!(
                    dir = %safe_updates_dir.display(),
                    error = %err,
                    "failed to read directory entry while cleaning historical update packages"
                );
                continue;
            }
        };
        let entry_name = entry.file_name();
        let Some(file_name) = entry_name.to_str() else {
            continue;
        };
        if should_keep_update_file(file_name, keep_file_names) {
            continue;
        }
        let is_part = match classify_managed_update_file(file_name) {
            Some(ManagedUpdateFileKind::StagingPart) => true,
            Some(ManagedUpdateFileKind::VersionedPackage(pkg_ver)) => {
                if !cutoff_version
                    .as_ref()
                    .is_some_and(|cutoff| pkg_ver <= *cutoff)
                {
                    continue;
                }
                false
            }
            None => continue,
        };

        let path = safe_updates_dir.join(&entry_name);
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) if is_transient_update_cleanup_error(&err) => {
                outcome.retryable_files.push(file_name.to_string());
                continue;
            }
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "failed to inspect historical update package"
                );
                outcome.hard_failed_files += 1;
                continue;
            }
        };

        if is_symlink_or_reparse_point(&meta) || !meta.file_type().is_file() {
            continue;
        }

        let file_len = meta.len();
        match remove_update_file_respecting_active_parts(
            &safe_updates_dir,
            file_name,
            &path,
            is_part,
        ) {
            PartAwareRemoveResult::Removed => {
                outcome.report.removed_files += 1;
                outcome.report.freed_bytes = outcome.report.freed_bytes.saturating_add(file_len);
            }
            PartAwareRemoveResult::Skipped => {}
            PartAwareRemoveResult::Error(err) if is_transient_update_cleanup_error(&err) => {
                outcome.retryable_files.push(file_name.to_string());
            }
            PartAwareRemoveResult::Error(err) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "failed to remove historical update package"
                );
                outcome.hard_failed_files += 1;
            }
        }
    }

    outcome.report.failed_files = outcome.hard_failed_files + outcome.retryable_files.len();
    Ok(outcome)
}

fn retry_remove_update_files(
    updates_dir: &Path,
    target_names: Vec<String>,
) -> Result<RetryRemoveStep> {
    match fs::symlink_metadata(updates_dir) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RetryRemoveStep::default());
        }
        Err(err) => {
            return Err(err)
                .with_context(|| format!("读取更新目录状态失败: {}", updates_dir.display()));
        }
    }

    let safe_updates_dir = validate_updates_dir_canonical(updates_dir)?;
    let mut step = RetryRemoveStep::default();

    for file_name in target_names {
        let Ok(safe_name) = dirs::validate_safe_id(&file_name) else {
            continue;
        };
        let is_part = matches!(
            classify_managed_update_file(safe_name),
            Some(ManagedUpdateFileKind::StagingPart)
        );
        let path = safe_updates_dir.join(safe_name);
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) if is_transient_update_cleanup_error(&err) => {
                step.still_retryable.push(file_name);
                continue;
            }
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "failed to inspect historical update package during cleanup retry"
                );
                step.hard_failed_files += 1;
                continue;
            }
        };

        if is_symlink_or_reparse_point(&meta) || !meta.file_type().is_file() {
            continue;
        }

        let file_len = meta.len();
        match remove_update_file_respecting_active_parts(
            &safe_updates_dir,
            safe_name,
            &path,
            is_part,
        ) {
            PartAwareRemoveResult::Removed => {
                step.removed_files += 1;
                step.freed_bytes = step.freed_bytes.saturating_add(file_len);
            }
            PartAwareRemoveResult::Skipped => {}
            PartAwareRemoveResult::Error(err) if is_transient_update_cleanup_error(&err) => {
                step.still_retryable.push(file_name);
            }
            PartAwareRemoveResult::Error(err) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "failed to remove historical update package during cleanup retry"
                );
                step.hard_failed_files += 1;
            }
        }
    }

    Ok(step)
}

/// Removes historical Clash Macaron / legacy Clash Party Rust update packages and leftover
/// managed `.part` files directly inside `<data_dir>/updates/`.
///
/// Strictly validates `<data_dir>/updates/` (refusing symlinks, Windows reparse points, and
/// non-directories), never recurses into subdirectories, preserves files listed in
/// `keep_file_names`, preserves packages newer than `current_app_version`, and never touches
/// unrelated user files or managed files whose version cannot be parsed.
pub fn cleanup_historical_update_packages(
    data_dir: &Path,
    current_app_version: Option<&str>,
    keep_file_names: &[&str],
) -> Result<UpdateCleanupReport> {
    cleanup_historical_update_packages_inner(data_dir, current_app_version, keep_file_names)
        .map(|outcome| outcome.report)
}

fn prune_update_packages_after_download(
    data_dir: &Path,
    downloaded_version: &str,
    kept_file_name: &str,
) -> Result<UpdateCleanupReport> {
    let fallback_version = match classify_managed_update_file(kept_file_name) {
        Some(ManagedUpdateFileKind::VersionedPackage(ver)) => Some(ver.to_string()),
        _ => None,
    };
    let effective_version = if parse_cutoff_version(downloaded_version).is_some() {
        Some(downloaded_version)
    } else {
        fallback_version.as_deref()
    };
    cleanup_historical_update_packages(data_dir, effective_version, &[kept_file_name])
}

async fn cleanup_historical_update_packages_with_retry_delays(
    data_dir: &Path,
    current_app_version: Option<&str>,
    retry_delays: &[Duration],
) -> UpdateCleanupReport {
    let initial_data_dir = data_dir.to_path_buf();
    let initial_version = current_app_version.map(str::to_string);
    let outcome = match tokio::task::spawn_blocking(move || {
        cleanup_historical_update_packages_inner(&initial_data_dir, initial_version.as_deref(), &[])
    })
    .await
    {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(err)) => {
            tracing::warn!(
                error = %err,
                data_dir = %data_dir.display(),
                "skipped historical update package cleanup"
            );
            return UpdateCleanupReport::default();
        }
        Err(join_err) => {
            tracing::warn!(
                error = %join_err,
                "historical update package cleanup task interrupted"
            );
            return UpdateCleanupReport::default();
        }
    };

    let mut removed_files = outcome.report.removed_files;
    let mut freed_bytes = outcome.report.freed_bytes;
    let mut hard_failed_files = outcome.hard_failed_files;
    let mut pending = outcome.retryable_files;

    if !pending.is_empty() {
        let updates_dir = data_dir.join("updates");
        for delay in retry_delays {
            if pending.is_empty() {
                break;
            }
            tokio::time::sleep(*delay).await;
            let retry_updates_dir = updates_dir.clone();
            let retry_targets = std::mem::take(&mut pending);
            let target_count = retry_targets.len();
            match tokio::task::spawn_blocking(move || {
                retry_remove_update_files(&retry_updates_dir, retry_targets)
            })
            .await
            {
                Ok(Ok(step)) => {
                    removed_files += step.removed_files;
                    freed_bytes = freed_bytes.saturating_add(step.freed_bytes);
                    hard_failed_files += step.hard_failed_files;
                    pending = step.still_retryable;
                }
                Ok(Err(err)) => {
                    tracing::warn!(
                        error = %err,
                        "aborted historical update package cleanup retry"
                    );
                    hard_failed_files += target_count;
                    break;
                }
                Err(join_err) => {
                    tracing::warn!(
                        error = %join_err,
                        "historical update package cleanup retry task interrupted"
                    );
                    hard_failed_files += target_count;
                    break;
                }
            }
        }
    }

    let report = UpdateCleanupReport {
        removed_files,
        freed_bytes,
        failed_files: hard_failed_files + pending.len(),
    };
    if report.removed_files > 0 {
        tracing::info!(
            removed_files = report.removed_files,
            freed_bytes = report.freed_bytes,
            failed_files = report.failed_files,
            "cleaned up historical update packages"
        );
    }
    if report.failed_files > 0 {
        tracing::warn!(
            removed_files = report.removed_files,
            failed_files = report.failed_files,
            remaining_locked = pending.len(),
            remaining_files = ?pending,
            "some historical update packages could not be removed"
        );
    }
    report
}

/// Async startup wrapper for [`cleanup_historical_update_packages`] that retries transient Windows
/// sharing/access errors (e.g. an NSIS installer `.exe` still shutting down right after launch)
/// with bounded backoff (~9.5s total) before logging and giving up gracefully.
pub async fn cleanup_historical_update_packages_with_retry(
    data_dir: &Path,
    current_app_version: Option<&str>,
) -> UpdateCleanupReport {
    cleanup_historical_update_packages_with_retry_delays(
        data_dir,
        current_app_version,
        UPDATE_CLEANUP_RETRY_DELAYS,
    )
    .await
}

/// Opens a triple-SHA256-verified macOS update installer (`.dmg`/`.pkg`) via `/usr/bin/open --`
/// asynchronously with `kill_on_drop(true)` so timeout or app shutdown cancels cleanly without
/// leaking blocking threads or orphaned subprocesses.
#[cfg(target_os = "macos")]
pub async fn open_verified_macos_installer_async(
    updates_dir: &Path,
    installer_path: &Path,
) -> Result<()> {
    let safe_path = validate_verified_update_installer_path(updates_dir, installer_path)?;
    let output = tokio::process::Command::new("/usr/bin/open")
        .arg("--")
        .arg(&safe_path)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .output()
        .await
        .with_context(|| {
            format!(
                "调用 macOS open 打开更新安装包失败: {}",
                safe_path.display()
            )
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            format!("exit status {}", output.status)
        } else {
            stderr
        };
        anyhow::bail!(
            "打开 macOS 更新安装包失败 ({}): {detail}",
            safe_path.display()
        );
    }
    Ok(())
}

/// Launches the Windows NSIS installer elevated via UAC (`ShellExecuteW` `"runas"`)
/// with silent auto-relaunch flags (`/S --updated --force-run`).
#[cfg(windows)]
pub fn launch_windows_nsis_installer(installer_path: &Path) -> Result<()> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let to_wide = |s: &OsStr| -> Vec<u16> { s.encode_wide().chain(std::iter::once(0)).collect() };

    let verb_w = to_wide(OsStr::new("runas"));
    let file_w = to_wide(installer_path.as_os_str());
    let params_w = to_wide(OsStr::new("/S --updated --force-run"));

    // SAFETY: All wide string buffers are null-terminated and remain valid across the synchronous `ShellExecuteW` call.
    let hinst = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb_w.as_ptr(),
            file_w.as_ptr(),
            params_w.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };

    let code = hinst as isize;
    if code <= 32 {
        anyhow::bail!(
            "启动 Windows 静默更新安装程序失败或已被用户取消授权 (ShellExecuteW code={code}): {}",
            installer_path.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static UPDATER_TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn make_temp_dir(label: &str) -> PathBuf {
        let seq = UPDATER_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!(
            "cp_updater_test_{label}_{}_{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    const SAMPLE_MANIFEST_YAML: &str = r#"
version: 2.0.5.4
upstreamBase: 2.0.5
cargoVersion: 2.0.5+4
tag: v2.0.5.4
releaseDate: "2026-12-17T08:00:00.000Z"
files:
  - url: clash-macaron-windows-2.0.5.4-x64-setup.exe
    sha256: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
    size: 12000000
  - url: clash-macaron-windows-2.0.5.4-x64-portable.7z
    sha256: bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb
    size: 10000000
  - url: clash-macaron-windows-2.0.5.4-arm64-setup.exe
    sha256: cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc
    size: 11800000
  - url: clash-macaron-windows-2.0.5.4-arm64-portable.zip
    sha256: dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd
    size: 10500000
  - url: clash-macaron-macos-2.0.5.4-arm64.dmg
    sha256: eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee
    size: 14000000
  - url: clash-macaron-macos-2.0.5.4-x64.dmg
    sha256: ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff
    size: 14200000
  - url: clash-macaron-linux-2.0.5.4-amd64.deb
    sha256: 1111111111111111111111111111111111111111111111111111111111111111
    size: 11000000
  - url: clash-macaron-linux-2.0.5.4-x86_64.rpm
    sha256: 2222222222222222222222222222222222222222222222222222222222222222
    size: 11200000
  - url: clash-macaron-linux-2.0.5.4-arm64.AppImage
    sha256: 3333333333333333333333333333333333333333333333333333333333333333
    size: 11500000
  - url: clash-macaron-linux-2.0.5.4-arm64.deb
    sha256: 4444444444444444444444444444444444444444444444444444444444444444
    size: 10900000
"#;

    #[test]
    fn parse_latest_rust_manifest_and_compare_four_part_versions() {
        let manifest = parse_latest_rust_manifest(SAMPLE_MANIFEST_YAML).unwrap();
        assert_eq!(manifest.version, "2.0.5.4");
        assert_eq!(manifest.upstream_base.as_deref(), Some("2.0.5"));
        assert_eq!(manifest.cargo_version.as_deref(), Some("2.0.5+4"));
        assert_eq!(manifest.tag.as_deref(), Some("v2.0.5.4"));
        assert_eq!(
            manifest.release_date.as_deref(),
            Some("2026-12-17T08:00:00.000Z")
        );
        assert_eq!(manifest.files.len(), 10);

        assert!(is_newer_app_version("2.0.5.3", &manifest.version).unwrap());
        assert!(!is_newer_app_version("2.0.5.4", &manifest.version).unwrap());
        assert!(!is_newer_app_version("2.0.5.5", &manifest.version).unwrap());
        assert!(is_newer_app_version("2.0.5.4", "2.0.6.1").unwrap());
        assert!(parse_latest_rust_manifest("<html>404</html>").is_err());
    }

    #[test]
    fn select_platform_asset_matches_windows_macos_linux_and_install_modes() {
        let manifest = parse_latest_rust_manifest(SAMPLE_MANIFEST_YAML).unwrap();

        assert_eq!(
            select_platform_asset(&manifest.files, "windows", "x86_64", false)
                .map(|f| f.url.as_str()),
            Some("clash-macaron-windows-2.0.5.4-x64-setup.exe")
        );
        assert_eq!(
            select_platform_asset(&manifest.files, "windows", "x86_64", true)
                .map(|f| f.url.as_str()),
            Some("clash-macaron-windows-2.0.5.4-x64-portable.7z")
        );
        assert_eq!(
            select_platform_asset(&manifest.files, "windows", "aarch64", true)
                .map(|f| f.url.as_str()),
            Some("clash-macaron-windows-2.0.5.4-arm64-portable.zip")
        );
        assert_eq!(
            select_platform_asset(&manifest.files, "macos", "aarch64", false)
                .map(|f| f.url.as_str()),
            Some("clash-macaron-macos-2.0.5.4-arm64.dmg")
        );
        assert_eq!(
            select_platform_asset(&manifest.files, "macos", "x86_64", false)
                .map(|f| f.url.as_str()),
            Some("clash-macaron-macos-2.0.5.4-x64.dmg")
        );
        assert_eq!(
            select_platform_asset(&manifest.files, "linux", "x86_64", false)
                .map(|f| f.url.as_str()),
            Some("clash-macaron-linux-2.0.5.4-amd64.deb")
        );
        assert_eq!(
            select_platform_asset(&manifest.files, "linux", "aarch64", false)
                .map(|f| f.url.as_str()),
            Some("clash-macaron-linux-2.0.5.4-arm64.AppImage")
        );

        // Backward compatibility: legacy `clash-party-rust-*` artifact prefixes still match cleanly
        let legacy_files = vec![
            ReleaseManifestFile {
                url: "clash-party-rust-windows-2.0.5.5-x64-setup.exe".to_string(),
                sha256: "a".repeat(64),
                size: 12_000_000,
            },
            ReleaseManifestFile {
                url: "clash-party-rust-macos-2.0.5.5-arm64.dmg".to_string(),
                sha256: "b".repeat(64),
                size: 14_000_000,
            },
        ];
        assert_eq!(
            select_platform_asset(&legacy_files, "windows", "x86_64", false)
                .map(|f| f.url.as_str()),
            Some("clash-party-rust-windows-2.0.5.5-x64-setup.exe")
        );
        assert_eq!(
            select_platform_asset(&legacy_files, "macos", "aarch64", false).map(|f| f.url.as_str()),
            Some("clash-party-rust-macos-2.0.5.5-arm64.dmg")
        );
    }

    #[test]
    fn triple_sha256_verification_accepts_match_and_rejects_tampered_manifest_or_sidecar() {
        let dir = make_temp_dir("sha256");
        let payload_path = dir.join("installer.bin");
        fs::write(&payload_path, b"clash-macaron-verified-payload").unwrap();

        let computed = compute_file_sha256_hex(&payload_path).unwrap();
        assert_eq!(computed.len(), 64);

        // Matching sidecar with sha256sum filename suffix + uppercase manifest digest
        let parsed_sidecar =
            parse_sha256_sidecar(&format!("{computed}  clash-macaron-setup.exe\n")).unwrap();
        assert!(verify_triple_sha256(&computed, &computed.to_uppercase(), &parsed_sidecar).is_ok());

        // Tampered manifest SHA-256 must fail
        let bad_hex = "0".repeat(64);
        assert!(verify_triple_sha256(&computed, &bad_hex, &parsed_sidecar).is_err());

        // Tampered sidecar SHA-256 must fail
        assert!(verify_triple_sha256(&computed, &computed, &bad_hex).is_err());

        // Malformed digest must fail
        assert!(verify_triple_sha256(&computed, "not-hex", &parsed_sidecar).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn github_url_candidates_prioritize_custom_proxy_then_builtin_mirrors() {
        let raw = "https://github.com/nix18/clash-macaron/releases/latest/download/latest-rust.yml";
        let with_custom = build_github_url_candidates(raw, "https://mirror.example.org");
        assert_eq!(
            with_custom,
            vec![
                format!("https://mirror.example.org/{raw}"),
                raw.to_string(),
                format!("https://gh-proxy.org/{raw}"),
                format!("https://ghfast.top/{raw}"),
            ]
        );

        let default_list = build_github_url_candidates(raw, "");
        assert_eq!(
            default_list,
            vec![
                raw.to_string(),
                format!("https://gh-proxy.org/{raw}"),
                format!("https://ghfast.top/{raw}"),
            ]
        );
    }

    #[tokio::test]
    async fn mihomo_asset_name_and_staged_core_backup_rollback() {
        assert_eq!(
            mihomo_release_asset_name("v1.19.5", "windows", "x86_64").unwrap(),
            "mihomo-windows-amd64-compatible-v1.19.5.zip"
        );
        assert_eq!(
            mihomo_release_asset_name("v1.19.5", "macos", "aarch64").unwrap(),
            "mihomo-darwin-arm64-v1.19.5.gz"
        );
        assert_eq!(
            mihomo_release_asset_name("v1.19.5", "linux", "x86_64").unwrap(),
            "mihomo-linux-amd64-compatible-v1.19.5.gz"
        );
        assert!(mihomo_release_asset_name("../bad", "linux", "x86_64").is_err());

        let dir = make_temp_dir("core_rollback");
        let target = dir.join("mihomo-specific");
        let tmp = dir.join("mihomo-specific.tmp");
        let bak = dir.join("mihomo-specific.bak");
        fs::write(&target, b"old-working-core").unwrap();

        // Missing tmp causes rename failure -> must restore old binary from .bak
        let broken_stage = StagedSpecificCore {
            tag: "v1.19.5".to_string(),
            tmp_path: tmp.clone(),
            target_path: target.clone(),
            backup_path: bak.clone(),
            smoke_version: "Mihomo v1.19.5".to_string(),
        };
        let err = commit_staged_core_binary(&broken_stage).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("已回滚旧版本"),
            "with a backup the error must report the rollback: {err:#}"
        );
        assert_eq!(fs::read(&target).unwrap(), b"old-working-core");
        assert!(!bak.exists());

        // Valid tmp replaces target cleanly and allows rollback if boot fails
        fs::write(&tmp, b"new-specific-core").unwrap();
        assert!(commit_staged_core_binary(&broken_stage).await.unwrap());
        assert_eq!(fs::read(&target).unwrap(), b"new-specific-core");
        assert_eq!(fs::read(&bak).unwrap(), b"old-working-core");

        rollback_core_binary_backup(&broken_stage).await.unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"old-working-core");

        // Fresh install (no existing target) failing must NOT claim a rollback happened
        fs::remove_file(&target).unwrap();
        let fresh_err = commit_staged_core_binary(&broken_stage).await.unwrap_err();
        let fresh_msg = format!("{fresh_err:#}");
        assert!(
            fresh_msg.contains("现有内核未改动") && !fresh_msg.contains("已回滚旧版本"),
            "fresh-install failure must not claim a rollback: {fresh_msg}"
        );
        assert!(!target.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn transient_sharing_violation_codes_and_backoff_are_bounded() {
        assert!(is_transient_sharing_violation_code(5));
        assert!(is_transient_sharing_violation_code(32));
        assert!(is_transient_sharing_violation_code(33));
        assert!(!is_transient_sharing_violation_code(2));
        assert!(!is_transient_sharing_violation_code(3));
        assert!(!is_transient_sharing_violation_code(123));

        assert_eq!(transient_fs_retry_delay(0), Duration::from_millis(25));
        assert_eq!(transient_fs_retry_delay(1), Duration::from_millis(50));
        assert_eq!(transient_fs_retry_delay(2), Duration::from_millis(100));
        assert_eq!(transient_fs_retry_delay(3), Duration::from_millis(200));
        assert_eq!(transient_fs_retry_delay(4), Duration::from_millis(400));
        assert_eq!(transient_fs_retry_delay(5), Duration::from_millis(500));
        assert_eq!(transient_fs_retry_delay(64), Duration::from_millis(500));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn retry_transient_fs_retries_sharing_violations_only() {
        let mut transient_attempts = 0u32;
        retry_transient_fs(|| {
            transient_attempts += 1;
            if transient_attempts < 3 {
                Err(std::io::Error::from_raw_os_error(32))
            } else {
                Ok(())
            }
        })
        .await
        .unwrap();
        assert_eq!(transient_attempts, 3);

        let mut hard_attempts = 0u32;
        let err = retry_transient_fs(|| {
            hard_attempts += 1;
            Err(std::io::Error::from_raw_os_error(2))
        })
        .await
        .unwrap_err();
        assert_eq!(hard_attempts, 1);
        assert_eq!(err.raw_os_error(), Some(2));
    }

    #[test]
    fn extract_core_archive_handles_zip_and_gz_payloads() {
        let dir = make_temp_dir("extract_archives");

        // 1. Pure-Rust `.zip` extraction picks `mihomo*.exe` over README
        let mut zip_buf = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(Cursor::new(&mut zip_buf));
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            writer.start_file("README.txt", opts).unwrap();
            writer.write_all(b"readme").unwrap();
            writer
                .start_file("mihomo-windows-amd64-compatible.exe", opts)
                .unwrap();
            writer.write_all(b"MZ-fake-mihomo-binary").unwrap();
            writer.finish().unwrap();
        }
        let zip_out = dir.join("extracted-zip.exe");
        extract_core_archive_to_file(&zip_buf, true, &zip_out).unwrap();
        assert_eq!(fs::read(&zip_out).unwrap(), b"MZ-fake-mihomo-binary");

        // 2. Pure-Rust `.gz` extraction
        let mut gz_encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz_encoder.write_all(b"ELF-fake-mihomo-binary").unwrap();
        let gz_buf = gz_encoder.finish().unwrap();
        let gz_out = dir.join("extracted-gz");
        extract_core_archive_to_file(&gz_buf, false, &gz_out).unwrap();
        assert_eq!(fs::read(&gz_out).unwrap(), b"ELF-fake-mihomo-binary");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_malicious_asset_urls_invalid_tags_and_repos() {
        // Malicious `asset.url` values MUST be rejected (no plaintext HTTP, arbitrary hosts, traversal, query/fragment, or spaces)
        for bad_asset in [
            "http://evil.com/x.exe",
            "https://evil.com/x.exe",
            "../x.exe",
            "foo?a=1",
            "foo#frag",
            "sub/x.exe",
            "sub\\x.exe",
            "x y.exe",
            ".",
            "..",
            "",
        ] {
            assert!(
                build_asset_download_url("nix18/clash-macaron", "v2.0.5.4", bad_asset).is_err(),
                "expected malicious asset.url '{bad_asset}' to be rejected"
            );
        }

        // Valid bare artifact filename always resolves strictly under `https://github.com/{safe_repo}/releases/download/{safe_tag}/{safe_filename}`
        assert_eq!(
            build_asset_download_url(
                "nix18/clash-macaron",
                "v2.0.5.4",
                "clash-macaron-windows-2.0.5.4-x64-setup.exe"
            )
            .unwrap(),
            "https://github.com/nix18/clash-macaron/releases/download/v2.0.5.4/clash-macaron-windows-2.0.5.4-x64-setup.exe"
        );

        // Invalid `manifest.tag` values MUST be rejected
        for bad_tag in [
            "../v2",
            "v2#frag",
            "v2?a=1",
            "v2/sub",
            "v2\\sub",
            "v2 bad",
            ".",
            "..",
            "",
            &"v".repeat(65),
        ] {
            assert!(
                validate_release_tag(bad_tag).is_err(),
                "expected invalid tag '{bad_tag}' to be rejected"
            );
            assert!(
                build_asset_download_url("nix18/clash-macaron", bad_tag, "setup.exe").is_err(),
                "expected build_asset_download_url to reject invalid tag '{bad_tag}'"
            );
            assert_eq!(
                build_release_page_url("nix18/clash-macaron", Some(bad_tag)),
                "https://github.com/nix18/clash-macaron/releases/latest",
                "build_release_page_url must fall back to /releases/latest on invalid tag '{bad_tag}'"
            );
        }

        let yaml_traversal_tag = "version: 2.0.5.4\ntag: ../v2\nfiles: []\n";
        assert!(parse_latest_rust_manifest(yaml_traversal_tag).is_err());
        let yaml_frag_tag = "version: 2.0.5.4\ntag: \"v2#frag\"\nfiles: []\n";
        assert!(parse_latest_rust_manifest(yaml_frag_tag).is_err());

        // Invalid `release_repo` values fall back strictly to `DEFAULT_RELEASE_REPO`
        for bad_repo in [
            "",
            "just-owner",
            "a/b/c",
            "https://evil.com/a/b",
            "../evil",
            "owner/..",
            "owner/.",
            "owner/repo?x=1",
            "owner/repo#frag",
            "owner/re po",
        ] {
            assert_eq!(
                sanitize_release_repo(bad_repo),
                DEFAULT_RELEASE_REPO,
                "expected invalid release_repo '{bad_repo}' to fall back to default"
            );
        }
        assert_eq!(
            sanitize_release_repo("org-1/clash_party.rs"),
            "org-1/clash_party.rs"
        );
    }

    #[test]
    fn extract_core_archive_rejects_zip_traversal_entries_and_cleans_up() {
        let dir = make_temp_dir("zip_traversal");

        let mut bad_zip = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(Cursor::new(&mut bad_zip));
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            writer.start_file("../../evil.exe", opts).unwrap();
            writer.write_all(b"evil-payload").unwrap();
            writer.finish().unwrap();
        }
        let out_path = dir.join("mihomo-specific.tmp.exe");
        assert!(extract_core_archive_to_file(&bad_zip, true, &out_path).is_err());
        assert!(
            !out_path.exists(),
            "failed extraction must close handle and remove temporary file on Windows"
        );

        // Even when paired with a benign entry, a zip containing `../../evil.exe` must be rejected
        let mut mixed_zip = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(Cursor::new(&mut mixed_zip));
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            writer.start_file("../../evil.exe", opts).unwrap();
            writer.write_all(b"evil-payload").unwrap();
            writer.start_file("mihomo-windows-amd64.exe", opts).unwrap();
            writer.write_all(b"benign-payload").unwrap();
            writer.finish().unwrap();
        }
        assert!(extract_core_archive_to_file(&mixed_zip, true, &out_path).is_err());
        assert!(!out_path.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn triple_sha256_rejects_mismatched_computed_bytes_when_manifest_equals_sidecar() {
        let dir = make_temp_dir("sha256_computed_mismatch");
        let payload_path = dir.join("installer.exe");
        fs::write(&payload_path, b"original-legit-installer-bytes").unwrap();
        let expected_digest = compute_file_sha256_hex(&payload_path).unwrap();

        // Simulate a tampered/corrupted downloaded payload whose bytes differ from manifest & sidecar
        fs::write(&payload_path, b"tampered-installer-bytes").unwrap();
        let computed_tampered = compute_file_sha256_hex(&payload_path).unwrap();
        assert_ne!(computed_tampered, expected_digest);

        assert!(
            verify_triple_sha256(&computed_tampered, &expected_digest, &expected_digest).is_err()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clean_release_notes_strips_checksum_table_and_truncates_utf8_safely() {
        let raw = "\
## Clash Macaron v2.0.5.15\n\n\n\
### 更新内容\n\n\
- **新增**：定时检查更新与更新弹窗\n\n\
### 产物与校验 (SHA-256)\n\n\
| 文件名 | 大小 | SHA-256 |\n\
| `app.dmg` | 88 MB | `deadbeef` |\n";
        let cleaned = clean_release_notes_for_dialog(raw).expect("notes retained");
        assert!(cleaned.contains("定时检查更新与更新弹窗"));
        assert!(!cleaned.contains("产物与校验"));
        assert!(!cleaned.contains("deadbeef"));
        assert!(!cleaned.contains("\n\n\n"));

        assert!(clean_release_notes_for_dialog("   \n\n### 产物与校验 (SHA-256)\n| a |").is_none());

        let long_cjk = "更新内容".repeat(1200);
        let truncated = clean_release_notes_for_dialog(&long_cjk).expect("truncated notes");
        assert!(truncated.ends_with("\n..."));
        assert!(truncated.chars().count() <= 4005);
    }

    #[test]
    fn clash_rs_asset_names_and_sha256sums_parser_work() {
        assert_eq!(
            clash_rs_release_asset_name("windows", "x86_64").unwrap(),
            "clash-rs-x86_64-pc-windows-msvc.exe"
        );
        assert_eq!(
            clash_rs_release_asset_name("windows", "aarch64").unwrap(),
            "clash-rs-aarch64-pc-windows-msvc.exe"
        );
        assert_eq!(
            clash_rs_release_asset_name("windows", "x86").unwrap(),
            "clash-rs-i686-pc-windows-msvc.exe"
        );
        assert_eq!(
            clash_rs_release_asset_name("macos", "aarch64").unwrap(),
            "clash-rs-aarch64-apple-darwin"
        );
        assert_eq!(
            clash_rs_release_asset_name("macos", "x86_64").unwrap(),
            "clash-rs-x86_64-apple-darwin"
        );
        assert_eq!(
            clash_rs_release_asset_name("linux", "x86_64").unwrap(),
            "clash-rs-x86_64-unknown-linux-gnu"
        );
        assert_eq!(
            clash_rs_release_asset_name("linux", "aarch64").unwrap(),
            "clash-rs-aarch64-unknown-linux-gnu"
        );
        assert!(clash_rs_release_asset_name("freebsd", "x86_64").is_err());

        let hash = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let other = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
        let sums = format!(
            "{hash} *clash-rs-aarch64-apple-darwin\n\
             {hash} ./*clash-rs-x86_64-unknown-linux-gnu\n\
             {hash} clash-rs-aarch64-unknown-linux-gnu\n\
             {other} clash-rs-aarch64-unknown-linux-gnu\n\
             deadbeef  clash-rs-x86_64-apple-darwin\n"
        );
        assert_eq!(
            parse_sha256sums_for_asset(&sums, "clash-rs-aarch64-apple-darwin").unwrap(),
            hash
        );
        assert_eq!(
            parse_sha256sums_for_asset(&sums, "clash-rs-x86_64-unknown-linux-gnu").unwrap(),
            hash
        );
        assert!(parse_sha256sums_for_asset(&sums, "clash-rs-aarch64-unknown-linux-gnu").is_err());
        assert!(parse_sha256sums_for_asset(&sums, "clash-rs-x86_64-apple-darwin").is_err());
        assert!(parse_sha256sums_for_asset(&sums, "missing").is_err());

        // Reject trailing extra fields and repeated prefixes
        assert!(parse_sha256sums_for_asset(
            &format!("{hash} clash-rs-aarch64-apple-darwin extra\n"),
            "clash-rs-aarch64-apple-darwin"
        )
        .is_err());
        assert!(parse_sha256sums_for_asset(
            &format!("{hash} **clash-rs-aarch64-apple-darwin\n"),
            "clash-rs-aarch64-apple-darwin"
        )
        .is_err());
        assert!(parse_sha256sums_for_asset(
            &format!("{hash} ././clash-rs-aarch64-apple-darwin\n"),
            "clash-rs-aarch64-apple-darwin"
        )
        .is_err());

        // Nightly `+sha.*` and 4-part fork version tokens + `latest` / `v*` / `V*` release tags
        assert_eq!(
            sanitize_clash_rs_version_token("0.13.0-alpha+sha.07f2781\n").unwrap(),
            "0.13.0-alpha+sha.07f2781"
        );
        assert_eq!(
            sanitize_clash_rs_version_token("0.13.0.1\n").unwrap(),
            "0.13.0.1"
        );
        assert_eq!(validate_clash_rs_tag("latest").unwrap(), "latest");
        assert_eq!(validate_clash_rs_tag("v0.13.0").unwrap(), "v0.13.0");
        assert_eq!(validate_clash_rs_tag("v0.13.0.1").unwrap(), "v0.13.0.1");
        assert_eq!(validate_clash_rs_tag("V0.13.0").unwrap(), "V0.13.0");
        assert!(sanitize_clash_rs_version_token(".").is_err());
        assert!(sanitize_clash_rs_version_token("-bad").is_err());
        assert!(validate_clash_rs_tag("v.").is_err());
        assert!(validate_clash_rs_tag("v-1").is_err());
        assert!(validate_clash_rs_tag("v+1").is_err());
        assert!(validate_clash_rs_tag("v1..2").is_err());
        assert!(validate_clash_rs_tag("main").is_err());
        assert_eq!(
            encode_clash_rs_tag_path_segment("v0.13.0+build.1"),
            "v0.13.0%2Bbuild.1"
        );

        // Repo source URL helpers (default fork vs official upstream)
        assert_eq!(
            clash_rs_latest_api_url(ClashRsRepoSource::Fork),
            "https://api.github.com/repos/nix18/clash-rs/releases/latest"
        );
        assert_eq!(
            clash_rs_version_url(ClashRsRepoSource::Fork),
            "https://github.com/nix18/clash-rs/releases/latest/download/version.txt"
        );
        assert_eq!(
            clash_rs_download_base_url(ClashRsRepoSource::Fork),
            "https://github.com/nix18/clash-rs/releases/download"
        );
        assert_eq!(
            clash_rs_latest_api_url(ClashRsRepoSource::Official),
            "https://api.github.com/repos/oxi-proxy/clash-rs/releases/latest"
        );
        assert_eq!(
            clash_rs_version_url(ClashRsRepoSource::Official),
            "https://github.com/oxi-proxy/clash-rs/releases/latest/download/version.txt"
        );
        assert_eq!(
            clash_rs_download_base_url(ClashRsRepoSource::Official),
            "https://github.com/oxi-proxy/clash-rs/releases/download"
        );
    }

    #[test]
    fn macos_auto_open_installer_extension_and_path_validation() {
        assert!(is_macos_auto_open_installer(Path::new(
            "/tmp/Clash-Macaron-macos-arm64.dmg"
        )));
        assert!(is_macos_auto_open_installer(Path::new("installer.DMG")));
        assert!(is_macos_auto_open_installer(Path::new("installer.pkg")));
        assert!(!is_macos_auto_open_installer(Path::new("app.tar.gz")));
        assert!(!is_macos_auto_open_installer(Path::new("setup.exe")));
        assert!(!is_macos_auto_open_installer(Path::new("app.dmg.sha256")));

        let root = make_temp_dir("installer_path_guard");
        let updates_dir = root.join("updates");
        fs::create_dir_all(&updates_dir).unwrap();

        let valid_dmg = updates_dir.join("clash-macaron-macos-arm64.dmg");
        fs::write(&valid_dmg, b"dmg-bytes").unwrap();
        let validated = validate_verified_update_installer_path(&updates_dir, &valid_dmg).unwrap();
        let expected = {
            let canon = fs::canonicalize(&valid_dmg).unwrap();
            #[cfg(windows)]
            {
                crate::platform::strip_windows_extended_prefix(&canon)
            }
            #[cfg(not(windows))]
            {
                canon
            }
        };
        assert_eq!(validated, expected);
        assert!(
            !validated.to_string_lossy().starts_with(r"\\?\"),
            "validated installer path must not retain Windows verbatim prefix"
        );
        assert!(validate_updates_dir_path(&updates_dir).is_ok());
        assert!(validate_updates_dir_path(&valid_dmg).is_err());

        // Reject files outside `updates_dir` even with matching basename
        let outside_dmg = root.join("clash-macaron-macos-arm64.dmg");
        fs::write(&outside_dmg, b"outside").unwrap();
        assert!(validate_verified_update_installer_path(&updates_dir, &outside_dmg).is_err());

        // Reject subdirectories inside `updates_dir`
        let sub_dir = updates_dir.join("nested.dmg");
        fs::create_dir(&sub_dir).unwrap();
        assert!(validate_verified_update_installer_path(&updates_dir, &sub_dir).is_err());

        // Reject traversal names
        assert!(validate_verified_update_installer_path(
            &updates_dir,
            &updates_dir.join("..").join("clash-macaron-macos-arm64.dmg")
        )
        .is_err());

        #[cfg(unix)]
        {
            // Reject symlink inside `updates_dir`
            let link_in = updates_dir.join("link.dmg");
            std::os::unix::fs::symlink(&valid_dmg, &link_in).unwrap();
            assert!(validate_verified_update_installer_path(&updates_dir, &link_in).is_err());

            // Reject outside symlink pointing to valid file inside `updates_dir`
            let link_out = root.join("alias.dmg");
            std::os::unix::fs::symlink(&valid_dmg, &link_out).unwrap();
            assert!(validate_verified_update_installer_path(&updates_dir, &link_out).is_err());

            // Reject symlinked `updates_dir`
            let link_dir = root.join("updates-link");
            std::os::unix::fs::symlink(&updates_dir, &link_dir).unwrap();
            assert!(validate_verified_update_installer_path(&link_dir, &valid_dmg).is_err());
            assert!(validate_updates_dir_path(&link_dir).is_err());
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn clash_rs_already_latest_check_handles_sha256_codesign_and_source_switch() {
        let root = make_temp_dir("clash_rs_sha256_check");
        let bin = root.join("clash-rs");
        fs::write(&bin, b"clash-rs-test-payload").unwrap();
        let digest = compute_file_sha256_hex(&bin).expect("compute sha256");
        assert_eq!(digest.len(), 64);

        // 1. Exact SHA-256 match treats even `latest` nightly tag as already up to date
        assert!(is_installed_clash_rs_already_latest(
            Some(&digest),
            &digest.to_ascii_uppercase(),
            None,
            "latest",
            false
        ));

        // 2. Mismatched SHA-256 (e.g. macOS ad-hoc `codesign` on bundled sidecar) skips
        //    re-download ONLY when `allow_version_fallback` is true AND versioned tag matches
        assert!(is_installed_clash_rs_already_latest(
            Some(&digest),
            "0000000000000000000000000000000000000000000000000000000000000000",
            Some("clash-rs 0.13.0.3"),
            "v0.13.0.3",
            true
        ));
        assert!(!is_installed_clash_rs_already_latest(
            Some(&digest),
            "0000000000000000000000000000000000000000000000000000000000000000",
            Some("clash-rs 0.13.0.3"),
            "v0.13.0.3",
            false
        ));

        // 3. Mismatched SHA-256 on `latest` nightly tag MUST NOT skip download
        assert!(!is_installed_clash_rs_already_latest(
            Some(&digest),
            "0000000000000000000000000000000000000000000000000000000000000000",
            Some("clash-rs 0.13.0.3"),
            "latest",
            true
        ));

        // 4. Fork (v0.13.0.3) -> Official (v0.13.0) switch MUST NOT be skipped
        assert!(!is_installed_clash_rs_already_latest(
            Some(&digest),
            "0000000000000000000000000000000000000000000000000000000000000000",
            Some("clash-rs 0.13.0.3"),
            "v0.13.0",
            true
        ));

        // 5. Older local version, missing hash, or `unknown` local version MUST download
        assert!(!is_installed_clash_rs_already_latest(
            Some(&digest),
            "0000000000000000000000000000000000000000000000000000000000000000",
            Some("clash-rs 0.13.0.2"),
            "v0.13.0.3",
            true
        ));
        assert!(!is_installed_clash_rs_already_latest(
            None,
            &digest,
            Some("unknown"),
            "v0.13.0.3",
            true
        ));

        // 6. Display version formatting never emits `"vlatest"`
        assert_eq!(
            format_clash_rs_already_latest_version(None, "latest"),
            "latest"
        );
        assert_eq!(
            format_clash_rs_already_latest_version(Some("latest"), "latest"),
            "latest"
        );
        assert_eq!(
            format_clash_rs_already_latest_version(Some("clash-rs 0.13.0.3"), "v0.13.0.3"),
            "v0.13.0.3"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn clash_rs_release_tags_parser_digest_and_api_urls() {
        assert_eq!(
            clash_rs_releases_api_url(ClashRsRepoSource::Fork),
            "https://api.github.com/repos/nix18/clash-rs/releases?per_page=30"
        );
        assert_eq!(
            clash_rs_releases_api_url(ClashRsRepoSource::Official),
            "https://api.github.com/repos/oxi-proxy/clash-rs/releases?per_page=30"
        );
        assert_eq!(
            clash_rs_release_by_tag_api_url(ClashRsRepoSource::Fork, "v0.13.0.4"),
            "https://api.github.com/repos/nix18/clash-rs/releases/tags/v0.13.0.4"
        );

        let valid_hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert_eq!(
            parse_github_asset_sha256_digest(&format!("  SHA256:{}  ", valid_hex.to_uppercase()))
                .as_deref(),
            Some(valid_hex)
        );
        assert_eq!(
            parse_github_asset_sha256_digest(&format!("sha256:{valid_hex}")).as_deref(),
            Some(valid_hex)
        );
        assert!(parse_github_asset_sha256_digest("sha512:0123456789abcdef").is_none());
        assert!(parse_github_asset_sha256_digest("sha256:deadbeef").is_none());
        assert!(
            parse_github_asset_sha256_digest(&format!("sha256:{}g", &valid_hex[..63])).is_none()
        );
        assert!(parse_github_asset_sha256_digest(valid_hex).is_none());
        assert!(parse_github_asset_sha256_digest("中文前缀:1234").is_none());

        let releases_json = r#"[
            {
                "tag_name": "v0.13.0.5",
                "draft": true,
                "assets": [{"name": "clash-rs-x86_64-pc-windows-msvc.exe"}]
            },
            {
                "tag_name": "latest",
                "draft": false,
                "assets": [{"name": "clash-rs-x86_64-pc-windows-msvc.exe", "digest": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}]
            },
            {
                "tag_name": "v0.13.0.4",
                "draft": false,
                "assets": [
                    {"name": "clash-rs-x86_64-pc-windows-msvc.exe"},
                    {"name": "clash-rs-aarch64-apple-darwin"}
                ]
            },
            {
                "tag_name": "v0.13.0.4",
                "draft": false,
                "assets": [{"name": "clash-rs-x86_64-pc-windows-msvc.exe"}]
            },
            {
                "tag_name": "v0.13.0.3",
                "draft": false,
                "assets": [{"name": "clash-rs-aarch64-apple-darwin"}]
            },
            {
                "tag_name": "invalid-tag",
                "draft": false,
                "assets": [{"name": "clash-rs-x86_64-pc-windows-msvc.exe"}]
            },
            {
                "tag_name": "v0.12.2",
                "draft": false,
                "assets": []
            }
        ]"#;
        let tags =
            parse_clash_rs_release_tags_json(releases_json, "clash-rs-x86_64-pc-windows-msvc.exe")
                .expect("parse releases json");
        assert_eq!(tags, vec!["latest", "v0.13.0.4"]);
        assert!(parse_clash_rs_release_tags_json("not-json", "clash-rs").is_err());

        let single_release_json = format!(
            r#"{{
                "tag_name": "v0.12.2",
                "draft": false,
                "assets": [
                    {{"name": "clash-rs-aarch64-apple-darwin", "digest": "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"}},
                    {{"name": "clash-rs-x86_64-pc-windows-msvc.exe", "digest": "sha256:{valid_hex}"}}
                ]
            }}"#
        );
        assert_eq!(
            parse_clash_rs_release_asset_sha256_json(
                &single_release_json,
                "clash-rs-x86_64-pc-windows-msvc.exe"
            )
            .as_deref(),
            Some(valid_hex)
        );
        assert!(
            parse_clash_rs_release_asset_sha256_json(&single_release_json, "missing-asset")
                .is_none()
        );
    }

    #[test]
    fn cleanup_historical_update_packages_handles_versions_prefixes_suffixes_and_user_files() {
        let data_dir = make_temp_dir("cleanup_updates_matrix");

        // Missing `updates/` directory returns cleanly with 0 removed
        let missing_report =
            cleanup_historical_update_packages(&data_dir, Some("2.0.6.17"), &[]).unwrap();
        assert_eq!(missing_report, UpdateCleanupReport::default());

        let updates_dir = data_dir.join("updates");
        fs::create_dir_all(&updates_dir).unwrap();

        // Older (< current) & current (== current) managed packages across all OS/archive formats + sidecars
        let expected_deleted = [
            "clash-macaron-windows-2.0.6.16-x64-setup.exe",
            "clash-macaron-windows-2.0.6.16-x64-setup.exe.sha256",
            "clash-macaron-windows-2.0.6.16-x64-portable.7z",
            "clash-macaron-windows-2.0.6.15-arm64-portable.zip",
            "clash-party-rust-windows-2.0.5.5-x64-setup.exe",
            "clash-party-rust-windows-2.0.5.5-x64-setup.exe.sha256",
            "clash-macaron-macos-2.0.6.14-arm64.dmg",
            "clash-macaron-macos-2.0.6.14-x64.pkg",
            "clash-macaron-macos-2.0.6.14-arm64.app.tar.gz",
            "clash-macaron-macos-2.0.6.14-arm64.app.tar.gz.sha256",
            "clash-macaron-linux-2.0.6.13-amd64.deb",
            "clash-macaron-linux-2.0.6.13-x86_64.rpm",
            "clash-macaron-linux-2.0.6.13-x86_64.pkg.tar.zst",
            "clash-macaron-linux-2.0.6.13-x86_64.pkg.tar.zst.sha256",
            "clash-macaron-linux-2.0.6.13-amd64.tar.gz",
            "clash-macaron-linux-2.0.6.13-arm64.AppImage",
            "Clash-Party-Rust-Linux-2.0.5.4-amd64.deb",
            // Just-installed current version (== current) must also be removed
            "clash-macaron-windows-2.0.6.17-x64-setup.exe",
            "clash-macaron-windows-2.0.6.17-x64-setup.exe.sha256",
            // Leftover managed `.part` files (with or without parseable version)
            "clash-macaron-windows-2.0.6.18-x64-setup.exe.part",
            "clash-party-rust-macos-2.0.5.5-arm64.dmg.part",
            "clash-macaron-incomplete.part",
        ];

        // Files that MUST be preserved
        let expected_kept = [
            // Newer (> current) not-yet-installed packages & sidecar
            "clash-macaron-windows-2.0.6.18-x64-setup.exe",
            "clash-macaron-windows-2.0.6.18-x64-setup.exe.sha256",
            "clash-macaron-macos-2.0.7.1-arm64.dmg",
            "clash-macaron-linux-2.0.6.18-amd64.deb",
            // Managed prefix/suffix without uniquely parseable 4-part version -> do NOT delete blindly
            "clash-macaron-macos-arm64.dmg",
            "clash-macaron-windows-custom-setup.exe",
            "clash-macaron-windows-2.0.5-x64-setup.exe",
            "clash-macaron-windows-2.0.5.1-to-2.0.6.1.exe",
            // Managed prefix with unrecognized suffix
            "clash-macaron-windows-2.0.5.5-notes.txt",
            "clash-macaron-windows-2.0.5.5-x64-setup.sha256",
            // Unrelated user files (even with `.part` or `.exe`)
            "my-backup.exe",
            "notes.txt",
            "other-download.part",
            "mihomo-2.0.5.1.zip",
        ];

        let mut expected_freed_bytes = 0u64;
        for (i, name) in expected_deleted.iter().enumerate() {
            let payload = vec![b'x'; 16 + i];
            expected_freed_bytes += payload.len() as u64;
            fs::write(updates_dir.join(name), payload).unwrap();
        }
        for name in &expected_kept {
            fs::write(updates_dir.join(name), b"keep-me").unwrap();
        }

        // Subdirectories (even with managed names) must never be deleted or recursed into
        let sub_dir = updates_dir.join("clash-macaron-windows-2.0.5.1-x64-setup.exe");
        fs::create_dir(&sub_dir).unwrap();
        let nested_old = sub_dir.join("clash-macaron-windows-2.0.5.1-x64-setup.exe");
        fs::write(&nested_old, b"nested-must-stay").unwrap();

        let report = cleanup_historical_update_packages(&data_dir, Some("2.0.6.17"), &[]).unwrap();
        assert_eq!(report.removed_files, expected_deleted.len());
        assert_eq!(report.freed_bytes, expected_freed_bytes);
        assert_eq!(report.failed_files, 0);

        for name in &expected_deleted {
            assert!(
                !updates_dir.join(name).exists(),
                "expected historical update file to be deleted: {name}"
            );
        }
        for name in &expected_kept {
            assert!(
                updates_dir.join(name).is_file(),
                "expected file to be preserved: {name}"
            );
        }
        assert!(sub_dir.is_dir(), "subdirectory must not be removed");
        assert!(
            nested_old.is_file(),
            "nested file inside subdirectory must not be touched"
        );

        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn cleanup_historical_update_packages_without_valid_version_cleans_only_managed_parts() {
        let data_dir = make_temp_dir("cleanup_updates_no_version");
        let updates_dir = data_dir.join("updates");
        fs::create_dir_all(&updates_dir).unwrap();

        let old_pkg = updates_dir.join("clash-macaron-windows-2.0.5.4-x64-setup.exe");
        let part_file = updates_dir.join("clash-macaron-windows-2.0.6.17-x64-setup.exe.part");
        let kept_part = updates_dir.join("clash-macaron-windows-2.0.6.18-x64-setup.exe.part");
        fs::write(&old_pkg, b"old-pkg").unwrap();
        fs::write(&part_file, b"partial").unwrap();
        fs::write(&kept_part, b"active-partial").unwrap();

        let report = cleanup_historical_update_packages(
            &data_dir,
            None,
            &["clash-macaron-windows-2.0.6.18-x64-setup.exe.part"],
        )
        .unwrap();
        assert_eq!(report.removed_files, 1);
        assert!(
            old_pkg.is_file(),
            "versioned package must remain when cutoff version is None"
        );
        assert!(
            !part_file.exists(),
            "unlisted managed .part should be removed"
        );
        assert!(kept_part.is_file(), "explicitly kept .part must remain");

        // Unparseable version string behaves identically (does not delete packages blindly)
        let part_file2 = updates_dir.join("clash-party-rust-linux-2.0.5.4-amd64.deb.part");
        fs::write(&part_file2, b"partial2").unwrap();
        let active_part_name = "clash-macaron-windows-2.0.6.19-x64-setup.exe.part";
        let active_part = updates_dir.join(active_part_name);
        fs::write(&active_part, b"in-flight-download").unwrap();
        let canon_updates = validate_updates_dir_canonical(&updates_dir).unwrap();
        let guard = ActiveUpdatePartGuard::acquire(&canon_updates, active_part_name);

        let report2 =
            cleanup_historical_update_packages(&data_dir, Some("not-a-version"), &[]).unwrap();
        assert_eq!(report2.removed_files, 2);
        assert!(old_pkg.is_file());
        assert!(!part_file2.exists());
        assert!(!kept_part.exists());
        assert!(
            active_part.is_file(),
            "in-flight active .part download must never be deleted"
        );

        // Retry loop must also skip an active `.part` file while the guard is held
        let retry_step =
            retry_remove_update_files(&updates_dir, vec![active_part_name.to_string()]).unwrap();
        assert_eq!(retry_step.removed_files, 0);
        assert_eq!(retry_step.hard_failed_files, 0);
        assert!(retry_step.still_retryable.is_empty());
        assert!(active_part.is_file());

        drop(guard);
        let report3 =
            cleanup_historical_update_packages(&data_dir, Some("not-a-version"), &[]).unwrap();
        assert_eq!(report3.removed_files, 1);
        assert!(
            !active_part.exists(),
            "abandoned .part must be removed once active download guard is dropped"
        );

        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn cleanup_historical_update_packages_respects_keep_file_names_and_post_download_prune() {
        let data_dir = make_temp_dir("cleanup_post_download");
        let updates_dir = data_dir.join("updates");
        fs::create_dir_all(&updates_dir).unwrap();

        let new_installer = "clash-macaron-windows-2.0.6.17-x64-setup.exe";
        let same_ver_other = "clash-macaron-windows-2.0.6.17-x64-portable.7z";
        let prev_installer = "clash-macaron-windows-2.0.6.16-x64-setup.exe";
        let legacy_installer = "clash-party-rust-windows-2.0.5.5-x64-setup.exe";
        let prev_sidecar = "clash-macaron-windows-2.0.6.16-x64-setup.exe.sha256";
        let stale_part = "clash-macaron-windows-2.0.6.15-x64-setup.exe.part";
        let future_installer = "clash-macaron-windows-2.0.6.18-x64-setup.exe";
        let user_file = "custom-readme.txt";

        for name in [
            new_installer,
            same_ver_other,
            prev_installer,
            legacy_installer,
            prev_sidecar,
            stale_part,
            future_installer,
            user_file,
        ] {
            fs::write(updates_dir.join(name), b"payload").unwrap();
        }

        let report =
            prune_update_packages_after_download(&data_dir, "2.0.6.17", new_installer).unwrap();
        assert_eq!(report.removed_files, 5);
        assert_eq!(report.failed_files, 0);

        assert!(updates_dir.join(new_installer).is_file());
        assert!(updates_dir.join(future_installer).is_file());
        assert!(updates_dir.join(user_file).is_file());

        for removed in [
            same_ver_other,
            prev_installer,
            legacy_installer,
            prev_sidecar,
            stale_part,
        ] {
            assert!(
                !updates_dir.join(removed).exists(),
                "expected older/superseded artifact to be pruned: {removed}"
            );
        }

        // Case-insensitive keep match on Windows and macOS (APFS/HFS+), exact match on Linux/other Unix
        let case_test_file = "clash-macaron-windows-2.0.6.16-x64-setup.exe";
        fs::write(updates_dir.join(case_test_file), b"case-test").unwrap();
        let report_case = cleanup_historical_update_packages(
            &data_dir,
            Some("2.0.6.17"),
            &[
                new_installer,
                "CLASH-MACARON-WINDOWS-2.0.6.16-X64-SETUP.EXE",
            ],
        )
        .unwrap();
        #[cfg(any(windows, target_os = "macos"))]
        {
            assert_eq!(report_case.removed_files, 0);
            assert!(updates_dir.join(case_test_file).is_file());
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            assert_eq!(report_case.removed_files, 1);
            assert!(!updates_dir.join(case_test_file).exists());
        }

        // Fallback version extraction when `downloaded_version` is unparseable, plus v/V-prefix & dev-suffix coverage
        let v_prefixed = "clash-macaron-windows-v2.0.6.15-x64-setup.exe";
        let dev_suffixed = "clash-macaron-windows-2.0.6.16-d1216.abcdef0-x64-setup.exe";
        fs::write(updates_dir.join(v_prefixed), b"v-prefixed").unwrap();
        fs::write(updates_dir.join(dev_suffixed), b"dev-suffixed").unwrap();
        let fallback_report =
            prune_update_packages_after_download(&data_dir, "invalid-manifest-ver", new_installer)
                .unwrap();
        assert!(fallback_report.removed_files >= 2);
        assert!(!updates_dir.join(v_prefixed).exists());
        assert!(!updates_dir.join(dev_suffixed).exists());
        assert!(updates_dir.join(new_installer).is_file());
        assert!(updates_dir.join(future_installer).is_file());

        // Uppercase `V` prefix on `current_app_version` parses identically to lowercase `v`
        let upper_v_old = "clash-macaron-windows-2.0.6.16-x64-setup.exe";
        fs::write(updates_dir.join(upper_v_old), b"upper-v").unwrap();
        let report_upper_v =
            cleanup_historical_update_packages(&data_dir, Some("V2.0.6.17"), &[new_installer])
                .unwrap();
        assert_eq!(report_upper_v.removed_files, 1);
        assert!(!updates_dir.join(upper_v_old).exists());

        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn cleanup_historical_update_packages_refuses_symlinks_reparse_points_and_non_dirs() {
        let root = make_temp_dir("cleanup_symlink_guard");

        // 1. Non-directory `updates` regular file must be refused
        let file_data_dir = root.join("file_data");
        fs::create_dir_all(&file_data_dir).unwrap();
        fs::write(file_data_dir.join("updates"), b"not-a-dir").unwrap();
        assert!(cleanup_historical_update_packages(&file_data_dir, Some("2.0.6.17"), &[]).is_err());

        // 2. Real outside target directory containing an old installer that MUST NOT be deleted
        let real_target_dir = root.join("outside_real");
        fs::create_dir_all(&real_target_dir).unwrap();
        let outside_installer = real_target_dir.join("clash-macaron-windows-2.0.5.4-x64-setup.exe");
        fs::write(&outside_installer, b"outside-must-stay").unwrap();

        #[cfg(unix)]
        {
            // Symlinked `updates/` directory must be refused
            let link_data_dir = root.join("link_data");
            fs::create_dir_all(&link_data_dir).unwrap();
            std::os::unix::fs::symlink(&real_target_dir, link_data_dir.join("updates")).unwrap();
            assert!(
                cleanup_historical_update_packages(&link_data_dir, Some("2.0.6.17"), &[]).is_err()
            );
            assert!(outside_installer.is_file());

            // Dangling symlink `updates/` must also be refused (not treated as missing)
            let dangling_data_dir = root.join("dangling_data");
            fs::create_dir_all(&dangling_data_dir).unwrap();
            std::os::unix::fs::symlink(
                root.join("nonexistent_target"),
                dangling_data_dir.join("updates"),
            )
            .unwrap();
            assert!(
                cleanup_historical_update_packages(&dangling_data_dir, Some("2.0.6.17"), &[])
                    .is_err()
            );

            // Symlink entry inside a real `updates/` directory must be skipped without deleting
            let real_data_dir = root.join("real_data");
            let real_updates = real_data_dir.join("updates");
            fs::create_dir_all(&real_updates).unwrap();
            let link_entry = real_updates.join("clash-macaron-windows-2.0.5.4-x64-setup.exe");
            std::os::unix::fs::symlink(&outside_installer, &link_entry).unwrap();

            let report =
                cleanup_historical_update_packages(&real_data_dir, Some("2.0.6.17"), &[]).unwrap();
            assert_eq!(report.removed_files, 0);
            assert!(fs::symlink_metadata(&link_entry).is_ok());
            assert!(outside_installer.is_file());
        }

        #[cfg(windows)]
        {
            // NTFS directory junction (reparse point, requires no admin rights) must be refused
            let junction_data_dir = root.join("junction_data");
            fs::create_dir_all(&junction_data_dir).unwrap();
            let junction_updates = junction_data_dir.join("updates");
            let output = std::process::Command::new("cmd")
                .args([
                    "/C",
                    "mklink",
                    "/J",
                    &junction_updates.to_string_lossy(),
                    &real_target_dir.to_string_lossy(),
                ])
                .output()
                .expect("spawn cmd mklink /J");
            assert!(
                output.status.success(),
                "mklink /J should succeed on Windows NTFS"
            );

            assert!(
                cleanup_historical_update_packages(&junction_data_dir, Some("2.0.6.17"), &[])
                    .is_err()
            );
            assert!(
                outside_installer.is_file(),
                "file behind NTFS junction must never be touched"
            );

            // Remove the junction cleanly before `remove_dir_all`
            let _ = fs::remove_dir(&junction_updates);

            // Also test file symlink entry inside real `updates/` when privilege allows
            let real_data_dir = root.join("real_data");
            let real_updates = real_data_dir.join("updates");
            fs::create_dir_all(&real_updates).unwrap();
            let link_entry = real_updates.join("clash-macaron-windows-2.0.5.4-x64-setup.exe");
            if std::os::windows::fs::symlink_file(&outside_installer, &link_entry).is_ok() {
                let report =
                    cleanup_historical_update_packages(&real_data_dir, Some("2.0.6.17"), &[])
                        .unwrap();
                assert_eq!(report.removed_files, 0);
                assert!(fs::symlink_metadata(&link_entry).is_ok());
                assert!(outside_installer.is_file());
            }
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn cleanup_historical_update_packages_with_retry_works_across_platforms() {
        let data_dir = make_temp_dir("cleanup_retry_cross_platform");

        // Missing `updates/` directory returns default cleanly
        let empty =
            cleanup_historical_update_packages_with_retry(&data_dir, Some("2.0.6.17")).await;
        assert_eq!(empty, UpdateCleanupReport::default());

        let updates_dir = data_dir.join("updates");
        fs::create_dir_all(&updates_dir).unwrap();
        let old_pkg = updates_dir.join("clash-macaron-macos-2.0.6.16-arm64.dmg");
        let newer_pkg = updates_dir.join("clash-macaron-macos-2.0.6.18-arm64.dmg");
        fs::write(&old_pkg, b"old-dmg").unwrap();
        fs::write(&newer_pkg, b"new-dmg").unwrap();

        let report = cleanup_historical_update_packages_with_retry(
            &data_dir,
            Some("2.0.6.17-d1216.abcdef0"),
        )
        .await;
        assert_eq!(report.removed_files, 1);
        assert_eq!(report.freed_bytes, b"old-dmg".len() as u64);
        assert_eq!(report.failed_files, 0);
        assert!(!old_pkg.exists());
        assert!(newer_pkg.is_file());

        let _ = fs::remove_dir_all(&data_dir);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn cleanup_historical_update_packages_with_retry_handles_windows_transient_lock() {
        use std::os::windows::fs::OpenOptionsExt;

        let data_dir = make_temp_dir("cleanup_retry_windows");
        let updates_dir = data_dir.join("updates");
        fs::create_dir_all(&updates_dir).unwrap();

        let locked_exe = updates_dir.join("clash-macaron-windows-2.0.6.17-x64-setup.exe");
        fs::write(&locked_exe, b"fake-nsis-installer-bytes").unwrap();

        // Hold exclusive handle (share_mode = 0 => ERROR_SHARING_VIOLATION / 32 on remove_file),
        // then release it after ~80ms to simulate the NSIS installer exiting right after relaunch.
        let handle = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&locked_exe)
            .unwrap();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            drop(handle);
        });

        let retry_delays = [
            Duration::from_millis(30),
            Duration::from_millis(40),
            Duration::from_millis(60),
            Duration::from_millis(100),
            Duration::from_millis(100),
        ];
        let report = cleanup_historical_update_packages_with_retry_delays(
            &data_dir,
            Some("2.0.6.17"),
            &retry_delays,
        )
        .await;
        releaser.join().unwrap();

        assert_eq!(report.removed_files, 1);
        assert_eq!(
            report.freed_bytes,
            b"fake-nsis-installer-bytes".len() as u64
        );
        assert_eq!(report.failed_files, 0);
        assert!(!locked_exe.exists());

        // Permanently locked file gives up gracefully once retries are exhausted
        let stuck_exe = updates_dir.join("clash-macaron-windows-2.0.6.16-x64-setup.exe");
        fs::write(&stuck_exe, b"still-locked").unwrap();
        let _keep_locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&stuck_exe)
            .unwrap();
        let stuck_report = cleanup_historical_update_packages_with_retry_delays(
            &data_dir,
            Some("2.0.6.17"),
            &[Duration::from_millis(20), Duration::from_millis(20)],
        )
        .await;
        assert_eq!(stuck_report.removed_files, 0);
        assert_eq!(stuck_report.failed_files, 1);
        assert!(stuck_exe.is_file());
        drop(_keep_locked);

        let _ = fs::remove_dir_all(&data_dir);
    }
}
