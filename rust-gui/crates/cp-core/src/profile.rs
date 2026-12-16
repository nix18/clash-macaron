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
}

async fn download_once(
    client: &reqwest::Client,
    url: &str,
) -> Result<(String, Option<SubscriptionUserInfo>)> {
    let resp = client
        .get(url)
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

    let ua = build_subscription_user_agent(params.upstream_version, params.display_version);
    let timeout = Duration::from_millis(params.timeout_ms.clamp(3_000, 120_000));
    let mixed_port = params.mixed_port;

    let direct_client = reqwest::Client::builder()
        .no_proxy()
        .user_agent(&ua)
        .timeout(timeout)
        .build()
        .context("初始化直连 HTTP 客户端失败")?;

    match download_once(&direct_client, trimmed_url).await {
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

            let proxy = reqwest::Proxy::all(&proxy_url)
                .with_context(|| format!("构造本地回退代理 {proxy_url} 失败"))?;
            let proxy_client = reqwest::Client::builder()
                .proxy(proxy)
                .user_agent(&ua)
                .timeout(timeout)
                .build()
                .context("初始化代理回退 HTTP 客户端失败")?;

            match download_once(&proxy_client, trimmed_url).await {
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

/// Validates `id` and resolves its remote subscription URL from `profile_cfg`.
pub fn resolve_remote_profile_url(
    profile_cfg: &ProfileConfig,
    id: &str,
) -> Result<(String, String)> {
    let safe_id = dirs::validate_safe_id(id)?;
    let item = profile_cfg
        .items
        .iter()
        .find(|p| p.id == safe_id)
        .with_context(|| format!("未找到 ID 为 '{safe_id}' 的订阅配置"))?;

    let url = item
        .url
        .clone()
        .filter(|u| !u.trim().is_empty())
        .with_context(|| format!("订阅 '{}' 是本地配置，没有远程更新链接", item.name))?;

    Ok((safe_id.to_string(), url))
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
    let (safe_id, url) = resolve_remote_profile_url(profile_cfg, id)?;
    let fetched = fetch_remote_subscription(&url, params).await?;

    let app_cfg = dirs::load_or_init_app_config(data_dir).unwrap_or_default();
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
