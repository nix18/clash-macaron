use crate::dirs;
use anyhow::{Context, Result};
use cp_types::{AppConfig, ControledMihomoConfig, CoreVariant, OverrideConfig, ProfileConfig};
use serde::{Deserialize, Serialize};
use serde_yaml_ng::{Mapping, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

const SMART_OVERRIDE_ID: &str = "smart-core-override";

fn ykey(s: &str) -> Value {
    Value::String(s.to_string())
}

fn trim_angle_wrap(raw: &str) -> &str {
    if raw.starts_with('<') && raw.ends_with('>') && raw.len() >= 2 {
        &raw[1..raw.len() - 1]
    } else {
        raw
    }
}

/// Deeply merges `patch` into `target`, supporting upstream Clash Party override modifiers:
/// - `<key>` wrapper unwrapping
/// - `key!` forced object replacement
/// - `+key` sequence prepend (when `is_override == true`)
/// - `key+` sequence append (when `is_override == true`)
pub fn deep_merge_yaml(target: &mut Value, patch: Value, is_override: bool) {
    let Value::Mapping(patch_map) = patch else {
        *target = patch;
        return;
    };

    if !matches!(target, Value::Mapping(_)) {
        *target = Value::Mapping(Mapping::new());
    }
    let Value::Mapping(target_map) = target else {
        return;
    };

    for (raw_k, v) in patch_map {
        let Some(key_str) = raw_k.as_str() else {
            target_map.insert(raw_k, v);
            continue;
        };

        match v {
            Value::Mapping(sub_patch) => {
                if let Some(stripped) = key_str.strip_suffix('!') {
                    let clean_key = trim_angle_wrap(stripped);
                    target_map.insert(ykey(clean_key), Value::Mapping(sub_patch));
                } else {
                    let clean_key = trim_angle_wrap(key_str);
                    let entry = target_map
                        .entry(ykey(clean_key))
                        .or_insert_with(|| Value::Mapping(Mapping::new()));
                    deep_merge_yaml(entry, Value::Mapping(sub_patch), is_override);
                }
            }
            Value::Sequence(patch_seq) => {
                if is_override && key_str.starts_with('+') && key_str.len() > 1 {
                    let clean_key = trim_angle_wrap(&key_str[1..]);
                    let mut combined = patch_seq;
                    if let Some(Value::Sequence(existing)) = target_map.remove(clean_key) {
                        combined.extend(existing);
                    }
                    target_map.insert(ykey(clean_key), Value::Sequence(combined));
                } else if is_override && key_str.ends_with('+') && key_str.len() > 1 {
                    let clean_key = trim_angle_wrap(&key_str[..key_str.len() - 1]);
                    let mut combined = match target_map.remove(clean_key) {
                        Some(Value::Sequence(existing)) => existing,
                        _ => Vec::new(),
                    };
                    combined.extend(patch_seq);
                    target_map.insert(ykey(clean_key), Value::Sequence(combined));
                } else {
                    let clean_key = trim_angle_wrap(key_str);
                    target_map.insert(ykey(clean_key), Value::Sequence(patch_seq));
                }
            }
            scalar => {
                let clean_key = trim_angle_wrap(key_str);
                target_map.insert(ykey(clean_key), scalar);
            }
        }
    }
}

/// Builds a minimal valid Mihomo skeleton with `DIRECT` and `GLOBAL`-compatible group when no profile is active.
pub fn build_skeleton_profile() -> Value {
    let mut root = Mapping::new();
    root.insert(ykey("proxies"), Value::Sequence(Vec::new()));

    let mut proxy_group = Mapping::new();
    proxy_group.insert(ykey("name"), ykey("PROXY"));
    proxy_group.insert(ykey("type"), ykey("select"));
    proxy_group.insert(
        ykey("proxies"),
        Value::Sequence(vec![ykey("DIRECT"), ykey("REJECT")]),
    );

    root.insert(
        ykey("proxy-groups"),
        Value::Sequence(vec![Value::Mapping(proxy_group)]),
    );
    root.insert(ykey("rules"), Value::Sequence(vec![ykey("MATCH,DIRECT")]));
    Value::Mapping(root)
}

fn parse_active_profile_yaml(raw: &str, label: &str) -> Result<Value> {
    if raw.trim().is_empty() {
        anyhow::bail!("订阅配置 '{}' 内容为空", label);
    }
    let parsed: Value =
        serde_yaml_ng::from_str(raw).with_context(|| format!("解析订阅 YAML '{}' 失败", label))?;
    match parsed {
        Value::Mapping(_) => Ok(parsed),
        _ => anyhow::bail!("订阅配置 '{}' 顶层必须是 YAML 映射对象", label),
    }
}

fn load_base_profile(data_dir: &Path, profile_cfg: &ProfileConfig) -> Result<Value> {
    let Some(raw_id) = profile_cfg
        .current
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        // Match upstream Electron `getProfileStr(undefined)`: load `profiles/default.yaml` when it
        // exists on disk, falling back to the built-in skeleton only if no default file is present.
        let default_path = dirs::profile_file_path(data_dir, "default");
        if default_path.exists() {
            let raw = fs::read_to_string(&default_path)
                .with_context(|| format!("读取默认订阅文件失败: {}", default_path.display()))?;
            return parse_active_profile_yaml(&raw, &default_path.display().to_string());
        }
        return Ok(build_skeleton_profile());
    };

    let current_id = dirs::validate_safe_id(raw_id)?;
    let path = dirs::profile_file_path(data_dir, current_id);
    if current_id == "default" && !path.exists() {
        return Ok(build_skeleton_profile());
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("读取当前激活订阅文件失败: {}", path.display()))?;
    parse_active_profile_yaml(&raw, &path.display().to_string())
}

fn collect_ordered_override_ids(
    profile_cfg: &ProfileConfig,
    override_cfg: &OverrideConfig,
) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ordered = Vec::new();

    for item in &override_cfg.items {
        if item.global && item.id != SMART_OVERRIDE_ID && seen.insert(item.id.clone()) {
            ordered.push(item.id.clone());
        }
    }

    if let Some(current_id) = profile_cfg.current.as_deref() {
        if let Some(profile_item) = profile_cfg.items.iter().find(|p| p.id == current_id) {
            for ov_id in &profile_item.overrides {
                if ov_id != SMART_OVERRIDE_ID && seen.insert(ov_id.clone()) {
                    ordered.push(ov_id.clone());
                }
            }
        }
    }

    ordered
}

fn apply_yaml_overrides(
    data_dir: &Path,
    doc: &mut Value,
    override_ids: &[String],
    override_cfg: &OverrideConfig,
) -> Result<()> {
    for ov_id in override_ids {
        let safe_ov_id = dirs::validate_safe_id(ov_id)?;
        let item_opt = override_cfg.items.iter().find(|i| i.id == safe_ov_id);
        if let Some(item) = item_opt {
            let ext_lower = item.ext.trim_start_matches('.').to_ascii_lowercase();
            if ext_lower != "yaml" && ext_lower != "yml" {
                tracing::debug!(
                    override_id = %safe_ov_id,
                    ext = %item.ext,
                    "skipping non-YAML override item in native engine"
                );
                continue;
            }
        }

        let configured_ext = item_opt.map(|i| i.ext.as_str()).unwrap_or("yaml");
        let target_path =
            dirs::resolve_existing_override_path(data_dir, safe_ov_id, configured_ext);
        if !target_path.exists() {
            continue;
        }

        let Ok(raw) = fs::read_to_string(&target_path) else {
            continue;
        };
        if raw.trim().is_empty() {
            continue;
        }
        if let Ok(patch @ Value::Mapping(_)) = serde_yaml_ng::from_str::<Value>(&raw) {
            deep_merge_yaml(doc, patch, true);
        }
    }
    Ok(())
}

fn deserialize_null_str_vec<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<String>, D::Error> {
    Ok(Option::<Vec<String>>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RuleOverrideFile {
    #[serde(default, deserialize_with = "deserialize_null_str_vec")]
    pub prepend: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_str_vec")]
    pub append: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_str_vec")]
    pub delete: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Validates that a YAML override text is either blank/empty or parses into a valid YAML Mapping
/// (rejecting HTML error responses or non-mapping scalars/sequences).
pub fn validate_override_yaml(yaml_text: &str) -> Result<()> {
    let trimmed = yaml_text.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let head_lower = trimmed
        .chars()
        .take(128)
        .collect::<String>()
        .to_ascii_lowercase();
    if head_lower.starts_with("<!doctype html") || head_lower.starts_with("<html") {
        anyhow::bail!("覆写响应为 HTML 网页而非有效的 YAML 覆写配置");
    }

    let parsed: Value =
        serde_yaml_ng::from_str(trimmed).context("覆写 YAML 语法解析失败，请检查缩进或格式")?;
    match parsed {
        Value::Null | Value::Mapping(_) => Ok(()),
        _ => anyhow::bail!("YAML 覆写根节点必须是键值映射对象 (Mapping)"),
    }
}

/// Loads per-profile custom rules (`rules/{profile_id}.yaml`), returning empty lists if absent.
pub fn load_profile_custom_rules(
    data_dir: &Path,
    profile_id: &str,
) -> Result<cp_types::ProfileCustomRules> {
    let trimmed = profile_id.trim();
    let safe_id = if trimmed.is_empty() {
        "default"
    } else {
        dirs::validate_safe_id(trimmed)?
    };
    let path = dirs::custom_rules_file_path(data_dir, safe_id);
    if !path.exists() {
        return Ok(cp_types::ProfileCustomRules::default());
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("读取自定义规则文件失败: {}", path.display()))?;
    let parsed = parse_rule_override_yaml(&raw)?;
    Ok(cp_types::ProfileCustomRules {
        prepend: parsed.prepend,
        append: parsed.append,
        delete: parsed.delete,
    })
}

/// Atomically persists per-profile custom rules into `rules/{profile_id}.yaml`, preserving any unknown keys.
pub fn save_profile_custom_rules(
    data_dir: &Path,
    profile_id: &str,
    rules: &cp_types::ProfileCustomRules,
) -> Result<cp_types::ProfileCustomRules> {
    let trimmed = profile_id.trim();
    let safe_id = if trimmed.is_empty() {
        "default"
    } else {
        dirs::validate_safe_id(trimmed)?
    };
    let path = dirs::custom_rules_file_path(data_dir, safe_id);
    let existing_extra = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| parse_rule_override_yaml(&raw).ok())
        .map(|f| f.extra)
        .unwrap_or_default();

    let clean_vec = |items: &[String]| -> Vec<String> {
        items
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    };
    let cleaned = cp_types::ProfileCustomRules {
        prepend: clean_vec(&rules.prepend),
        append: clean_vec(&rules.append),
        delete: clean_vec(&rules.delete),
    };
    let file_obj = RuleOverrideFile {
        prepend: cleaned.prepend.clone(),
        append: cleaned.append.clone(),
        delete: cleaned.delete.clone(),
        extra: existing_extra,
    };
    let serialized = serde_yaml_ng::to_string(&file_obj).context("序列化自定义规则文件失败")?;
    dirs::atomic_write_str(&path, &serialized)?;
    Ok(cleaned)
}

/// Parses `rules/{id}.yaml` losslessly, supporting both Mapping (`prepend`/`append`/`delete`)
/// and top-level Sequence (`- DOMAIN,example.com,PROXY`) formats without discarding existing rules.
pub fn parse_rule_override_yaml(raw: &str) -> Result<RuleOverrideFile> {
    if raw.trim().is_empty() {
        return Ok(RuleOverrideFile::default());
    }
    let parsed_val: Value =
        serde_yaml_ng::from_str(raw).context("解析规则覆写 YAML 失败，拒绝覆盖原文件")?;
    match parsed_val {
        Value::Null => Ok(RuleOverrideFile::default()),
        Value::Mapping(_) => serde_yaml_ng::from_value::<RuleOverrideFile>(parsed_val)
            .context("规则覆写映射结构无效"),
        Value::Sequence(seq) => {
            let mut prepend = Vec::with_capacity(seq.len());
            for item in seq {
                match item {
                    Value::String(s) => prepend.push(s),
                    Value::Sequence(parts) => {
                        let joined: Vec<&str> = parts.iter().filter_map(Value::as_str).collect();
                        if joined.len() == parts.len() && !joined.is_empty() {
                            prepend.push(joined.join(","));
                        } else {
                            anyhow::bail!("规则列表包含非字符串规则项，拒绝覆盖原文件");
                        }
                    }
                    Value::Null => {}
                    _ => anyhow::bail!("规则列表包含不支持的元素类型，拒绝覆盖原文件"),
                }
            }
            Ok(RuleOverrideFile {
                prepend,
                ..Default::default()
            })
        }
        _ => anyhow::bail!("规则覆写文件顶层必须是 YAML 映射或规则序列"),
    }
}

fn process_rules_with_offset(
    rule_strings: &[String],
    current_rules: &[String],
    is_append: bool,
) -> (Vec<String>, Vec<String>) {
    let mut normal_rules = Vec::new();
    let mut rules = current_rules.to_vec();

    for rule_str in rule_strings {
        let trimmed = rule_str.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split(',').collect();
        if parts.len() >= 3 {
            if let Ok(offset) = parts[0].trim().parse::<usize>() {
                let actual_rule = parts[1..].join(",");
                let pos = if is_append {
                    rules.len().saturating_sub(offset.min(rules.len()))
                } else {
                    offset.min(rules.len())
                };
                rules.insert(pos, actual_rule);
                continue;
            }
        }
        normal_rules.push(trimmed.to_string());
    }

    (normal_rules, rules)
}

fn apply_rule_file_injection(
    data_dir: &Path,
    current_id: Option<&str>,
    doc: &mut Value,
) -> Result<()> {
    let id = match current_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw_id) => dirs::validate_safe_id(raw_id)?,
        None => "default",
    };
    let path = dirs::rule_file_path(data_dir, id);
    if !path.exists() {
        return Ok(());
    }

    let Ok(raw) = fs::read_to_string(&path) else {
        return Ok(());
    };
    if raw.trim().is_empty() {
        return Ok(());
    }

    let Ok(rule_data) = parse_rule_override_yaml(&raw) else {
        return Ok(());
    };

    let Value::Mapping(map) = doc else {
        return Ok(());
    };

    let mut rules: Vec<String> = match map.get("rules") {
        Some(Value::Sequence(seq)) => seq
            .iter()
            .filter_map(|item| match item {
                Value::String(s) => Some(s.clone()),
                Value::Sequence(parts) => {
                    let joined: Vec<&str> = parts.iter().filter_map(Value::as_str).collect();
                    (!joined.is_empty()).then(|| joined.join(","))
                }
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };

    if !rule_data.prepend.is_empty() {
        let (prepend_normal, inserted) =
            process_rules_with_offset(&rule_data.prepend, &rules, false);
        let mut next = prepend_normal;
        next.extend(inserted);
        rules = next;
    }

    if !rule_data.append.is_empty() {
        let (append_normal, inserted) = process_rules_with_offset(&rule_data.append, &rules, true);
        let mut next = inserted;
        next.extend(append_normal);
        rules = next;
    }

    if !rule_data.delete.is_empty() {
        let delete_set: HashSet<&str> = rule_data.delete.iter().map(String::as_str).collect();
        rules.retain(|r| !delete_set.contains(r.as_str()));
    }

    map.insert(
        ykey("rules"),
        Value::Sequence(rules.into_iter().map(Value::String).collect()),
    );
    Ok(())
}

/// Applies Smart Core group conversion when `core == MihomoSmart && enable_smart_override`.
/// Converts `url-test` / `load-balance` groups into `type: smart` and injects
/// `uselightgbm`, `collectdata`, and `strategy`.
pub fn apply_smart_core_override(doc: &mut Value, app_cfg: &AppConfig) {
    if app_cfg.core != CoreVariant::MihomoSmart || !app_cfg.enable_smart_override {
        return;
    }

    let Value::Mapping(root) = doc else {
        return;
    };

    let profile_entry = root
        .entry(ykey("profile"))
        .or_insert_with(|| Value::Mapping(Mapping::new()));
    if let Value::Mapping(profile_map) = profile_entry {
        profile_map
            .entry(ykey("smart-collector-size"))
            .or_insert_with(|| Value::Number(100.into()));
    }

    let Some(Value::Sequence(groups)) = root.get_mut("proxy-groups") else {
        return;
    };

    let strategy_str = app_cfg.smart_core_strategy.as_str();
    for group_val in groups.iter_mut() {
        let Value::Mapping(group_map) = group_val else {
            continue;
        };
        let Some(group_type) = group_map.get("type").and_then(Value::as_str) else {
            continue;
        };

        let lower = group_type.trim().to_ascii_lowercase();
        if lower == "url-test" || lower == "load-balance" || lower == "smart" {
            group_map.insert(ykey("type"), ykey("smart"));
            group_map.insert(
                ykey("uselightgbm"),
                Value::Bool(app_cfg.smart_core_use_light_gbm),
            );
            group_map.insert(
                ykey("collectdata"),
                Value::Bool(app_cfg.smart_core_collect_data),
            );
            group_map.insert(ykey("strategy"), ykey(strategy_str));
            group_map.remove("expected-status");
        }
    }
}

fn extract_route_excludes(doc: &Value) -> Vec<String> {
    let Some(tun) = doc
        .as_mapping()
        .and_then(|m| m.get("tun"))
        .and_then(Value::as_mapping)
    else {
        return Vec::new();
    };
    tun.get("route-exclude-address")
        .and_then(Value::as_sequence)
        .map(|seq| {
            seq.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn parse_proxy_ip_literal(server: &str) -> Option<IpAddr> {
    let trimmed = server.trim();
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Some(ip);
    }
    trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .and_then(|inner| inner.parse::<IpAddr>().ok())
}

fn collect_dns_fake_ip_bypass(app_cfg: &AppConfig) -> Vec<String> {
    let mut entries: Vec<String> = app_cfg
        .dns_fake_ip_bypass
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if entries.is_empty() {
        if let Some(seq) = app_cfg
            .extra
            .get("dnsFakeIpBypass")
            .and_then(Value::as_sequence)
        {
            entries = seq
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
        }
    }
    entries
        .into_iter()
        .filter(|entry| !cp_types::is_wildcard_all_dns_token(entry))
        .collect()
}

fn parse_nameserver_policy_value(val: &Value) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    let Some(map) = val.as_mapping() else {
        return out;
    };
    for (k, v) in map {
        let Some(key) = k.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let servers: Vec<String> = match v {
            Value::String(s) => {
                let t = s.trim();
                if t.is_empty() {
                    Vec::new()
                } else {
                    vec![t.to_string()]
                }
            }
            Value::Sequence(seq) => seq
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect(),
            _ => Vec::new(),
        };
        if !servers.is_empty() {
            out.insert(key.to_string(), servers);
        }
    }
    out
}

fn extract_controlled_nameserver_policy(
    mihomo_cfg: &ControledMihomoConfig,
) -> BTreeMap<String, Vec<String>> {
    if let Some(dns) = mihomo_cfg.dns.as_ref() {
        let mut typed = BTreeMap::new();
        for (k, vals) in &dns.nameserver_policy {
            let key = k.trim();
            if key.is_empty() {
                continue;
            }
            let servers: Vec<String> = vals
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            if !servers.is_empty() {
                typed.insert(key.to_string(), servers);
            }
        }
        if !typed.is_empty() {
            return typed;
        }
        if let Some(raw_extra) = dns.extra.get("nameserver-policy") {
            let parsed = parse_nameserver_policy_value(raw_extra);
            if !parsed.is_empty() {
                return parsed;
            }
        }
    }
    if let Some(raw_extra) = mihomo_cfg
        .extra
        .get("dns")
        .and_then(Value::as_mapping)
        .and_then(|d| d.get("nameserver-policy"))
    {
        return parse_nameserver_policy_value(raw_extra);
    }
    BTreeMap::new()
}

fn merge_controlled_mihomo_config(
    doc: &mut Value,
    app_cfg: &AppConfig,
    mihomo_cfg: &ControledMihomoConfig,
) -> Result<()> {
    let prior_excludes = extract_route_excludes(doc);

    let control_dns = app_cfg
        .extra
        .get("controlDns")
        .and_then(Value::as_bool)
        .unwrap_or(app_cfg.control_dns);
    let control_sniff = app_cfg
        .extra
        .get("controlSniff")
        .and_then(Value::as_bool)
        .unwrap_or(app_cfg.control_sniff);
    let use_ns_policy = app_cfg
        .extra
        .get("useNameserverPolicy")
        .and_then(Value::as_bool)
        .unwrap_or(app_cfg.use_nameserver_policy);

    let mut controlled_val = serde_yaml_ng::to_value(mihomo_cfg)
        .context("failed to convert ControledMihomoConfig to YAML Value")?;

    let mut disable_ext_ctl = false;
    if let Value::Mapping(ref mut ctrl_map) = controlled_val {
        if !control_dns {
            ctrl_map.remove("dns");
            ctrl_map.remove("hosts");
        } else {
            if !ctrl_map.contains_key("dns") {
                if let Ok(default_dns) =
                    serde_yaml_ng::to_value(cp_types::MihomoDnsConfig::default())
                {
                    ctrl_map.insert(ykey("dns"), default_dns);
                }
            }
            if !use_ns_policy {
                if let Some(Value::Mapping(dns_map)) = ctrl_map.get_mut("dns") {
                    dns_map.remove("nameserver-policy");
                }
            }
        }

        if !control_sniff {
            ctrl_map.remove("sniffer");
        }

        disable_ext_ctl = match ctrl_map.get("external-controller") {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) => s.trim().is_empty(),
            _ => false,
        };
        if disable_ext_ctl {
            ctrl_map.remove("external-controller");
        }

        if matches!(ctrl_map.get("secret"), Some(Value::Null)) {
            ctrl_map.remove("secret");
        }
    }

    deep_merge_yaml(doc, controlled_val, false);

    if let Value::Mapping(root) = doc {
        // Upstream parity (`src/main/core/factory.ts:253-261`): when local HTTP external-controller
        // is empty/disabled, strip any `external-controller` / `external-ui` inherited from the subscription
        // so an unauthenticated or unexpected TCP listener (e.g. `0.0.0.0:9090`) is never exposed.
        if disable_ext_ctl {
            root.remove("external-controller");
            root.remove("external-controller-tls");
            root.remove("external-controller-cors");
            root.remove("external-ui");
            root.remove("external-ui-url");
        } else if root
            .get("external-ui")
            .and_then(Value::as_str)
            .is_some_and(|s| s.trim().is_empty())
        {
            root.remove("external-ui");
            root.remove("external-ui-url");
        }
        // Deduplicate & preserve `tun.route-exclude-address` from both profile/overrides and controlled config
        if !prior_excludes.is_empty() {
            let after_excludes = root
                .get("tun")
                .and_then(Value::as_mapping)
                .and_then(|t| t.get("route-exclude-address"))
                .and_then(Value::as_sequence)
                .map(|seq| {
                    seq.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();

            let mut seen = HashSet::new();
            let mut merged_excludes = Vec::new();
            for addr in prior_excludes.into_iter().chain(after_excludes) {
                let key = addr.trim().to_ascii_lowercase();
                if !key.is_empty() && seen.insert(key) {
                    merged_excludes.push(Value::String(addr));
                }
            }
            if let Some(Value::Mapping(tun_map)) = root.get_mut("tun") {
                tun_map.insert(
                    ykey("route-exclude-address"),
                    Value::Sequence(merged_excludes),
                );
            }
        }

        // Upstream compatibility: when `controlDns == false` and profile DNS is not enabled,
        // clear `tun.dns-hijack` to `[]` so TUN does not hijack DNS into a disabled resolver.
        let dns_enabled = root
            .get("dns")
            .and_then(Value::as_mapping)
            .and_then(|d| d.get("enable"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !control_dns && !dns_enabled {
            if let Some(Value::Mapping(tun_map)) = root.get_mut("tun") {
                tun_map.insert(ykey("dns-hijack"), Value::Sequence(Vec::new()));
            }
        } else if dns_enabled {
            let bypass_entries = collect_dns_fake_ip_bypass(app_cfg);
            let additive_policy = if use_ns_policy && !control_dns {
                extract_controlled_nameserver_policy(mihomo_cfg)
            } else {
                BTreeMap::new()
            };

            if let Some(Value::Mapping(dns_map)) = root.get_mut("dns") {
                // Additive Fake-IP bypass merge (applies regardless of `control_dns`,
                // ONLY when `fake-ip-filter-mode` is unset/empty or `blacklist`;
                // `whitelist` inverts semantics and `rule` requires Mihomo rule syntax).
                let is_blacklist_mode = match dns_map
                    .get("fake-ip-filter-mode")
                    .and_then(Value::as_str)
                    .map(str::trim)
                {
                    None | Some("") => true,
                    Some(mode) => mode.eq_ignore_ascii_case("blacklist"),
                };
                if !bypass_entries.is_empty() && is_blacklist_mode {
                    let mut seq = match dns_map.get("fake-ip-filter") {
                        Some(Value::Sequence(existing)) => existing.clone(),
                        _ => Vec::new(),
                    };
                    let mut seen: HashSet<String> = seq
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty())
                        .collect();
                    for entry in bypass_entries {
                        if seen.insert(entry.to_ascii_lowercase()) {
                            seq.push(Value::String(entry));
                        }
                    }
                    dns_map.insert(ykey("fake-ip-filter"), Value::Sequence(seq));
                }

                // Additive `nameserver-policy` merge when `use_ns_policy && !control_dns`:
                // preserves existing subscription keys (e.g. `+.ts.net`), replacing any
                // case-insensitive collision so user policy wins unambiguously.
                if !additive_policy.is_empty() {
                    let policy_entry = dns_map
                        .entry(ykey("nameserver-policy"))
                        .or_insert_with(|| Value::Mapping(Mapping::new()));
                    if !matches!(policy_entry, Value::Mapping(_)) {
                        *policy_entry = Value::Mapping(Mapping::new());
                    }
                    if let Value::Mapping(policy_map) = policy_entry {
                        for (domain, servers) in additive_policy {
                            let stale_keys: Vec<Value> = policy_map
                                .keys()
                                .filter(|k| {
                                    k.as_str().is_some_and(|existing| {
                                        existing.eq_ignore_ascii_case(&domain)
                                    })
                                })
                                .cloned()
                                .collect();
                            for stale in stale_keys {
                                policy_map.remove(&stale);
                            }
                            let yaml_val = if servers.len() == 1 {
                                Value::String(servers.into_iter().next().unwrap())
                            } else {
                                Value::Sequence(servers.into_iter().map(Value::String).collect())
                            };
                            policy_map.insert(ykey(&domain), yaml_val);
                        }
                    }
                }
            }
        }

        // Upstream compatibility: drop empty `lan-allowed-ips` sequence so Mihomo doesn't block all LAN IPs.
        if root
            .get("lan-allowed-ips")
            .and_then(Value::as_sequence)
            .is_some_and(Vec::is_empty)
        {
            root.remove("lan-allowed-ips");
        }

        // Smart Core + TUN anti-loopback: exclude literal proxy server IPv4/32 and IPv6/128 addresses.
        let tun_enabled = root
            .get("tun")
            .and_then(Value::as_mapping)
            .and_then(|t| t.get("enable"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if app_cfg.core == CoreVariant::MihomoSmart && app_cfg.enable_smart_override && tun_enabled
        {
            let mut proxy_cidrs = Vec::new();
            if let Some(proxies) = root.get("proxies").and_then(Value::as_sequence) {
                for proxy in proxies {
                    if let Some(ip) = proxy
                        .as_mapping()
                        .and_then(|m| m.get("server"))
                        .and_then(Value::as_str)
                        .and_then(parse_proxy_ip_literal)
                    {
                        let cidr = match ip {
                            IpAddr::V4(v4) => format!("{v4}/32"),
                            IpAddr::V6(v6) => format!("{v6}/128"),
                        };
                        proxy_cidrs.push(cidr);
                    }
                }
            }

            if !proxy_cidrs.is_empty() {
                if let Some(Value::Mapping(tun_map)) = root.get_mut("tun") {
                    let existing: Vec<String> = tun_map
                        .get("route-exclude-address")
                        .and_then(Value::as_sequence)
                        .map(|seq| {
                            seq.iter()
                                .filter_map(|v| v.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    let mut seen = HashSet::new();
                    let mut combined = Vec::new();
                    for addr in existing.into_iter().chain(proxy_cidrs) {
                        let key = addr.trim().to_ascii_lowercase();
                        if !key.is_empty() && seen.insert(key) {
                            combined.push(Value::String(addr));
                        }
                    }
                    tun_map.insert(ykey("route-exclude-address"), Value::Sequence(combined));
                }
            }
        }

        // Remove empty external-controller if present in base profile
        if root
            .get("external-controller")
            .and_then(Value::as_str)
            .is_some_and(|s| s.trim().is_empty())
        {
            root.remove("external-controller");
            root.remove("external-ui");
            root.remove("external-ui-url");
        }

        // Ensure `log-level` is valid for Mihomo
        let normalized_level = match root
            .get("log-level")
            .and_then(Value::as_str)
            .unwrap_or("info")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "debug" => "debug",
            "info" => "info",
            "warn" | "warning" => "warning",
            "err" | "error" => "error",
            "silent" => "silent",
            _ => "info",
        };
        root.insert(ykey("log-level"), ykey(normalized_level));

        // Ensure `rules` exists so Mihomo does not fail on empty profiles
        if !root.contains_key("rules") {
            root.insert(ykey("rules"), Value::Sequence(vec![ykey("MATCH,DIRECT")]));
        }

        // Upstream parity (`src/main/utils/template.ts`): default `profile.store-selected: true`
        // and `profile.store-fake-ip: true` when unset so both Mihomo and Clash RS persist
        // selected proxy nodes and fake-ip mappings in `work/cache.db` unless the user explicitly
        // configured `false`.
        let profile_entry = root
            .entry(ykey("profile"))
            .or_insert_with(|| Value::Mapping(Mapping::new()));
        if !matches!(profile_entry, Value::Mapping(_)) {
            *profile_entry = Value::Mapping(Mapping::new());
        }
        if let Value::Mapping(profile_map) = profile_entry {
            if !profile_map.contains_key("store-selected")
                || matches!(profile_map.get("store-selected"), Some(Value::Null))
            {
                profile_map.insert(ykey("store-selected"), Value::Bool(true));
            }
            if !profile_map.contains_key("store-fake-ip")
                || matches!(profile_map.get("store-fake-ip"), Some(Value::Null))
            {
                profile_map.insert(ykey("store-fake-ip"), Value::Bool(true));
            }
        }
    }

    if app_cfg.core.is_clash_rs() {
        apply_clash_rs_config_adaptations(doc, app_cfg.clash_rs_quic_cc);
    }

    Ok(())
}

/// Applies runtime config adaptations required by `oxi-proxy/clash-rs` compatibility mode:
/// - removes unsupported Mihomo-only keys (`tcp-concurrent`, `find-process-mode`, `sniffer`,
///   `use-system-hosts`, `direct-nameserver`)
/// - rewrites unsupported Mihomo `dns.enhanced-mode: redir-host` to `normal` (keeping `fake-ip` / `normal`)
/// - omits zero-valued/null/empty top-level inbound ports (int, float, or numeric string) so
///   `clash-rs` does not bind random `0.0.0.0:0` ports or reject `""`
/// - on macOS, strips non-`utun` named `tun.device` values so `clash-rs` falls back to `utun1989`
/// - points `mmdb` to lowercase `country.mmdb` when unset (for case-sensitive Linux filesystems)
/// - forces `mcp: { enable: false }` because `clash-rs` enables `/mcp` by default
/// - strips brackets from IPv6 `bind-address` values (e.g. `"[::1]"` -> `"::1"`) because `clash-rs`
///   only accepts unbracketed `IpAddr` literals (aside from `"[::]"`)
/// - forces `bind-address: "127.0.0.1"` when `allow-lan` is false and `bind-address` is not loopback
/// - injects compact desktop defaults for `experimental.tcp-buffer-size` (32 KiB, power-of-two so
///   upstream relay buffer pooling stays active), `experimental.anytls-duplex-buffer-size` (64 KiB),
///   and `experimental.anytls-relay-buffer-size` (16 KiB) when unset to curb per-stream memory usage
fn apply_clash_rs_config_adaptations(doc: &mut Value, quic_cc: cp_types::ClashRsQuicCcPreset) {
    apply_clash_rs_config_adaptations_with_preset(doc, cfg!(target_os = "macos"), quic_cc);
}

#[cfg(test)]
fn apply_clash_rs_config_adaptations_for_os(doc: &mut Value, is_macos: bool) {
    apply_clash_rs_config_adaptations_with_preset(
        doc,
        is_macos,
        cp_types::ClashRsQuicCcPreset::Standard,
    );
}

fn apply_clash_rs_config_adaptations_with_preset(
    doc: &mut Value,
    is_macos: bool,
    quic_cc: cp_types::ClashRsQuicCcPreset,
) {
    let Value::Mapping(root) = doc else {
        return;
    };

    root.remove("tcp-concurrent");
    root.remove("find-process-mode");
    root.remove("sniffer");
    if let Some(Value::Mapping(dns)) = root.get_mut("dns") {
        dns.remove("use-system-hosts");
        dns.remove("direct-nameserver");
        if dns
            .get("enhanced-mode")
            .and_then(Value::as_str)
            .is_some_and(|mode| mode.trim().eq_ignore_ascii_case("redir-host"))
        {
            dns.insert(ykey("enhanced-mode"), ykey("normal"));
        }
    }

    for port_key in [
        "port",
        "socks-port",
        "redir-port",
        "tproxy-port",
        "mixed-port",
    ] {
        let is_zero_null_or_empty = match root.get(port_key) {
            Some(Value::Null) => true,
            Some(Value::Number(n)) => n.as_u64() == Some(0) || n.as_f64() == Some(0.0),
            Some(Value::String(s)) => {
                let trimmed = s.trim();
                trimmed.is_empty() || trimmed.parse::<f64>().is_ok_and(|v| v == 0.0)
            }
            _ => false,
        };
        if is_zero_null_or_empty {
            root.remove(port_key);
        }
    }

    if is_macos {
        if let Some(Value::Mapping(tun)) = root.get_mut("tun") {
            for dev_key in ["device", "device-id", "device-url"] {
                let next_val = match tun.get(dev_key) {
                    Some(Value::String(s)) => {
                        let dev = s.trim();
                        let valid_fd = dev.strip_prefix("fd://").is_some_and(|n| {
                            !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
                        });
                        if !dev.is_empty()
                            && (dev.starts_with("utun")
                                || dev.starts_with("dev://utun")
                                || valid_fd)
                        {
                            if dev != s {
                                Some(Some(dev.to_string()))
                            } else {
                                None
                            }
                        } else {
                            Some(None)
                        }
                    }
                    Some(Value::Null) => Some(None),
                    _ => None,
                };
                match next_val {
                    Some(Some(trimmed)) => {
                        tun.insert(ykey(dev_key), Value::String(trimmed));
                    }
                    Some(None) => {
                        tun.remove(dev_key);
                    }
                    None => {}
                }
            }
        }
    } else if let Some(Value::Mapping(tun)) = root.get_mut("tun") {
        if cfg!(target_os = "linux")
            && tun.get("auto-redirect").and_then(Value::as_bool) == Some(true)
        {
            tun.remove("auto-redirect");
        }
    }

    let mmdb_unset = match root.get("mmdb") {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.trim().is_empty(),
        _ => false,
    };
    if mmdb_unset {
        root.insert(ykey("mmdb"), Value::String("country.mmdb".to_string()));
    }

    let mut mcp_map = serde_yaml_ng::Mapping::new();
    mcp_map.insert(ykey("enable"), Value::Bool(false));
    root.insert(ykey("mcp"), Value::Mapping(mcp_map));

    // Apply compact desktop relay, TUN & AnyTLS buffer defaults (32 KiB TCP relay / 64 KiB TUN
    // TCP / 64 KiB AnyTLS duplex / 16 KiB AnyTLS relay vs 64/256/256/32 KiB upstream defaults)
    // when unset, curbing per-stream memory while keeping `tcp-buffer-size` a pooled power-of-two
    // and preserving any explicit user override.
    let exp_entry = root
        .entry(ykey("experimental"))
        .or_insert_with(|| Value::Mapping(serde_yaml_ng::Mapping::new()));
    if !matches!(exp_entry, Value::Mapping(_)) {
        *exp_entry = Value::Mapping(serde_yaml_ng::Mapping::new());
    }
    if let Value::Mapping(exp) = exp_entry {
        if !exp.contains_key("tcp-buffer-size")
            || matches!(exp.get("tcp-buffer-size"), Some(Value::Null))
        {
            exp.insert(
                ykey("tcp-buffer-size"),
                Value::Number(serde_yaml_ng::Number::from(32_768u64)),
            );
        }
        if !exp.contains_key("tun-tcp-buffer-size")
            || matches!(exp.get("tun-tcp-buffer-size"), Some(Value::Null))
        {
            exp.insert(
                ykey("tun-tcp-buffer-size"),
                Value::Number(serde_yaml_ng::Number::from(65_536u64)),
            );
        }
        if !exp.contains_key("anytls-duplex-buffer-size")
            || matches!(exp.get("anytls-duplex-buffer-size"), Some(Value::Null))
        {
            exp.insert(
                ykey("anytls-duplex-buffer-size"),
                Value::Number(serde_yaml_ng::Number::from(65_536u64)),
            );
        }
        if !exp.contains_key("anytls-relay-buffer-size")
            || matches!(exp.get("anytls-relay-buffer-size"), Some(Value::Null))
        {
            exp.insert(
                ykey("anytls-relay-buffer-size"),
                Value::Number(serde_yaml_ng::Number::from(16_384u64)),
            );
        }
        // Only inject `experimental.quic-congestion-controller` when the user selected a
        // non-default BBRv3 preset (and did not hardcode one in profile YAML), so official
        // `oxi-proxy/clash-rs` builds never see an unknown `experimental` field on Standard.
        if quic_cc != cp_types::ClashRsQuicCcPreset::Standard
            && (!exp.contains_key("quic-congestion-controller")
                || matches!(exp.get("quic-congestion-controller"), Some(Value::Null)))
        {
            exp.insert(
                ykey("quic-congestion-controller"),
                Value::String(quic_cc.as_str().to_string()),
            );
        }
    }

    // Unconditionally trim, unbracket valid IP literals (e.g. `"[::1]"` -> `"::1"`), and fold
    // `"LOCALHOST"` -> `"localhost"` because `clash-rs`'s `BindAddress` parser is exact and
    // case-sensitive (and rejects bracketed IPv6 strings other than `"[::]"`).
    if let Some(orig_bind) = root
        .get("bind-address")
        .and_then(Value::as_str)
        .map(str::to_string)
    {
        let trimmed = orig_bind.trim();
        let unbracketed = trimmed
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .filter(|inner| inner.parse::<IpAddr>().is_ok())
            .unwrap_or(trimmed);
        let normalized = if unbracketed.eq_ignore_ascii_case("localhost") {
            "localhost".to_string()
        } else {
            unbracketed.to_string()
        };
        if normalized != orig_bind {
            root.insert(ykey("bind-address"), Value::String(normalized));
        }
    }

    let allow_lan = root
        .get("allow-lan")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !allow_lan {
        let is_loopback = match root.get("bind-address") {
            Some(Value::String(s)) => {
                s == "localhost" || s.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
            }
            _ => false,
        };
        if !is_loopback {
            root.insert(ykey("bind-address"), Value::String("127.0.0.1".to_string()));
        }
    }
}

fn synthesize_runtime_doc(
    data_dir: &Path,
    mut doc: Value,
    app_cfg: &AppConfig,
    mihomo_cfg: &ControledMihomoConfig,
    profile_cfg: &ProfileConfig,
    override_cfg: &OverrideConfig,
) -> Result<String> {
    // 2. Deep-merge global and profile-bound `.yaml` overrides in order
    let ordered_overrides = collect_ordered_override_ids(profile_cfg, override_cfg);
    apply_yaml_overrides(data_dir, &mut doc, &ordered_overrides, override_cfg)?;

    // 3. Inject custom prepend / append / delete rules from `rules/{current}.yaml`
    apply_rule_file_injection(data_dir, profile_cfg.current.as_deref(), &mut doc)?;

    // 4. Smart Core group conversion (`url-test` / `load-balance` -> `smart`)
    apply_smart_core_override(&mut doc, app_cfg);

    // 5. Merge controlled `mihomo.yaml` & normalize `log-level`
    merge_controlled_mihomo_config(&mut doc, app_cfg, mihomo_cfg)?;

    // 6. Serialize compiled Mihomo config
    serde_yaml_ng::to_string(&doc).context("failed to serialize compiled runtime Mihomo config")
}

/// Executes the 6-stage Clash Party compatible runtime configuration synthesis pipeline
/// and atomically writes the resulting config to `<data_dir>/work/config.yaml`.
pub fn compile_runtime_config(
    data_dir: &Path,
    app_cfg: &AppConfig,
    mihomo_cfg: &ControledMihomoConfig,
    profile_cfg: &ProfileConfig,
    override_cfg: &OverrideConfig,
) -> Result<PathBuf> {
    // 1. Load active profile (returning Err if damaged) or skeleton when no profile is selected
    let doc = load_base_profile(data_dir, profile_cfg)?;
    let yaml_out = synthesize_runtime_doc(
        data_dir,
        doc,
        app_cfg,
        mihomo_cfg,
        profile_cfg,
        override_cfg,
    )?;
    let out_path = dirs::work_config_path(data_dir);
    dirs::atomic_write_str(&out_path, &yaml_out)?;
    Ok(out_path)
}

/// Synthesizes an unpersisted candidate YAML edit for `target_profile_id` into `staged_out_path`
/// so `mihomo -t` can validate the candidate before `profiles/{id}.yaml` is overwritten.
pub fn compile_staged_profile_candidate(
    data_dir: &Path,
    app_cfg: &AppConfig,
    mihomo_cfg: &ControledMihomoConfig,
    profile_cfg: &ProfileConfig,
    override_cfg: &OverrideConfig,
    candidate: (&str, &str),
    staged_out_path: &Path,
) -> Result<()> {
    let (target_profile_id, candidate_yaml) = candidate;
    let safe_id = dirs::validate_safe_id(target_profile_id)?;
    let doc = parse_active_profile_yaml(candidate_yaml, safe_id)?;
    let mut staged_profile_cfg = profile_cfg.clone();
    staged_profile_cfg.current = Some(safe_id.to_string());
    let yaml_out = synthesize_runtime_doc(
        data_dir,
        doc,
        app_cfg,
        mihomo_cfg,
        &staged_profile_cfg,
        override_cfg,
    )?;
    dirs::atomic_write_str(staged_out_path, &yaml_out)?;
    Ok(())
}

/// Top-level convenience entry point: loads configs from `data_dir`, compiles `<data_dir>/work/config.yaml`,
/// and verifies the output YAML syntax.
pub fn check_and_compile_runtime_config(data_dir: &Path) -> Result<PathBuf> {
    dirs::ensure_data_subdirs(data_dir)?;
    dirs::sync_bundled_geo_files(data_dir);
    let app_cfg = dirs::load_or_init_app_config(data_dir)?;
    let mihomo_cfg = dirs::load_or_init_mihomo_config(data_dir)?;
    let profile_cfg = dirs::load_or_init_profile_config(data_dir)?;
    let override_cfg = dirs::load_or_init_override_config(data_dir)?;

    let out_path =
        compile_runtime_config(data_dir, &app_cfg, &mihomo_cfg, &profile_cfg, &override_cfg)?;

    let written = fs::read_to_string(&out_path)
        .with_context(|| format!("failed to read back compiled config {}", out_path.display()))?;
    let parsed: Value = serde_yaml_ng::from_str(&written)
        .context("compiled runtime config failed YAML syntax verification")?;
    if !parsed.is_mapping() {
        anyhow::bail!("compiled runtime config root is not a YAML mapping");
    }

    Ok(out_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clash_rs_config_adaptations_strip_unsupported_keys_zero_ports_and_disable_mcp() {
        let mut doc: Value = serde_yaml_ng::from_str(
            r#"
mixed-port: 7890
port: 0
socks-port: "0.0"
redir-port: "-0"
tproxy-port: ""
allow-lan: false
bind-address: "::0"
tcp-concurrent: true
find-process-mode: always
dns:
  use-system-hosts: true
  direct-nameserver:
    - 223.5.5.5
sniffer:
  enable: true
tun:
  enable: true
  device: Mihomo
  device-id: ""
  device-url: "fd://abc"
"#,
        )
        .unwrap();

        apply_clash_rs_config_adaptations_for_os(&mut doc, true);
        let root = doc.as_mapping().unwrap();
        assert_eq!(root.get("mixed-port").and_then(Value::as_u64), Some(7890));
        assert!(!root.contains_key("port"));
        assert!(!root.contains_key("socks-port"));
        assert!(!root.contains_key("redir-port"));
        assert!(!root.contains_key("tproxy-port"));
        assert!(!root.contains_key("tcp-concurrent"));
        assert!(!root.contains_key("find-process-mode"));
        assert!(root
            .get("dns")
            .and_then(Value::as_mapping)
            .is_some_and(|d| {
                !d.contains_key("use-system-hosts") && !d.contains_key("direct-nameserver")
            }));
        assert!(!root.contains_key("sniffer"));
        assert!(root
            .get("tun")
            .and_then(Value::as_mapping)
            .is_some_and(|t| {
                !t.contains_key("device")
                    && !t.contains_key("device-id")
                    && !t.contains_key("device-url")
            }));
        assert_eq!(
            root.get("mmdb").and_then(Value::as_str),
            Some("country.mmdb")
        );
        assert_eq!(
            root.get("bind-address").and_then(Value::as_str),
            Some("127.0.0.1")
        );
        assert_eq!(
            root.get("mcp")
                .and_then(|v| v.get("enable"))
                .and_then(Value::as_bool),
            Some(false)
        );
        assert_eq!(
            root.get("experimental")
                .and_then(|v| v.get("tcp-buffer-size"))
                .and_then(Value::as_u64),
            Some(32_768)
        );
        assert_eq!(
            root.get("experimental")
                .and_then(|v| v.get("tun-tcp-buffer-size"))
                .and_then(Value::as_u64),
            Some(65_536)
        );
        assert_eq!(
            root.get("experimental")
                .and_then(|v| v.get("anytls-duplex-buffer-size"))
                .and_then(Value::as_u64),
            Some(65_536)
        );
        assert_eq!(
            root.get("experimental")
                .and_then(|v| v.get("anytls-relay-buffer-size"))
                .and_then(Value::as_u64),
            Some(16_384)
        );

        // Null `tcp-buffer-size` and `tun-tcp-buffer-size` are filled with compact desktop defaults
        let mut null_tcp_exp: Value = serde_yaml_ng::from_str(
            "experimental:\n  tcp-buffer-size: null\n  tun-tcp-buffer-size: null\n",
        )
        .unwrap();
        apply_clash_rs_config_adaptations_for_os(&mut null_tcp_exp, false);
        assert_eq!(
            null_tcp_exp
                .get("experimental")
                .and_then(|v| v.get("tcp-buffer-size"))
                .and_then(Value::as_u64),
            Some(32_768)
        );
        assert_eq!(
            null_tcp_exp
                .get("experimental")
                .and_then(|v| v.get("tun-tcp-buffer-size"))
                .and_then(Value::as_u64),
            Some(65_536)
        );

        // Explicit user experimental TCP, TUN & AnyTLS buffer sizes are preserved
        let mut custom_exp: Value = serde_yaml_ng::from_str(
            "experimental:\n  tcp-buffer-size: 65536\n  tun-tcp-buffer-size: 131072\n  anytls-duplex-buffer-size: 131072\n  anytls-relay-buffer-size: 8192\n",
        )
        .unwrap();
        apply_clash_rs_config_adaptations_for_os(&mut custom_exp, true);
        assert_eq!(
            custom_exp
                .get("experimental")
                .and_then(|v| v.get("tcp-buffer-size"))
                .and_then(Value::as_u64),
            Some(65_536)
        );
        assert_eq!(
            custom_exp
                .get("experimental")
                .and_then(|v| v.get("tun-tcp-buffer-size"))
                .and_then(Value::as_u64),
            Some(131_072)
        );
        assert_eq!(
            custom_exp
                .get("experimental")
                .and_then(|v| v.get("anytls-duplex-buffer-size"))
                .and_then(Value::as_u64),
            Some(131_072)
        );
        assert_eq!(
            custom_exp
                .get("experimental")
                .and_then(|v| v.get("anytls-relay-buffer-size"))
                .and_then(Value::as_u64),
            Some(8_192)
        );

        // Bracketed IPv6 loopback is unbracketed for `clash-rs`, and `utun*` device is preserved
        let mut ipv6_doc: Value = serde_yaml_ng::from_str(
            "allow-lan: false\nbind-address: \"[::1]\"\nmmdb: custom.mmdb\ntun:\n  device: utun1989\n",
        )
        .unwrap();
        apply_clash_rs_config_adaptations_for_os(&mut ipv6_doc, true);
        let r2 = ipv6_doc.as_mapping().unwrap();
        assert_eq!(r2.get("bind-address").and_then(Value::as_str), Some("::1"));
        assert_eq!(r2.get("mmdb").and_then(Value::as_str), Some("custom.mmdb"));
        assert_eq!(
            r2.get("tun")
                .and_then(|v| v.get("device"))
                .and_then(Value::as_str),
            Some("utun1989")
        );

        // Bracketed IPv6 and `" LOCALHOST "` are also normalized when allow-lan is true
        let mut lan_doc: Value =
            serde_yaml_ng::from_str("allow-lan: true\nbind-address: \"[::0]\"\n").unwrap();
        apply_clash_rs_config_adaptations_for_os(&mut lan_doc, false);
        assert_eq!(
            lan_doc
                .as_mapping()
                .unwrap()
                .get("bind-address")
                .and_then(Value::as_str),
            Some("::0")
        );
        let mut lan_lh: Value =
            serde_yaml_ng::from_str("allow-lan: true\nbind-address: \" LOCALHOST \"\n").unwrap();
        apply_clash_rs_config_adaptations_for_os(&mut lan_lh, false);
        assert_eq!(
            lan_lh
                .as_mapping()
                .unwrap()
                .get("bind-address")
                .and_then(Value::as_str),
            Some("localhost")
        );
    }

    #[test]
    fn clash_rs_config_adaptations_rewrites_redir_host_to_normal_and_preserves_fake_ip() {
        let mut redir_doc: Value = serde_yaml_ng::from_str(
            "tcp-concurrent: true\ndns:\n  enable: true\n  enhanced-mode: redir-host\n",
        )
        .unwrap();
        apply_clash_rs_config_adaptations_for_os(&mut redir_doc, false);
        let root = redir_doc.as_mapping().unwrap();
        assert!(!root.contains_key("tcp-concurrent"));
        assert_eq!(
            root.get("dns")
                .and_then(|v| v.get("enhanced-mode"))
                .and_then(Value::as_str),
            Some("normal")
        );

        let mut mixed_case_redir: Value =
            serde_yaml_ng::from_str("dns:\n  enable: true\n  enhanced-mode: \" Redir-Host \"\n")
                .unwrap();
        apply_clash_rs_config_adaptations_for_os(&mut mixed_case_redir, false);
        assert_eq!(
            mixed_case_redir
                .get("dns")
                .and_then(|v| v.get("enhanced-mode"))
                .and_then(Value::as_str),
            Some("normal")
        );

        let mut fake_ip_doc: Value =
            serde_yaml_ng::from_str("dns:\n  enable: true\n  enhanced-mode: fake-ip\n").unwrap();
        apply_clash_rs_config_adaptations_for_os(&mut fake_ip_doc, false);
        assert_eq!(
            fake_ip_doc
                .get("dns")
                .and_then(|v| v.get("enhanced-mode"))
                .and_then(Value::as_str),
            Some("fake-ip")
        );

        let mut normal_doc: Value =
            serde_yaml_ng::from_str("dns:\n  enable: true\n  enhanced-mode: normal\n").unwrap();
        apply_clash_rs_config_adaptations_for_os(&mut normal_doc, false);
        assert_eq!(
            normal_doc
                .get("dns")
                .and_then(|v| v.get("enhanced-mode"))
                .and_then(Value::as_str),
            Some("normal")
        );

        // Standard preset leaves `experimental.quic-congestion-controller` unset;
        // non-default presets inject it unless explicitly overridden in profile YAML.
        let mut std_doc: Value = serde_yaml_ng::from_str("mixed-port: 7890\n").unwrap();
        apply_clash_rs_config_adaptations_with_preset(
            &mut std_doc,
            false,
            cp_types::ClashRsQuicCcPreset::Standard,
        );
        assert!(std_doc
            .get("experimental")
            .and_then(|v| v.get("quic-congestion-controller"))
            .is_none());

        let mut adaptive_doc: Value = serde_yaml_ng::from_str("mixed-port: 7890\n").unwrap();
        apply_clash_rs_config_adaptations_with_preset(
            &mut adaptive_doc,
            false,
            cp_types::ClashRsQuicCcPreset::Adaptive,
        );
        assert_eq!(
            adaptive_doc
                .get("experimental")
                .and_then(|v| v.get("quic-congestion-controller"))
                .and_then(Value::as_str),
            Some("bbr3-adaptive")
        );

        let mut custom_doc: Value = serde_yaml_ng::from_str(
            "mixed-port: 7890\nexperimental:\n  quic-congestion-controller: cubic\n",
        )
        .unwrap();
        apply_clash_rs_config_adaptations_with_preset(
            &mut custom_doc,
            false,
            cp_types::ClashRsQuicCcPreset::HighHop,
        );
        assert_eq!(
            custom_doc
                .get("experimental")
                .and_then(|v| v.get("quic-congestion-controller"))
                .and_then(Value::as_str),
            Some("cubic")
        );
    }
}
