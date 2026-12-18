use crate::dirs;
use crate::factory::{parse_rule_override_yaml, RuleOverrideFile};
use anyhow::{Context, Result};
use cp_types::{ProfileConfig, ProfileItem, SubscriptionUserInfo};
use serde_yaml_ng::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static PROFILE_ID_SALT: AtomicU64 = AtomicU64::new(0);

/// Builds the upstream-compatible 3-part User-Agent for remote subscription providers:
/// `mihomo.party/v{upstream_version} (clash.meta; rust-native/{display_version})`
pub fn build_subscription_user_agent(upstream_version: &str, display_version: &str) -> String {
    let clean_upstream = upstream_version.trim().trim_start_matches('v');
    let clean_display = display_version.trim().trim_start_matches('v');
    format!("mihomo.party/v{clean_upstream} (clash.meta; rust-native/{clean_display})")
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Generates a unique hexadecimal profile ID matching upstream Clash Party (`Date.now().toString(16)`).
pub fn generate_profile_id() -> String {
    let salt = PROFILE_ID_SALT.fetch_add(1, Ordering::Relaxed) & 0xfff;
    let ms = now_unix_ms().saturating_add(salt);
    format!("{ms:x}")
}

/// Validates that `yaml_text` is non-empty, not an HTML error page, and parses into a valid YAML Mapping.
pub fn validate_profile_yaml(yaml_text: &str) -> Result<()> {
    let trimmed = yaml_text.trim();
    if trimmed.is_empty() {
        anyhow::bail!("订阅配置内容为空");
    }

    let head_lower = trimmed
        .chars()
        .take(128)
        .collect::<String>()
        .to_ascii_lowercase();
    if head_lower.starts_with("<!doctype html") || head_lower.starts_with("<html") {
        anyhow::bail!("订阅响应为 HTML 网页而非有效的 Clash/Mihomo YAML 配置");
    }

    let parsed: Value =
        serde_yaml_ng::from_str(trimmed).context("YAML 语法解析失败，请检查缩进或格式")?;
    let Some(map) = parsed.as_mapping() else {
        anyhow::bail!("YAML 根节点必须是键值映射对象 (Mapping)");
    };
    if map.is_empty() {
        anyhow::bail!("YAML 配置对象为空");
    }

    Ok(())
}

#[derive(Debug, Clone)]
pub struct FetchedSubscription {
    pub yaml_content: String,
    pub sub_info: Option<SubscriptionUserInfo>,
    pub used_local_proxy: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct SubscriptionFetchParams<'a> {
    pub upstream_version: &'a str,
    pub display_version: &'a str,
    pub timeout_ms: u64,
    pub mixed_port: u16,
    pub auth_token: Option<&'a str>,
    pub user_agent_override: Option<&'a str>,
    pub prefer_proxy: bool,
    pub request_headers: &'a [(String, String)],
}

#[derive(Debug, Clone)]
pub struct RemoteProfileFetchTarget {
    pub id: String,
    pub url: String,
    pub auth_token: Option<String>,
    pub user_agent_override: Option<String>,
    pub timeout_override_ms: Option<u64>,
    pub prefer_proxy: bool,
    pub request_headers: Vec<(String, String)>,
}

fn is_valid_http_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn parse_custom_headers_value(val: &Value) -> Vec<(String, String)> {
    let Some(map) = val.as_mapping() else {
        return Vec::new();
    };
    let mut seen_lower = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (k, v) in map {
        let Some(name) = k.as_str().map(str::trim) else {
            continue;
        };
        if !is_valid_http_header_name(name) {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "user-agent" | "authorization" | "accept-encoding"
        ) || !seen_lower.insert(lower)
        {
            continue;
        }
        if let Some(seq) = v.as_sequence() {
            for entry in seq {
                if let Some(s) = entry.as_str() {
                    if !s.contains('\r') && !s.contains('\n') {
                        out.push((name.to_string(), s.to_string()));
                    }
                }
            }
        } else if let Some(s) = v.as_str() {
            if !s.contains('\r') && !s.contains('\n') {
                out.push((name.to_string(), s.to_string()));
            }
        }
    }
    out
}

fn extract_node_source_provider_headers(
    item: &ProfileItem,
    data_dir: &Path,
) -> Vec<(String, String)> {
    if item
        .unknown
        .get("substore")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Vec::new();
    }
    let Some(ns) = item.unknown.get("nodeSource").and_then(Value::as_mapping) else {
        return Vec::new();
    };
    let Some(local_id) = ns
        .get(Value::String("localProfileId".to_string()))
        .and_then(Value::as_str)
    else {
        return Vec::new();
    };
    let Some(source_name) = ns
        .get(Value::String("name".to_string()))
        .and_then(Value::as_str)
    else {
        return Vec::new();
    };
    let mode = ns
        .get(Value::String("mode".to_string()))
        .and_then(Value::as_str)
        .unwrap_or("");
    if local_id == item.id || !matches!(mode, "http" | "inline") {
        return Vec::new();
    }
    let Ok(safe_local_id) = dirs::validate_safe_id(local_id) else {
        return Vec::new();
    };
    let local_path = dirs::profile_file_path(data_dir, safe_local_id);
    let Ok(raw) = fs::read_to_string(local_path) else {
        return Vec::new();
    };
    let Ok(parsed) = serde_yaml_ng::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let Some(provider) = parsed
        .as_mapping()
        .and_then(|m| m.get(Value::String("proxy-providers".to_string())))
        .and_then(Value::as_mapping)
        .and_then(|m| m.get(Value::String(source_name.to_string())))
        .and_then(Value::as_mapping)
    else {
        return Vec::new();
    };
    if provider
        .get(Value::String("type".to_string()))
        .and_then(Value::as_str)
        != Some(mode)
    {
        return Vec::new();
    }
    provider
        .get(Value::String("header".to_string()))
        .map(parse_custom_headers_value)
        .unwrap_or_default()
}

async fn download_once(
    client: &reqwest::Client,
    url: &str,
    auth_token: Option<&str>,
    request_headers: &[(String, String)],
) -> Result<(String, Option<SubscriptionUserInfo>)> {
    let mut req = client.get(url);
    for (name, value) in request_headers {
        if !is_valid_http_header_name(name)
            || matches!(
                name.to_ascii_lowercase().as_str(),
                "user-agent" | "authorization" | "accept-encoding"
            )
            || value.contains('\r')
            || value.contains('\n')
        {
            continue;
        }
        if let (Ok(hn), Ok(hv)) = (
            reqwest::header::HeaderName::from_bytes(name.as_bytes()),
            reqwest::header::HeaderValue::from_str(value),
        ) {
            req = req.header(hn, hv);
        }
    }
    if let Some(token) = auth_token.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header(reqwest::header::AUTHORIZATION, token);
    }
    let resp = req
        .send()
        .await
        .with_context(|| format!("请求订阅地址失败: {url}"))?;

    let status = resp.status();
    if !status.is_success() {
        anyhow::bail!("订阅服务器返回异常状态码: HTTP {status}");
    }

    let sub_info = resp
        .headers()
        .iter()
        .find(|(k, _)| k.as_str().eq_ignore_ascii_case("subscription-userinfo"))
        .and_then(|(_, v)| v.to_str().ok())
        .and_then(SubscriptionUserInfo::parse_header);

    let text = resp.text().await.context("读取订阅响应正文失败")?;
    // Strip UTF-8 BOM if present
    let clean_text = text.strip_prefix('\u{feff}').unwrap_or(&text).to_string();
    validate_profile_yaml(&clean_text)?;
    Ok((clean_text, sub_info))
}

/// Fetches a remote subscription via pure-Rust TLS (`reqwest` + `rustls`), automatically retrying
/// through `http://127.0.0.1:{mixed_port}` if direct connection fails.
pub async fn fetch_remote_subscription(
    url: &str,
    params: &SubscriptionFetchParams<'_>,
) -> Result<FetchedSubscription> {
    let trimmed_url = url.trim();
    let parsed_url = url::Url::parse(trimmed_url).context("订阅链接 URL 格式无效")?;
    if !matches!(parsed_url.scheme(), "http" | "https") {
        anyhow::bail!("仅支持 http:// 或 https:// 订阅链接");
    }

    let ua = params
        .user_agent_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            build_subscription_user_agent(params.upstream_version, params.display_version)
        });
    let timeout = Duration::from_millis(params.timeout_ms.clamp(3_000, 120_000));
    let mixed_port = params.mixed_port;
    let auth_token = params.auth_token;
    let request_headers = params.request_headers;

    let build_direct = || -> Result<reqwest::Client> {
        reqwest::Client::builder()
            .no_proxy()
            .user_agent(&ua)
            .timeout(timeout)
            .build()
            .context("初始化直连 HTTP 客户端失败")
    };
    let build_proxy = |port: u16| -> Result<reqwest::Client> {
        let proxy_url = format!("http://127.0.0.1:{port}");
        let proxy = reqwest::Proxy::all(&proxy_url)
            .with_context(|| format!("构造本地回退代理 {proxy_url} 失败"))?;
        reqwest::Client::builder()
            .proxy(proxy)
            .user_agent(&ua)
            .timeout(timeout)
            .build()
            .context("初始化代理回退 HTTP 客户端失败")
    };

    if params.prefer_proxy && mixed_port > 0 {
        let proxy_client = build_proxy(mixed_port)?;
        match download_once(&proxy_client, trimmed_url, auth_token, request_headers).await {
            Ok((yaml_content, sub_info)) => {
                return Ok(FetchedSubscription {
                    yaml_content,
                    sub_info,
                    used_local_proxy: true,
                });
            }
            Err(proxy_err) => {
                let direct_client = build_direct()?;
                return match download_once(&direct_client, trimmed_url, auth_token, request_headers)
                    .await
                {
                    Ok((yaml_content, sub_info)) => Ok(FetchedSubscription {
                        yaml_content,
                        sub_info,
                        used_local_proxy: false,
                    }),
                    Err(direct_err) => Err(anyhow::anyhow!(
                        "本地代理 (127.0.0.1:{mixed_port}) 与直连拉取订阅均失败: 代理错误=[{proxy_err:#}]; 直连错误=[{direct_err:#}]"
                    )),
                };
            }
        }
    }

    let direct_client = build_direct()?;
    match download_once(&direct_client, trimmed_url, auth_token, request_headers).await {
        Ok((yaml_content, sub_info)) => Ok(FetchedSubscription {
            yaml_content,
            sub_info,
            used_local_proxy: false,
        }),
        Err(direct_err) => {
            if mixed_port == 0 {
                return Err(direct_err);
            }
            let proxy_url = format!("http://127.0.0.1:{mixed_port}");
            tracing::info!(
                url = %trimmed_url,
                proxy = %proxy_url,
                direct_error = %direct_err,
                "direct subscription download failed, retrying via local Mihomo mixed_port"
            );

            let proxy_client = build_proxy(mixed_port)?;
            match download_once(&proxy_client, trimmed_url, auth_token, request_headers).await {
                Ok((yaml_content, sub_info)) => Ok(FetchedSubscription {
                    yaml_content,
                    sub_info,
                    used_local_proxy: true,
                }),
                Err(proxy_err) => Err(anyhow::anyhow!(
                    "直连与本地代理 (127.0.0.1:{mixed_port}) 拉取订阅均失败: 直连错误=[{direct_err:#}]; 代理错误=[{proxy_err:#}]"
                )),
            }
        }
    }
}

/// Persists a newly downloaded remote subscription into `profiles/{id}.yaml` and `ProfileConfig`.
pub fn persist_added_remote_profile(
    data_dir: &Path,
    profile_cfg: &mut ProfileConfig,
    name: &str,
    url: &str,
    fetched: FetchedSubscription,
) -> Result<(ProfileItem, bool)> {
    let id = generate_profile_id();
    let display_name = if name.trim().is_empty() {
        url::Url::parse(url.trim())
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_else(|| format!("订阅 {id}"))
    } else {
        name.trim().to_string()
    };

    let file_path = dirs::profile_file_path(data_dir, &id);
    dirs::atomic_write_str(&file_path, &fetched.yaml_content)?;

    let item = ProfileItem {
        id: id.clone(),
        name: display_name,
        profile_type: "remote".to_string(),
        url: Some(url.trim().to_string()),
        interval: None,
        updated: Some(now_unix_ms()),
        extra_info: fetched.sub_info.clone(),
        sub_info: fetched.sub_info,
        overrides: Vec::new(),
        unknown: BTreeMap::new(),
    };

    profile_cfg.items.push(item.clone());
    if profile_cfg.current.is_none() {
        profile_cfg.current = Some(id);
    }
    dirs::save_profile_config(data_dir, profile_cfg)?;

    Ok((item, fetched.used_local_proxy))
}

/// Downloads a new remote subscription, writes `profiles/{id}.yaml` atomically, and registers it in `ProfileConfig`.
pub async fn add_remote_profile(
    data_dir: &Path,
    profile_cfg: &mut ProfileConfig,
    name: &str,
    url: &str,
    params: &SubscriptionFetchParams<'_>,
) -> Result<(ProfileItem, bool)> {
    let fetched = fetch_remote_subscription(url, params).await?;
    persist_added_remote_profile(data_dir, profile_cfg, name, url, fetched)
}

/// Extracts saved Electron remote fetch metadata (`url`, `authToken`, `userAgent`,
/// `updateTimeout`, `useProxy`, and custom `headers` / linked `nodeSource` provider headers)
/// from a `ProfileItem`.
pub fn extract_remote_fetch_target_with_data_dir(
    item: &ProfileItem,
    global_user_agent: Option<&str>,
    data_dir: Option<&Path>,
) -> Option<RemoteProfileFetchTarget> {
    let safe_id = dirs::validate_safe_id(&item.id).ok()?.to_string();
    let url = item
        .url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())?
        .to_string();
    let auth_token = item
        .unknown
        .get("authToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let item_ua = item
        .unknown
        .get("userAgent")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let global_ua = global_user_agent.map(str::trim).filter(|s| !s.is_empty());
    let user_agent_override = item_ua.or(global_ua).map(str::to_string);
    let timeout_override_ms = item
        .unknown
        .get("updateTimeout")
        .and_then(Value::as_u64)
        .filter(|&secs| secs > 0)
        .map(|secs| secs.saturating_mul(1000));
    let prefer_proxy = item
        .unknown
        .get("useProxy")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let is_substore = item
        .unknown
        .get("substore")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut request_headers = if is_substore {
        Vec::new()
    } else {
        item.unknown
            .get("headers")
            .or_else(|| item.unknown.get("header"))
            .map(parse_custom_headers_value)
            .unwrap_or_default()
    };
    if !is_substore && request_headers.is_empty() {
        if let Some(dir) = data_dir {
            request_headers = extract_node_source_provider_headers(item, dir);
        }
    }

    Some(RemoteProfileFetchTarget {
        id: safe_id,
        url,
        auth_token,
        user_agent_override,
        timeout_override_ms,
        prefer_proxy,
        request_headers,
    })
}

/// Extracts saved Electron remote fetch metadata (`url`, `authToken`, `userAgent`, `updateTimeout`, `useProxy`)
/// from a `ProfileItem`.
pub fn extract_remote_fetch_target(
    item: &ProfileItem,
    global_user_agent: Option<&str>,
) -> Option<RemoteProfileFetchTarget> {
    extract_remote_fetch_target_with_data_dir(item, global_user_agent, None)
}

/// Validates `id` and resolves its remote subscription URL + saved auth/UA/header metadata from `profile_cfg`.
pub fn resolve_remote_fetch_target_with_data_dir(
    profile_cfg: &ProfileConfig,
    global_user_agent: Option<&str>,
    data_dir: Option<&Path>,
    id: &str,
) -> Result<RemoteProfileFetchTarget> {
    let safe_id = dirs::validate_safe_id(id)?;
    let item = profile_cfg
        .items
        .iter()
        .find(|p| p.id == safe_id)
        .with_context(|| format!("未找到 ID 为 '{safe_id}' 的订阅配置"))?;

    extract_remote_fetch_target_with_data_dir(item, global_user_agent, data_dir)
        .with_context(|| format!("订阅 '{}' 是本地配置，没有远程更新链接", item.name))
}

/// Validates `id` and resolves its remote subscription URL + saved auth/UA metadata from `profile_cfg`.
pub fn resolve_remote_fetch_target(
    profile_cfg: &ProfileConfig,
    global_user_agent: Option<&str>,
    id: &str,
) -> Result<RemoteProfileFetchTarget> {
    resolve_remote_fetch_target_with_data_dir(profile_cfg, global_user_agent, None, id)
}

/// Validates `id` and resolves its remote subscription URL from `profile_cfg`.
pub fn resolve_remote_profile_url(
    profile_cfg: &ProfileConfig,
    id: &str,
) -> Result<(String, String)> {
    let target = resolve_remote_fetch_target(profile_cfg, None, id)?;
    Ok((target.id, target.url))
}

/// Applies a downloaded subscription update to `profiles/{id}.yaml` and updates `ProfileConfig` in memory
/// (caller saves `profile_cfg` so batch updates only hit disk once).
pub fn apply_fetched_profile_update_in_memory(
    data_dir: &Path,
    profile_cfg: &mut ProfileConfig,
    id: &str,
    fetched: FetchedSubscription,
) -> Result<(String, bool)> {
    let safe_id = dirs::validate_safe_id(id)?;
    let idx = profile_cfg
        .items
        .iter()
        .position(|p| p.id == safe_id)
        .with_context(|| format!("未找到 ID 为 '{safe_id}' 的订阅配置"))?;

    let file_path = dirs::profile_file_path(data_dir, safe_id);
    dirs::atomic_write_str(&file_path, &fetched.yaml_content)?;

    let item = &mut profile_cfg.items[idx];
    item.updated = Some(now_unix_ms());
    if fetched.sub_info.is_some() {
        item.extra_info = fetched.sub_info.clone();
        item.sub_info = fetched.sub_info;
    }
    let name = item.name.clone();
    Ok((name, fetched.used_local_proxy))
}

/// Updates an existing remote profile in-place after validating synthesized Mihomo config with any local core binary.
pub async fn update_existing_profile(
    data_dir: &Path,
    profile_cfg: &mut ProfileConfig,
    id: &str,
    params: &SubscriptionFetchParams<'_>,
) -> Result<(String, bool)> {
    let app_cfg = dirs::load_or_init_app_config(data_dir).unwrap_or_default();
    let global_ua = app_cfg.extra.get("userAgent").and_then(Value::as_str);
    let target =
        resolve_remote_fetch_target_with_data_dir(profile_cfg, global_ua, Some(data_dir), id)?;
    let merged_headers = if params.request_headers.is_empty() {
        target.request_headers.as_slice()
    } else {
        params.request_headers
    };
    let merged_params = SubscriptionFetchParams {
        upstream_version: params.upstream_version,
        display_version: params.display_version,
        timeout_ms: target.timeout_override_ms.unwrap_or(params.timeout_ms),
        mixed_port: params.mixed_port,
        auth_token: params.auth_token.or(target.auth_token.as_deref()),
        user_agent_override: params
            .user_agent_override
            .or(target.user_agent_override.as_deref()),
        prefer_proxy: params.prefer_proxy || target.prefer_proxy,
        request_headers: merged_headers,
    };
    let fetched = fetch_remote_subscription(&target.url, &merged_params).await?;
    let safe_id = target.id;
    let mihomo_cfg = dirs::load_or_init_mihomo_config(data_dir).unwrap_or_default();
    let override_cfg = dirs::load_or_init_override_config(data_dir).unwrap_or_default();
    let work_dir = dirs::work_dir(data_dir);
    let _ = fs::create_dir_all(&work_dir);
    let staged_path = work_dir.join(format!(".staged-upd-{safe_id}.yaml"));
    let synth_res = crate::factory::compile_staged_profile_candidate(
        data_dir,
        &app_cfg,
        &mihomo_cfg,
        profile_cfg,
        &override_cfg,
        (&safe_id, &fetched.yaml_content),
        &staged_path,
    );
    if let Err(err) = synth_res {
        let _ = fs::remove_file(&staged_path);
        return Err(err);
    }
    if let Some(core_bin) = crate::manager::locate_core_binary(data_dir, app_cfg.core) {
        let preflight =
            crate::manager::validate_config_with_core(&core_bin, &work_dir, &staged_path).await;
        let _ = fs::remove_file(&staged_path);
        preflight?;
    } else {
        let _ = fs::remove_file(&staged_path);
    }

    let outcome = apply_fetched_profile_update_in_memory(data_dir, profile_cfg, &safe_id, fetched)?;
    dirs::save_profile_config(data_dir, profile_cfg)?;
    Ok(outcome)
}

/// Reads and validates a local YAML subscription file without persisting it yet.
pub fn read_and_validate_local_profile_file(source_path: &Path) -> Result<String> {
    let raw = fs::read_to_string(source_path)
        .with_context(|| format!("读取本地配置文件失败: {}", source_path.display()))?;
    let clean = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    validate_profile_yaml(clean)?;
    Ok(clean.to_string())
}

/// Imports a local YAML file into `profiles/{id}.yaml` and registers it in `ProfileConfig`.
pub fn import_local_profile(
    data_dir: &Path,
    profile_cfg: &mut ProfileConfig,
    name: &str,
    source_path: &Path,
) -> Result<ProfileItem> {
    let raw = fs::read_to_string(source_path)
        .with_context(|| format!("读取本地配置文件失败: {}", source_path.display()))?;
    let clean = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    validate_profile_yaml(clean)?;

    let id = generate_profile_id();
    let display_name = if name.trim().is_empty() {
        source_path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("本地配置")
            .to_string()
    } else {
        name.trim().to_string()
    };

    let dest_path = dirs::profile_file_path(data_dir, &id);
    dirs::atomic_write_str(&dest_path, clean)?;

    let item = ProfileItem {
        id: id.clone(),
        name: display_name,
        profile_type: "local".to_string(),
        url: None,
        interval: None,
        updated: Some(now_unix_ms()),
        extra_info: None,
        sub_info: None,
        overrides: Vec::new(),
        unknown: BTreeMap::new(),
    };

    profile_cfg.items.push(item.clone());
    if profile_cfg.current.is_none() {
        profile_cfg.current = Some(id);
    }
    dirs::save_profile_config(data_dir, profile_cfg)?;
    Ok(item)
}

/// Loads raw YAML text for editing `profiles/{id}.yaml`.
pub fn load_profile_raw_yaml(data_dir: &Path, id: &str) -> Result<String> {
    let safe_id = dirs::validate_safe_id(id)?;
    let path = dirs::profile_file_path(data_dir, safe_id);
    fs::read_to_string(&path).with_context(|| format!("读取订阅文件 {} 失败", path.display()))
}

/// Validates and atomically saves edited raw YAML into `profiles/{id}.yaml`.
pub fn save_profile_raw_yaml(
    data_dir: &Path,
    profile_cfg: &mut ProfileConfig,
    id: &str,
    yaml_content: &str,
) -> Result<()> {
    let safe_id = dirs::validate_safe_id(id)?;
    validate_profile_yaml(yaml_content)?;
    let path = dirs::profile_file_path(data_dir, safe_id);
    dirs::atomic_write_str(&path, yaml_content)?;

    if let Some(item) = profile_cfg.items.iter_mut().find(|p| p.id == safe_id) {
        item.updated = Some(now_unix_ms());
        dirs::save_profile_config(data_dir, profile_cfg)?;
    }
    Ok(())
}

/// Formats and prepends a quick rule into `rules/{current_or_default}.yaml` atomically.
pub fn add_quick_rule(
    data_dir: &Path,
    current_profile_id: Option<&str>,
    rule_type: &str,
    payload: &str,
    target: &str,
) -> Result<String> {
    let r_type = rule_type.trim().to_ascii_uppercase();
    let r_payload = payload.trim();
    let r_target = target.trim();

    if r_type.is_empty() || r_target.is_empty() {
        anyhow::bail!("规则类型和目标策略不能为空");
    }

    let formatted_rule = if r_type == "MATCH" {
        format!("MATCH,{r_target}")
    } else {
        if r_payload.is_empty() {
            anyhow::bail!("规则匹配内容 (payload) 不能为空");
        }
        format!("{r_type},{r_payload},{r_target}")
    };

    let rule_id = match current_profile_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw_id) => dirs::validate_safe_id(raw_id)?,
        None => "default",
    };
    let path = dirs::rule_file_path(data_dir, rule_id);

    let mut rule_file = if path.exists() {
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("读取现有规则覆写文件失败: {}", path.display()))?;
        parse_rule_override_yaml(&raw)?
    } else {
        RuleOverrideFile::default()
    };

    rule_file
        .prepend
        .retain(|existing| existing.trim() != formatted_rule);
    rule_file.prepend.insert(0, formatted_rule.clone());

    let serialized = serde_yaml_ng::to_string(&rule_file).context("序列化快捷规则文件失败")?;
    dirs::atomic_write_str(&path, &serialized)?;

    Ok(formatted_rule)
}

async fn download_override_once(
    client: &reqwest::Client,
    url: &str,
    resolved_ext: &str,
) -> Result<String> {
    let resp = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("请求远程覆写地址失败: {url}"))?;
    let status = resp.status();
    if !status.is_success() {
        anyhow::bail!("远程覆写服务器返回异常状态码: HTTP {status}");
    }
    let text = resp.text().await.context("读取远程覆写正文失败")?;
    let clean_text = text.strip_prefix('\u{feff}').unwrap_or(&text).to_string();
    if clean_text.trim().is_empty() {
        anyhow::bail!("远程覆写文件内容为空");
    }
    if resolved_ext == "js" {
        let head = clean_text
            .trim()
            .chars()
            .take(128)
            .collect::<String>()
            .to_ascii_lowercase();
        if head.starts_with("<!doctype html") || head.starts_with("<html") {
            anyhow::bail!("远程覆写响应为 HTML 网页而非有效的覆写脚本");
        }
    } else {
        crate::factory::validate_override_yaml(&clean_text)?;
    }
    Ok(clean_text)
}

/// Downloads a remote YAML or JS override file with automatic fallback through `127.0.0.1:{mixed_port}`.
/// Returns `(content, resolved_ext, used_local_proxy)`.
pub async fn fetch_remote_override(
    url: &str,
    ext_hint: Option<&str>,
    params: &SubscriptionFetchParams<'_>,
) -> Result<(String, String, bool)> {
    let trimmed_url = url.trim();
    let parsed_url = url::Url::parse(trimmed_url).context("远程覆写 URL 格式无效")?;
    if !matches!(parsed_url.scheme(), "http" | "https") {
        anyhow::bail!("仅支持 http:// 或 https:// 远程覆写链接");
    }

    let resolved_ext = match ext_hint.map(dirs::sanitize_override_ext) {
        Some(ext) => ext.to_string(),
        None => {
            if parsed_url.path().to_ascii_lowercase().ends_with(".js") {
                "js".to_string()
            } else {
                "yaml".to_string()
            }
        }
    };

    let ua = params
        .user_agent_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            build_subscription_user_agent(params.upstream_version, params.display_version)
        });
    let timeout = Duration::from_millis(params.timeout_ms.clamp(3_000, 120_000));
    let mixed_port = params.mixed_port;

    let direct_client = reqwest::Client::builder()
        .no_proxy()
        .user_agent(&ua)
        .timeout(timeout)
        .build()
        .context("初始化直连覆写下载客户端失败")?;

    match download_override_once(&direct_client, trimmed_url, &resolved_ext).await {
        Ok(content) => Ok((content, resolved_ext, false)),
        Err(direct_err) => {
            if mixed_port == 0 {
                return Err(direct_err);
            }
            let proxy_url = format!("http://127.0.0.1:{mixed_port}");
            let proxy = reqwest::Proxy::all(&proxy_url)
                .with_context(|| format!("构造本地回退代理 {proxy_url} 失败"))?;
            let proxy_client = reqwest::Client::builder()
                .proxy(proxy)
                .user_agent(&ua)
                .timeout(timeout)
                .build()
                .context("初始化代理回退覆写下载客户端失败")?;
            match download_override_once(&proxy_client, trimmed_url, &resolved_ext).await {
                Ok(content) => Ok((content, resolved_ext, true)),
                Err(proxy_err) => Err(anyhow::anyhow!(
                    "直连与本地代理 (127.0.0.1:{mixed_port}) 拉取远程覆写均失败: 直连错误=[{direct_err:#}]; 代理错误=[{proxy_err:#}]"
                )),
            }
        }
    }
}

const MIN_AUTO_UPDATE_INTERVAL_MS: u64 = 60_000;
const MAX_AUTO_UPDATE_TIMER_MS: u64 = 2_147_483_647;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CronFieldKind {
    Numeric,
    Month,
    DayOfWeek,
}

/// Standard 5-field local-time Cron schedule (`minute hour day_of_month month day_of_week`),
/// matching upstream Electron `profileUpdater.ts` (which rejects 6-field second-level expressions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiveFieldCron {
    minutes: [bool; 60],
    hours: [bool; 24],
    days_of_month: [bool; 32],
    months: [bool; 13],
    days_of_week: [bool; 7],
    dom_unrestricted: bool,
    dow_unrestricted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedProfileSchedule {
    Every { period: Duration, key: String },
    Cron { cron: FiveFieldCron, key: String },
}

impl ResolvedProfileSchedule {
    pub fn key(&self) -> &str {
        match self {
            Self::Every { key, .. } | Self::Cron { key, .. } => key,
        }
    }
}

fn parse_cron_atom(
    token: &str,
    kind: CronFieldKind,
    is_range_end_after_nonzero: bool,
) -> Option<u32> {
    if let Ok(v) = token.parse::<u32>() {
        return Some(v);
    }
    let upper = token.to_ascii_uppercase();
    match kind {
        CronFieldKind::Numeric => None,
        CronFieldKind::Month => match upper.as_str() {
            "JAN" => Some(1),
            "FEB" => Some(2),
            "MAR" => Some(3),
            "APR" => Some(4),
            "MAY" => Some(5),
            "JUN" => Some(6),
            "JUL" => Some(7),
            "AUG" => Some(8),
            "SEP" => Some(9),
            "OCT" => Some(10),
            "NOV" => Some(11),
            "DEC" => Some(12),
            _ => None,
        },
        CronFieldKind::DayOfWeek => match upper.as_str() {
            "SUN" => Some(if is_range_end_after_nonzero { 7 } else { 0 }),
            "MON" => Some(1),
            "TUE" => Some(2),
            "WED" => Some(3),
            "THU" => Some(4),
            "FRI" => Some(5),
            "SAT" => Some(6),
            _ => None,
        },
    }
}

fn parse_cron_field(
    raw: &str,
    min: u32,
    max: u32,
    kind: CronFieldKind,
    out: &mut [bool],
) -> Option<bool> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let unrestricted = trimmed == "*" || trimmed == "*/1";
    let default_end = if kind == CronFieldKind::DayOfWeek {
        6
    } else {
        max
    };

    let mut matched_any = false;
    for part in trimmed.split(',') {
        if part.is_empty() {
            return None;
        }
        let (range_part, step_opt) = match part.split_once('/') {
            Some((lhs, rhs)) => {
                if rhs.is_empty() || rhs.contains('/') {
                    return None;
                }
                let step = rhs.parse::<u32>().ok().filter(|&s| s > 0)?;
                (lhs, Some(step))
            }
            None => (part, None),
        };

        let (start, end, step) = if range_part == "*" {
            (min, default_end, step_opt.unwrap_or(1))
        } else if let Some((a_str, b_str)) = range_part.split_once('-') {
            if b_str.contains('-') {
                return None;
            }
            let start_v = parse_cron_atom(a_str, kind, false)?;
            let end_v = parse_cron_atom(b_str, kind, start_v > 0)?;
            if start_v < min || end_v > max || start_v > end_v {
                return None;
            }
            (start_v, end_v, step_opt.unwrap_or(1))
        } else {
            let v = parse_cron_atom(range_part, kind, false)?;
            if v < min || v > max {
                return None;
            }
            match step_opt {
                Some(step) => (v, default_end.max(v), step),
                None => (v, v, 1),
            }
        };

        let mut cur = start;
        while cur <= end {
            let idx = if kind == CronFieldKind::DayOfWeek {
                (cur % 7) as usize
            } else {
                cur as usize
            };
            if idx < out.len() {
                out[idx] = true;
                matched_any = true;
            }
            match cur.checked_add(step) {
                Some(next) => cur = next,
                None => break,
            }
        }
    }

    matched_any.then_some(unrestricted)
}

impl FiveFieldCron {
    pub fn parse(expr: &str) -> Option<Self> {
        let fields: Vec<&str> = expr.split_whitespace().collect();
        if fields.len() != 5 {
            return None;
        }

        let mut minutes = [false; 60];
        let mut hours = [false; 24];
        let mut days_of_month = [false; 32];
        let mut months = [false; 13];
        let mut days_of_week = [false; 7];

        let _ = parse_cron_field(fields[0], 0, 59, CronFieldKind::Numeric, &mut minutes)?;
        let _ = parse_cron_field(fields[1], 0, 23, CronFieldKind::Numeric, &mut hours)?;
        let dom_unrestricted =
            parse_cron_field(fields[2], 1, 31, CronFieldKind::Numeric, &mut days_of_month)?;
        let _ = parse_cron_field(fields[3], 1, 12, CronFieldKind::Month, &mut months)?;
        let dow_unrestricted =
            parse_cron_field(fields[4], 0, 7, CronFieldKind::DayOfWeek, &mut days_of_week)?;

        if !dom_unrestricted && dow_unrestricted {
            const MAX_DAYS_PER_MONTH: [u32; 13] =
                [0, 31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
            let has_reachable_calendar_day = (1usize..=12).any(|m| {
                months[m] && (1..=MAX_DAYS_PER_MONTH[m] as usize).any(|d| days_of_month[d])
            });
            if !has_reachable_calendar_day {
                return None;
            }
        }

        Some(Self {
            minutes,
            hours,
            days_of_month,
            months,
            days_of_week,
            dom_unrestricted,
            dow_unrestricted,
        })
    }

    fn matches_day(&self, dom: u32, dow_from_sunday: u32) -> bool {
        let dom_ok = self
            .days_of_month
            .get(dom as usize)
            .copied()
            .unwrap_or(false);
        let dow_ok = self
            .days_of_week
            .get((dow_from_sunday % 7) as usize)
            .copied()
            .unwrap_or(false);

        match (self.dom_unrestricted, self.dow_unrestricted) {
            (true, true) => true,
            (true, false) => dow_ok,
            (false, true) => dom_ok,
            (false, false) => dom_ok || dow_ok,
        }
    }

    /// Computes the next local fire instant strictly after `after`.
    pub fn next_fire_after(
        &self,
        after: chrono::DateTime<chrono::Local>,
    ) -> Option<chrono::DateTime<chrono::Local>> {
        use chrono::{
            Datelike, Duration as ChronoDuration, Local, LocalResult, NaiveDate, TimeZone, Timelike,
        };

        let mut cur = (after.naive_local() + ChronoDuration::minutes(1))
            .with_second(0)?
            .with_nanosecond(0)?;
        let max_year = cur.year() + 4;

        loop {
            if cur.year() > max_year {
                return None;
            }

            if !self.months[cur.month() as usize] {
                let (ny, nm) = if cur.month() == 12 {
                    (cur.year() + 1, 1)
                } else {
                    (cur.year(), cur.month() + 1)
                };
                cur = NaiveDate::from_ymd_opt(ny, nm, 1)?.and_hms_opt(0, 0, 0)?;
                continue;
            }

            let dow = cur.weekday().num_days_from_sunday();
            if !self.matches_day(cur.day(), dow) {
                cur = cur.date().succ_opt()?.and_hms_opt(0, 0, 0)?;
                continue;
            }

            if !self.hours[cur.hour() as usize] {
                cur = cur.with_minute(0)? + ChronoDuration::hours(1);
                continue;
            }

            if !self.minutes[cur.minute() as usize] {
                cur += ChronoDuration::minutes(1);
                continue;
            }

            match Local.from_local_datetime(&cur) {
                LocalResult::Single(dt) if dt > after => return Some(dt),
                LocalResult::Ambiguous(early, late) => {
                    if early > after {
                        return Some(early);
                    }
                    if late > after {
                        return Some(late);
                    }
                }
                _ => {}
            }
            cur += ChronoDuration::minutes(1);
        }
    }
}

/// Resolves the background auto-update schedule for a remote `ProfileItem`, matching upstream
/// `src/main/core/profileUpdater.ts` (`autoUpdate: true` + positive minutes or 5-field cron).
pub fn resolve_profile_update_schedule(
    item: &ProfileItem,
) -> Option<(String, ResolvedProfileSchedule)> {
    if !item.profile_type.eq_ignore_ascii_case("remote") || !item.auto_update_enabled() {
        return None;
    }
    let safe_id = dirs::validate_safe_id(&item.id).ok()?.to_string();
    let url = item
        .url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())?;
    let interval = item.interval.as_ref()?;

    match interval {
        cp_types::ProfileInterval::Minutes(mins) => {
            if *mins == 0 {
                return None;
            }
            let delay_ms = mins
                .saturating_mul(60_000)
                .clamp(MIN_AUTO_UPDATE_INTERVAL_MS, MAX_AUTO_UPDATE_TIMER_MS);
            Some((
                safe_id,
                ResolvedProfileSchedule::Every {
                    period: Duration::from_millis(delay_ms),
                    key: format!("every:{delay_ms}:{url}"),
                },
            ))
        }
        cp_types::ProfileInterval::Cron(raw_expr) => {
            let trimmed = raw_expr.trim();
            let cron = FiveFieldCron::parse(trimmed)?;
            Some((
                safe_id,
                ResolvedProfileSchedule::Cron {
                    cron,
                    key: format!("cron:{trimmed}:{url}"),
                },
            ))
        }
    }
}
