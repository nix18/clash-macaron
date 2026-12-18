use anyhow::{Context, Result};
use cp_types::{AppLanguage, OutboundMode, ProxyGroupView, ThemeMode, UiSnapshot, WidgetAction};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;
#[cfg(all(target_os = "macos", not(test)))]
use std::path::PathBuf;

pub const WIDGET_SNAPSHOT_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_MACOS_APP_GROUP: &str = "group.org.nix18.clash-macaron";

const MAX_WIDGET_QUICK_NODES: usize = 6;
const MAX_WIDGET_TRAFFIC_HISTORY: usize = 24;
const MAX_DELAY_CHAIN_HOPS: usize = 8;

/// Lightweight node summary serialized into `widget-snapshot.json` for Swift `WidgetKit`
/// and the cross-platform desktop widget card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetQuickNode {
    pub name: String,
    pub proxy_type: String,
    pub delay_ms: Option<u32>,
    pub alive: bool,
    pub selected: bool,
}

/// Canonical JSON snapshot persisted to `<data_dir>/widget-snapshot.json` (and mirrored into
/// the macOS App Group container when present) for zero-IPC WidgetKit consumption.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetSnapshotPayload {
    pub schema_version: u32,
    pub updated_at_ms: i64,
    pub app_version: String,
    pub core_running: bool,
    pub proxy_active: bool,
    pub sys_proxy_enabled: bool,
    pub tun_enabled: bool,
    pub mode: String,
    pub theme: String,
    pub language: String,
    pub active_group: Option<String>,
    pub active_group_selectable: bool,
    pub active_proxy: Option<String>,
    pub active_delay_ms: Option<u32>,
    pub upload_speed_bps: u64,
    pub download_speed_bps: u64,
    pub upload_history_bps: Vec<u64>,
    pub download_history_bps: Vec<u64>,
    pub active_connections: usize,
    pub exit_ip: Option<String>,
    pub exit_country: Option<String>,
    pub quick_nodes: Vec<WidgetQuickNode>,
}

fn is_selectable_group_type(group_type: &str) -> bool {
    matches!(
        group_type.trim().to_ascii_lowercase().as_str(),
        "selector" | "select" | "smart"
    )
}

fn pick_primary_group(groups: &[ProxyGroupView], mode: OutboundMode) -> Option<&ProxyGroupView> {
    if mode == OutboundMode::Global {
        if let Some(global) = groups
            .iter()
            .find(|g| g.name.eq_ignore_ascii_case("GLOBAL"))
        {
            return Some(global);
        }
    }

    groups
        .iter()
        .find(|g| {
            !g.hidden
                && !g.name.eq_ignore_ascii_case("GLOBAL")
                && is_selectable_group_type(&g.group_type)
        })
        .or_else(|| {
            groups
                .iter()
                .find(|g| !g.hidden && !g.name.eq_ignore_ascii_case("GLOBAL"))
        })
}

fn resolve_active_delay_ms(
    primary: &ProxyGroupView,
    active_proxy: &str,
    all_groups: &[ProxyGroupView],
) -> Option<u32> {
    if let Some(delay) = primary
        .all
        .iter()
        .find(|n| n.name == active_proxy)
        .and_then(|n| n.delay_ms.filter(|&d| d > 0))
    {
        return Some(delay);
    }

    // Follow nested proxy groups (e.g. `Proxy` -> `Auto` -> `HK-01`) with cycle protection.
    let mut visited: HashSet<&str> = HashSet::new();
    visited.insert(primary.name.as_str());
    let mut current = active_proxy;

    for _ in 0..MAX_DELAY_CHAIN_HOPS {
        if !visited.insert(current) {
            break;
        }
        let Some(sub_group) = all_groups.iter().find(|g| g.name == current) else {
            break;
        };
        let next_name = sub_group.now.trim();
        if next_name.is_empty() {
            break;
        }
        if let Some(delay) = sub_group
            .all
            .iter()
            .find(|n| n.name == next_name)
            .and_then(|n| n.delay_ms.filter(|&d| d > 0))
        {
            return Some(delay);
        }
        current = next_name;
    }

    all_groups
        .iter()
        .flat_map(|g| g.all.iter())
        .find(|n| n.name == active_proxy && n.delay_ms.is_some_and(|d| d > 0))
        .and_then(|n| n.delay_ms)
}

fn build_quick_nodes(
    primary: &ProxyGroupView,
    active_proxy: Option<&str>,
    hide_unavailable: bool,
) -> Vec<WidgetQuickNode> {
    let mut seen_names = HashSet::new();
    let mut filtered: Vec<WidgetQuickNode> = primary
        .all
        .iter()
        .filter(|node| {
            let is_selected = active_proxy == Some(node.name.as_str());
            (is_selected || !hide_unavailable || node.alive)
                && seen_names.insert(node.name.as_str())
        })
        .map(|node| WidgetQuickNode {
            name: node.name.clone(),
            proxy_type: node.proxy_type.clone(),
            delay_ms: node.delay_ms.filter(|&d| d > 0),
            alive: node.alive,
            selected: active_proxy == Some(node.name.as_str()),
        })
        .collect();

    if filtered.len() <= MAX_WIDGET_QUICK_NODES {
        return filtered;
    }

    let selected_idx = filtered.iter().position(|n| n.selected);
    match selected_idx {
        Some(idx) if idx >= MAX_WIDGET_QUICK_NODES => {
            let selected_node = filtered.remove(idx);
            filtered.truncate(MAX_WIDGET_QUICK_NODES - 1);
            filtered.push(selected_node);
            filtered
        }
        _ => {
            filtered.truncate(MAX_WIDGET_QUICK_NODES);
            filtered
        }
    }
}

/// Builds a compact, WidgetKit-compatible [`WidgetSnapshotPayload`] from the live [`UiSnapshot`].
pub fn build_widget_snapshot(snap: &UiSnapshot, updated_at_ms: i64) -> WidgetSnapshotPayload {
    let sys_proxy_enabled = snap.app_config.sys_proxy.enable;
    let tun_enabled = snap.mihomo_config.tun.enable;
    let proxy_active = sys_proxy_enabled || tun_enabled;
    let mode = snap.mihomo_config.mode.as_api_str().to_string();

    let theme = match snap.app_config.app_theme {
        ThemeMode::System => "system",
        ThemeMode::Dark => "dark",
        ThemeMode::Light => "light",
    }
    .to_string();

    let language = match snap.app_config.language {
        AppLanguage::ZhCn => "zh-CN",
        AppLanguage::EnUs => "en-US",
    }
    .to_string();

    let primary = pick_primary_group(&snap.groups, snap.mihomo_config.mode);
    let active_group = primary.map(|g| g.name.clone());
    let active_group_selectable = primary.is_some_and(|g| is_selectable_group_type(&g.group_type));
    let active_proxy = primary.and_then(|g| {
        let now = g.now.trim();
        (!now.is_empty()).then(|| now.to_string())
    });
    let active_delay_ms = match (primary, active_proxy.as_deref()) {
        (Some(group), Some(proxy_name)) => resolve_active_delay_ms(group, proxy_name, &snap.groups),
        _ => None,
    };
    let quick_nodes = match primary {
        Some(group) => build_quick_nodes(
            group,
            active_proxy.as_deref(),
            snap.app_config.hide_unavailable_proxies,
        ),
        None => Vec::new(),
    };

    let history_skip = snap
        .traffic_history
        .len()
        .saturating_sub(MAX_WIDGET_TRAFFIC_HISTORY);
    let history_cap = snap.traffic_history.len().min(MAX_WIDGET_TRAFFIC_HISTORY);
    let mut upload_history_bps = Vec::with_capacity(history_cap);
    let mut download_history_bps = Vec::with_capacity(history_cap);
    for sample in snap.traffic_history.iter().skip(history_skip) {
        upload_history_bps.push(sample.up);
        download_history_bps.push(sample.down);
    }

    let exit_ip = snap
        .network_probe
        .ip_info
        .as_ref()
        .map(|info| info.ip.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let exit_country = snap
        .network_probe
        .ip_info
        .as_ref()
        .and_then(|info| {
            info.country
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    info.country_code
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
        })
        .map(str::to_string);

    WidgetSnapshotPayload {
        schema_version: WIDGET_SNAPSHOT_SCHEMA_VERSION,
        updated_at_ms,
        app_version: snap.display_version.clone(),
        core_running: snap.core_running,
        proxy_active,
        sys_proxy_enabled,
        tun_enabled,
        mode,
        theme,
        language,
        active_group,
        active_group_selectable,
        active_proxy,
        active_delay_ms,
        upload_speed_bps: snap.traffic_current.up,
        download_speed_bps: snap.traffic_current.down,
        upload_history_bps,
        download_history_bps,
        active_connections: snap.connections.connections.len(),
        exit_ip,
        exit_country,
        quick_nodes,
    }
}

fn find_query_param(parsed: &url::Url, name: &str) -> Option<String> {
    parsed
        .query_pairs()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.into_owned())
}

/// Parses a desktop widget / WidgetKit deep-link URL (`clash-macaron://widget/...`,
/// `clash://widget/...`, `mihomo://widget/...`) into a typed [`WidgetAction`].
pub fn parse_widget_action_url(raw: &str) -> Option<WidgetAction> {
    let parsed = url::Url::parse(raw.trim()).ok()?;
    let scheme = parsed.scheme();
    if !scheme.eq_ignore_ascii_case("clash-macaron")
        && !scheme.eq_ignore_ascii_case("clash")
        && !scheme.eq_ignore_ascii_case("mihomo")
    {
        return None;
    }

    if !parsed
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("widget"))
    {
        return None;
    }

    let action_path = parsed.path().trim_matches('/');
    match action_path.to_ascii_lowercase().as_str() {
        "toggle-primary" => Some(WidgetAction::TogglePrimaryProxy),
        "toggle-sysproxy" => Some(WidgetAction::ToggleSysProxy),
        "toggle-tun" => Some(WidgetAction::ToggleTun),
        "open" => Some(WidgetAction::OpenMainWindow),
        "mode" => {
            let value = find_query_param(&parsed, "value")?;
            let mode = match value.trim().to_ascii_lowercase().as_str() {
                "rule" => OutboundMode::Rule,
                "global" => OutboundMode::Global,
                "direct" => OutboundMode::Direct,
                _ => return None,
            };
            Some(WidgetAction::SetMode { mode })
        }
        "select" => {
            let group = find_query_param(&parsed, "group")?.trim().to_string();
            let proxy = find_query_param(&parsed, "proxy")?.trim().to_string();
            if group.is_empty() || proxy.is_empty() {
                return None;
            }
            Some(WidgetAction::SelectProxy { group, proxy })
        }
        "test-delay" => {
            let group = find_query_param(&parsed, "group")?.trim().to_string();
            if group.is_empty() {
                return None;
            }
            Some(WidgetAction::TestGroupDelay { group })
        }
        "test-node" => {
            let group = find_query_param(&parsed, "group")?.trim().to_string();
            let node = find_query_param(&parsed, "node")?.trim().to_string();
            if group.is_empty() || node.is_empty() {
                return None;
            }
            Some(WidgetAction::TestNodeDelay { group, node })
        }
        _ => None,
    }
}

#[cfg(any(target_os = "macos", test))]
fn parse_plist_string_key(xml: &str, key_name: &str) -> Option<String> {
    let key_tag = format!("<key>{key_name}</key>");
    let after_key = xml.split_once(&key_tag)?.1;
    let after_open = after_key.split_once("<string>")?.1;
    let raw_val = after_open.split_once("</string>")?.0.trim();
    (!raw_val.is_empty()).then(|| raw_val.to_string())
}

#[cfg(all(target_os = "macos", not(test)))]
fn read_macos_bundle_app_group() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let plist_path = exe.parent()?.parent()?.join("Info.plist");
    let raw = std::fs::read_to_string(plist_path).ok()?;
    parse_plist_string_key(&raw, "ClashMacaronAppGroup")
}

#[cfg(all(target_os = "macos", not(test)))]
fn resolve_macos_app_group_snapshot_path() -> Option<PathBuf> {
    let env_group = std::env::var("CP_MACOS_APP_GROUP")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let bundle_group = env_group
        .is_none()
        .then(read_macos_bundle_app_group)
        .flatten();
    let explicit = env_group.is_some() || bundle_group.is_some();
    let group_id = env_group
        .or(bundle_group)
        .unwrap_or_else(|| DEFAULT_MACOS_APP_GROUP.to_string());
    if group_id.contains(['/', '\\', '\0']) || group_id == "." || group_id == ".." {
        return None;
    }

    let home = ::dirs::home_dir()?;
    let container = home
        .join("Library")
        .join("Group Containers")
        .join(&group_id);
    let ready = container.is_dir()
        || (explicit
            && container.parent().is_some_and(Path::is_dir)
            && std::fs::create_dir_all(&container).is_ok());
    ready.then(|| container.join("widget-snapshot.json"))
}

/// Atomically writes `payload` as JSON to `<data_dir>/widget-snapshot.json` and, on macOS,
/// mirrors it into the App Group shared container when present.
pub fn write_widget_snapshot(data_dir: &Path, payload: &WidgetSnapshotPayload) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(payload)
        .context("failed to serialize WidgetSnapshotPayload to JSON")?;
    let primary_path = crate::dirs::widget_snapshot_path(data_dir);
    crate::dirs::atomic_write(&primary_path, &bytes)?;

    #[cfg(all(target_os = "macos", not(test)))]
    if let Some(group_path) = resolve_macos_app_group_snapshot_path() {
        if let Err(err) = crate::dirs::atomic_write(&group_path, &bytes) {
            tracing::debug!(
                path = %group_path.display(),
                error = %err,
                "skipped mirroring widget-snapshot.json to macOS App Group container"
            );
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_types::{
        ConnectionItem, ConnectionSnapshot, IpGeoInfo, IpProviderKind, ProxyNodeView, TrafficSample,
    };
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    static BRIDGE_TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn make_node(name: &str, delay_ms: Option<u32>, alive: bool) -> ProxyNodeView {
        ProxyNodeView {
            name: name.to_string(),
            proxy_type: "Shadowsocks".to_string(),
            alive,
            delay_ms,
            udp: true,
            smart_weight: None,
            provider_name: None,
        }
    }

    #[test]
    fn parse_widget_action_url_covers_all_actions_schemes_encoding_and_rejections() {
        assert_eq!(
            parse_widget_action_url("clash-macaron://widget/toggle-primary"),
            Some(WidgetAction::TogglePrimaryProxy)
        );
        assert_eq!(
            parse_widget_action_url("CLASH-MACARON://WIDGET/toggle-primary/"),
            Some(WidgetAction::TogglePrimaryProxy)
        );
        assert_eq!(
            parse_widget_action_url("CLASH://widget/toggle-sysproxy"),
            Some(WidgetAction::ToggleSysProxy)
        );
        assert_eq!(
            parse_widget_action_url("MiHoMo://WIDGET/toggle-tun"),
            Some(WidgetAction::ToggleTun)
        );
        assert_eq!(
            parse_widget_action_url("clash-macaron://widget/mode?value=rule"),
            Some(WidgetAction::SetMode {
                mode: OutboundMode::Rule
            })
        );
        assert_eq!(
            parse_widget_action_url("clash://widget/mode?value=GLOBAL"),
            Some(WidgetAction::SetMode {
                mode: OutboundMode::Global
            })
        );
        assert_eq!(
            parse_widget_action_url("mihomo://widget/mode?value=direct"),
            Some(WidgetAction::SetMode {
                mode: OutboundMode::Direct
            })
        );
        assert_eq!(
            parse_widget_action_url(
                "clash-macaron://widget/select?group=%E8%8A%82%E7%82%B9%E9%80%89%E6%8B%A9&proxy=%F0%9F%87%AD%F0%9F%87%B0%20%E9%A6%99%E6%B8%AF%2001"
            ),
            Some(WidgetAction::SelectProxy {
                group: "节点选择".to_string(),
                proxy: "🇭🇰 香港 01".to_string(),
            })
        );
        assert_eq!(
            parse_widget_action_url("clash-macaron://widget/test-delay?group=%E4%BB%A3%E7%90%86"),
            Some(WidgetAction::TestGroupDelay {
                group: "代理".to_string(),
            })
        );
        assert_eq!(
            parse_widget_action_url(
                "clash-macaron://widget/test-node?group=MESL&node=QA%20%E5%8D%A1%E5%A1%94%E5%B0%94"
            ),
            Some(WidgetAction::TestNodeDelay {
                group: "MESL".to_string(),
                node: "QA 卡塔尔".to_string(),
            })
        );
        assert_eq!(
            parse_widget_action_url("clash-macaron://widget/open"),
            Some(WidgetAction::OpenMainWindow)
        );

        // Reject invalid schemes, hosts, actions, and empty/malformed query values
        for invalid in [
            "",
            "not a url",
            "https://widget/open",
            "clash://install-config?url=https%3A%2F%2Fexample.com",
            "clash-macaron://other/open",
            "clash-macaron://widget/unknown",
            "clash-macaron://widget/open/extra",
            "clash-macaron://widget/mode",
            "clash-macaron://widget/mode?value=script",
            "clash-macaron://widget/select?group=Proxy&proxy=",
            "clash-macaron://widget/select?group=%20%20&proxy=HK-01",
            "clash-macaron://widget/select?group=Proxy",
            "clash-macaron://widget/test-delay",
            "clash-macaron://widget/test-delay?group=%20",
            "clash-macaron://widget/test-node?group=MESL",
            "clash-macaron://widget/test-node?group=MESL&node=%20",
            "clash-macaron://widget/test-node?group=&node=QA",
        ] {
            assert_eq!(
                parse_widget_action_url(invalid),
                None,
                "expected invalid widget URL to be rejected: {invalid}"
            );
        }
    }

    #[test]
    fn build_widget_snapshot_selects_groups_keeps_selected_node_and_serializes_exact_camel_case() {
        let mut snap = UiSnapshot {
            display_version: "2.0.5.11".to_string(),
            core_running: true,
            ..UiSnapshot::default()
        };
        snap.app_config.sys_proxy.enable = true;
        snap.mihomo_config.tun.enable = false;
        snap.mihomo_config.mode = OutboundMode::Rule;
        snap.app_config.app_theme = ThemeMode::Dark;
        snap.app_config.language = AppLanguage::EnUs;
        snap.app_config.hide_unavailable_proxies = true;
        snap.traffic_current = TrafficSample {
            up: 12_345,
            down: 987_654,
        };
        for i in 0..30u64 {
            snap.traffic_history.push_back(TrafficSample {
                up: i * 10,
                down: i * 100,
            });
        }
        snap.connections = Arc::new(ConnectionSnapshot {
            download_total: 1000,
            upload_total: 500,
            connections: vec![ConnectionItem::default(), ConnectionItem::default()],
        });
        snap.network_probe.ip_info = Some(IpGeoInfo {
            provider: IpProviderKind::IpSb,
            ip: "203.0.113.42".to_string(),
            country: Some("Japan".to_string()),
            country_code: Some("JP".to_string()),
            ..IpGeoInfo::default()
        });

        let mut nodes: Vec<ProxyNodeView> = (0..7)
            .map(|i| make_node(&format!("Node-{i}"), Some(20 + i * 5), true))
            .collect();
        // Add an unavailable non-selected node (should be hidden)
        nodes.push(make_node("Dead-Node", None, false));
        // Add an unavailable currently-selected node at index > 5 (MUST remain visible!)
        nodes.push(make_node("Selected-Tail", None, false));

        snap.groups = Arc::new(vec![
            ProxyGroupView {
                name: "HiddenGroup".to_string(),
                group_type: "Selector".to_string(),
                now: "H1".to_string(),
                all: vec![make_node("H1", Some(10), true)],
                hidden: true,
                ..ProxyGroupView::default()
            },
            ProxyGroupView {
                name: "AutoBest".to_string(),
                group_type: "URLTest".to_string(),
                now: "HK-Fast".to_string(),
                all: vec![make_node("HK-Fast", Some(19), true)],
                hidden: false,
                ..ProxyGroupView::default()
            },
            ProxyGroupView {
                name: "Proxy".to_string(),
                group_type: "Selector".to_string(),
                now: "Selected-Tail".to_string(),
                all: nodes,
                hidden: false,
                ..ProxyGroupView::default()
            },
            ProxyGroupView {
                name: "GLOBAL".to_string(),
                group_type: "Selector".to_string(),
                now: "AutoBest".to_string(),
                all: vec![
                    make_node("AutoBest", None, true),
                    make_node("DIRECT", Some(1), true),
                ],
                hidden: false,
                ..ProxyGroupView::default()
            },
        ]);

        // 1. Rule mode: skips hidden & URLTest, selects `Proxy`, preserves `Selected-Tail`
        let rule_payload = build_widget_snapshot(&snap, 1_734_440_000_000);
        assert_eq!(rule_payload.schema_version, WIDGET_SNAPSHOT_SCHEMA_VERSION);
        assert_eq!(rule_payload.updated_at_ms, 1_734_440_000_000);
        assert_eq!(rule_payload.app_version, "2.0.5.11");
        assert!(rule_payload.core_running);
        assert!(rule_payload.proxy_active);
        assert!(rule_payload.sys_proxy_enabled);
        assert!(!rule_payload.tun_enabled);
        assert_eq!(rule_payload.mode, "rule");
        assert_eq!(rule_payload.theme, "dark");
        assert_eq!(rule_payload.language, "en-US");
        assert_eq!(rule_payload.active_group.as_deref(), Some("Proxy"));
        assert!(rule_payload.active_group_selectable);
        assert_eq!(rule_payload.active_proxy.as_deref(), Some("Selected-Tail"));
        assert_eq!(rule_payload.active_delay_ms, None);
        assert_eq!(rule_payload.upload_speed_bps, 12_345);
        assert_eq!(rule_payload.download_speed_bps, 987_654);
        assert_eq!(rule_payload.upload_history_bps.len(), 24);
        assert_eq!(rule_payload.upload_history_bps.first(), Some(&60));
        assert_eq!(rule_payload.upload_history_bps.last(), Some(&290));
        assert_eq!(rule_payload.download_history_bps.len(), 24);
        assert_eq!(rule_payload.active_connections, 2);
        assert_eq!(rule_payload.exit_ip.as_deref(), Some("203.0.113.42"));
        assert_eq!(rule_payload.exit_country.as_deref(), Some("Japan"));

        assert_eq!(rule_payload.quick_nodes.len(), 6);
        assert_eq!(rule_payload.quick_nodes[0].name, "Node-0");
        assert_eq!(rule_payload.quick_nodes[4].name, "Node-4");
        assert_eq!(rule_payload.quick_nodes[5].name, "Selected-Tail");
        assert!(rule_payload.quick_nodes[5].selected);
        assert!(!rule_payload
            .quick_nodes
            .iter()
            .any(|n| n.name == "Dead-Node"));

        // Verify exact camelCase JSON keys matching Swift WidgetKit model
        let json_val = serde_json::to_value(&rule_payload).expect("serialize payload");
        let obj = json_val.as_object().expect("root json object");
        for expected_key in [
            "schemaVersion",
            "updatedAtMs",
            "appVersion",
            "coreRunning",
            "proxyActive",
            "sysProxyEnabled",
            "tunEnabled",
            "mode",
            "theme",
            "language",
            "activeGroup",
            "activeGroupSelectable",
            "activeProxy",
            "activeDelayMs",
            "uploadSpeedBps",
            "downloadSpeedBps",
            "uploadHistoryBps",
            "downloadHistoryBps",
            "activeConnections",
            "exitIp",
            "exitCountry",
            "quickNodes",
        ] {
            assert!(
                obj.contains_key(expected_key),
                "missing expected camelCase JSON key '{expected_key}'"
            );
        }
        let first_node = obj["quickNodes"][0].as_object().expect("quickNode object");
        for node_key in ["name", "proxyType", "delayMs", "alive", "selected"] {
            assert!(
                first_node.contains_key(node_key),
                "missing expected quickNode camelCase key '{node_key}'"
            );
        }

        // 2. Global mode: picks `GLOBAL` and resolves secondary group delay (`AutoBest` -> `HK-Fast` = 19ms)
        snap.mihomo_config.mode = OutboundMode::Global;
        let global_payload = build_widget_snapshot(&snap, 1_734_440_001_000);
        assert_eq!(global_payload.mode, "global");
        assert_eq!(global_payload.active_group.as_deref(), Some("GLOBAL"));
        assert!(global_payload.active_group_selectable);
        assert_eq!(global_payload.active_proxy.as_deref(), Some("AutoBest"));
        assert_eq!(global_payload.active_delay_ms, Some(19));

        // 3. Fallback when no selectable group exists: picks first visible non-GLOBAL group
        snap.mihomo_config.mode = OutboundMode::Rule;
        snap.groups = Arc::new(vec![
            ProxyGroupView {
                name: "AutoOnly".to_string(),
                group_type: "URLTest".to_string(),
                now: "SG-01".to_string(),
                all: vec![make_node("SG-01", Some(33), true)],
                hidden: false,
                ..ProxyGroupView::default()
            },
            ProxyGroupView {
                name: "GLOBAL".to_string(),
                group_type: "Selector".to_string(),
                now: "AutoOnly".to_string(),
                all: vec![make_node("AutoOnly", None, true)],
                hidden: false,
                ..ProxyGroupView::default()
            },
        ]);
        let fallback_payload = build_widget_snapshot(&snap, 1_734_440_002_000);
        assert_eq!(fallback_payload.active_group.as_deref(), Some("AutoOnly"));
        assert!(!fallback_payload.active_group_selectable);
        assert_eq!(fallback_payload.active_delay_ms, Some(33));
    }

    #[test]
    fn write_widget_snapshot_atomically_persists_and_roundtrips() {
        let seq = BRIDGE_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "cp_widget_bridge_test_{}_{}",
            std::process::id(),
            seq
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp test dir");

        let mut snap = UiSnapshot {
            core_running: true,
            ..UiSnapshot::default()
        };
        snap.app_config.sys_proxy.enable = true;
        let payload = build_widget_snapshot(&snap, 1_734_440_123_456);

        write_widget_snapshot(&dir, &payload).expect("initial write_widget_snapshot");

        let mut updated_payload = payload.clone();
        updated_payload.updated_at_ms = 1_734_440_999_999;
        updated_payload.download_speed_bps = 42_000;
        write_widget_snapshot(&dir, &updated_payload).expect("overwrite write_widget_snapshot");

        let raw = std::fs::read_to_string(crate::dirs::widget_snapshot_path(&dir))
            .expect("read widget-snapshot.json");
        let parsed: WidgetSnapshotPayload =
            serde_json::from_str(&raw).expect("parse widget-snapshot.json");
        assert_eq!(parsed, updated_payload);

        let leftover_tmps: Vec<_> = std::fs::read_dir(&dir)
            .expect("read temp dir")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(
            leftover_tmps.is_empty(),
            "atomic write must leave no .tmp. files"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plist_app_group_parser_and_quick_node_dedup_work_cleanly() {
        let plist = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>org.nix18.clash-macaron</string>
  <key>ClashMacaronAppGroup</key>
  <string>ABC1234567.group.org.nix18.clash-macaron</string>
</dict></plist>"#;
        assert_eq!(
            parse_plist_string_key(plist, "ClashMacaronAppGroup").as_deref(),
            Some("ABC1234567.group.org.nix18.clash-macaron")
        );
        assert_eq!(parse_plist_string_key(plist, "MissingKey"), None);

        let group = ProxyGroupView {
            name: "Proxy".to_string(),
            group_type: "Selector".to_string(),
            now: "HK-01".to_string(),
            all: vec![
                ProxyNodeView {
                    name: "HK-01".to_string(),
                    proxy_type: "Trojan".to_string(),
                    alive: true,
                    delay_ms: Some(42),
                    udp: true,
                    smart_weight: None,
                    provider_name: None,
                },
                ProxyNodeView {
                    name: "HK-01".to_string(),
                    proxy_type: "Trojan".to_string(),
                    alive: true,
                    delay_ms: Some(42),
                    udp: true,
                    smart_weight: None,
                    provider_name: None,
                },
                ProxyNodeView {
                    name: "JP-01".to_string(),
                    proxy_type: "VMess".to_string(),
                    alive: true,
                    delay_ms: Some(80),
                    udp: true,
                    smart_weight: None,
                    provider_name: None,
                },
            ],
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        };
        let nodes = build_quick_nodes(&group, Some("HK-01"), true);
        assert_eq!(nodes.len(), 2, "duplicate node names must be deduplicated");
        assert_eq!(nodes[0].name, "HK-01");
        assert_eq!(nodes[1].name, "JP-01");
    }
}
