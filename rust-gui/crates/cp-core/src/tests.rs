use crate::{
    check_and_compile_runtime_config, dirs, factory, ipc, load_window_state, manager, platform,
    profile, save_window_state,
};
use cp_types::{
    AppConfig, ControledMihomoConfig, CoreVariant, LogEntry, LogLevel, OutboundMode,
    OverrideConfig, OverrideItem, ProfileConfig, ProfileItem, SmartCoreStrategy, TrafficSample,
    UiSnapshot, WindowSavedState,
};
use serde_yaml_ng::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempTestDir {
    path: PathBuf,
}

impl TempTestDir {
    fn new(prefix: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("cp_core_test_{prefix}_{pid}_{seq}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn portable_data_dir_detection_matches_upstream_rules() {
    let tmp = TempTestDir::new("portable");
    let exe_dir = tmp.path().join("app_bin");
    let appdata_dir = tmp.path().join("appdata");
    fs::create_dir_all(&exe_dir).unwrap();
    fs::create_dir_all(&appdata_dir).unwrap();

    // 1. Standard mode without PORTABLE marker
    let (std_path, is_portable) =
        dirs::resolve_data_dir_from(Some(&exe_dir), Some(&appdata_dir), false);
    assert!(!is_portable);
    assert_eq!(std_path, appdata_dir.join("mihomo-party"));

    // 2. Forced portable flag overrides platform directory
    let (forced_path, forced_portable) =
        dirs::resolve_data_dir_from(Some(&exe_dir), Some(&appdata_dir), true);
    assert!(forced_portable);
    assert_eq!(forced_path, exe_dir.join("data"));

    // 3. Sibling `PORTABLE` file triggers `<exe_dir>/data`
    fs::write(exe_dir.join("PORTABLE"), "").unwrap();
    let (marker_path, marker_portable) =
        dirs::resolve_data_dir_from(Some(&exe_dir), Some(&appdata_dir), false);
    assert!(marker_portable);
    assert_eq!(marker_path, exe_dir.join("data"));
}

#[test]
fn subdirs_and_atomic_write_leave_no_temp_files() {
    let tmp = TempTestDir::new("atomic");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();

    for expected in ["profiles", "override", "rules", "work", "logs", "cores"] {
        assert!(
            tmp.path().join(expected).is_dir(),
            "missing subdir {expected}"
        );
    }

    let target = tmp.path().join("config.yaml");
    dirs::atomic_write_str(&target, "core: mihomo\n").unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), "core: mihomo\n");

    dirs::atomic_write_str(&target, "core: mihomo-smart\n").unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), "core: mihomo-smart\n");

    let leftover_tmps: Vec<_> = fs::read_dir(tmp.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
        .collect();
    assert!(leftover_tmps.is_empty(), "temp files must be cleaned up");
}

#[test]
fn lossless_yaml_roundtrip_preserves_unknown_electron_fields() {
    let tmp = TempTestDir::new("lossless");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();

    // Pre-populate Electron config.yaml & mihomo.yaml with extra fields not modeled as typed Rust fields
    let raw_app = r#"
core: mihomo-alpha
silentStart: true
subStoreFrontendPort: 38123
customWebDavUrl: "https://dav.example.com/clash"
"#;
    dirs::atomic_write_str(&dirs::app_config_path(tmp.path()), raw_app).unwrap();

    let raw_mihomo = r#"
mixed-port: 7895
mode: rule
dns:
  enable: true
  enhanced-mode: fake-ip
  nameserver:
    - 223.5.5.5
sniffer:
  enable: true
"#;
    dirs::atomic_write_str(&dirs::mihomo_config_path(tmp.path()), raw_mihomo).unwrap();

    let mut app_cfg = dirs::load_or_init_app_config(tmp.path()).unwrap();
    assert_eq!(app_cfg.core, CoreVariant::MihomoAlpha);
    assert!(app_cfg.silent_start);
    app_cfg.delay_test_concurrency = 24;
    dirs::save_app_config(tmp.path(), &app_cfg).unwrap();

    let reparsed_app: Value =
        serde_yaml_ng::from_str(&fs::read_to_string(dirs::app_config_path(tmp.path())).unwrap())
            .unwrap();
    assert_eq!(reparsed_app["subStoreFrontendPort"], Value::from(38123));
    assert_eq!(
        reparsed_app["customWebDavUrl"],
        Value::String("https://dav.example.com/clash".to_string())
    );
    assert_eq!(reparsed_app["delayTestConcurrency"], Value::from(24));

    let mut mihomo_cfg = dirs::load_or_init_mihomo_config(tmp.path()).unwrap();
    assert_eq!(mihomo_cfg.mixed_port, 7895);
    mihomo_cfg.allow_lan = true;
    dirs::save_mihomo_config(tmp.path(), &mihomo_cfg).unwrap();

    let reparsed_mihomo: Value =
        serde_yaml_ng::from_str(&fs::read_to_string(dirs::mihomo_config_path(tmp.path())).unwrap())
            .unwrap();
    assert_eq!(
        reparsed_mihomo["dns"]["enhanced-mode"],
        Value::from("fake-ip")
    );
    assert_eq!(reparsed_mihomo["sniffer"]["enable"], Value::Bool(true));
    assert_eq!(reparsed_mihomo["allow-lan"], Value::Bool(true));
}

#[test]
fn window_state_roundtrip_and_min_dimensions_clamp() {
    let tmp = TempTestDir::new("winstate");
    let default_state = load_window_state(tmp.path());
    assert_eq!(default_state.width, 1080);
    assert_eq!(default_state.height, 740);

    let tiny = WindowSavedState {
        width: 120,
        height: 80,
        x: Some(150),
        y: Some(90),
        is_maximized: true,
        ..Default::default()
    };
    save_window_state(tmp.path(), &tiny).unwrap();

    let loaded = load_window_state(tmp.path());
    assert_eq!(loaded.width, 400);
    assert_eq!(loaded.height, 300);
    assert_eq!(loaded.x, Some(150));
    assert_eq!(loaded.y, Some(90));
    assert!(loaded.is_maximized);
}

#[test]
fn deep_merge_yaml_supports_prepend_append_and_force_replace() {
    let mut base: Value = serde_yaml_ng::from_str(
        r#"
dns:
  enable: true
  ipv6: false
  nameserver:
    - 1.1.1.1
rules:
  - DOMAIN,mid.example.com,PROXY
"#,
    )
    .unwrap();

    let patch: Value = serde_yaml_ng::from_str(
        r#"
+rules:
  - DOMAIN-SUFFIX,first.example.com,DIRECT
rules+:
  - MATCH,PROXY
dns!:
  enable: false
"#,
    )
    .unwrap();

    factory::deep_merge_yaml(&mut base, patch, true);

    assert_eq!(base["dns"]["enable"], Value::Bool(false));
    assert!(
        base["dns"]
            .as_mapping()
            .unwrap()
            .get("nameserver")
            .is_none(),
        "dns! must replace rather than merge prior keys"
    );

    let rules: Vec<&str> = base["rules"]
        .as_sequence()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(
        rules,
        vec![
            "DOMAIN-SUFFIX,first.example.com,DIRECT",
            "DOMAIN,mid.example.com,PROXY",
            "MATCH,PROXY"
        ]
    );
}

#[test]
fn skeleton_runtime_config_compiles_cleanly_when_empty() {
    let tmp = TempTestDir::new("skeleton");
    let out_path = check_and_compile_runtime_config(tmp.path()).unwrap();
    assert_eq!(out_path, dirs::work_config_path(tmp.path()));

    let doc: Value = serde_yaml_ng::from_str(&fs::read_to_string(&out_path).unwrap()).unwrap();
    assert_eq!(doc["mixed-port"], Value::from(7890));
    assert_eq!(doc["log-level"], Value::from("info"));
    assert!(doc["proxy-groups"]
        .as_sequence()
        .is_some_and(|g| !g.is_empty()));
    assert!(doc["rules"].as_sequence().is_some_and(|r| !r.is_empty()));
}

#[test]
fn full_six_stage_pipeline_with_overrides_rules_and_smart_core() {
    let tmp = TempTestDir::new("pipeline6");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();

    // Stage 1: Base profile with url-test, load-balance, and select groups
    let base_profile = r#"
proxies:
  - { name: "HK-01", type: ss, server: 1.2.3.4, port: 8388, cipher: aes-128-gcm, password: test }
  - { name: "JP-01", type: ss, server: 5.6.7.8, port: 8388, cipher: aes-128-gcm, password: test }
proxy-groups:
  - name: "Manual"
    type: select
    proxies: ["Auto-URL", "Balance-LB", "DIRECT"]
  - name: "Auto-URL"
    type: url-test
    proxies: ["HK-01", "JP-01"]
    url: "https://www.gstatic.com/generate_204"
    interval: 300
    expected-status: 204
  - name: "Balance-LB"
    type: load-balance
    proxies: ["HK-01", "JP-01"]
tun:
  route-exclude-address:
    - 192.168.50.0/24
rules:
  - DOMAIN,remove-me.test,REJECT
  - DOMAIN,keep.test,Manual
  - MATCH,Manual
"#;
    dirs::atomic_write_str(&dirs::profile_file_path(tmp.path(), "sub1"), base_profile).unwrap();

    // Stage 2: Global + profile-bound YAML overrides
    dirs::atomic_write_str(
        &dirs::override_file_path(tmp.path(), "ov_global", "yaml"),
        "ipv6: true\n+rules:\n  - DOMAIN,from-global-ov.test,DIRECT\n",
    )
    .unwrap();
    dirs::atomic_write_str(
        &dirs::override_file_path(tmp.path(), "ov_sub", "yaml"),
        "custom-tag: from-sub-override\n",
    )
    .unwrap();

    // Stage 3: Custom rule file with prepend, append, and delete
    dirs::atomic_write_str(
        &dirs::rule_file_path(tmp.path(), "sub1"),
        r#"
prepend:
  - DOMAIN-SUFFIX,priority.dev,DIRECT
append:
  - 1,DOMAIN-SUFFIX,before-match.dev,Manual
delete:
  - DOMAIN,remove-me.test,REJECT
"#,
    )
    .unwrap();

    let app_cfg = AppConfig {
        core: CoreVariant::MihomoSmart,
        enable_smart_core: true,
        enable_smart_override: true,
        smart_core_use_light_gbm: true,
        smart_core_collect_data: true,
        smart_core_strategy: SmartCoreStrategy::RoundRobin,
        ..AppConfig::default()
    };

    let mut mihomo_cfg = ControledMihomoConfig {
        mixed_port: 7899,
        log_level: "INVALID_LEVEL".to_string(),
        ..ControledMihomoConfig::default()
    };
    mihomo_cfg.tun.extra.insert(
        "route-exclude-address".to_string(),
        serde_yaml_ng::from_str("['10.10.0.0/16', '192.168.50.0/24']").unwrap(),
    );

    let profile_cfg = ProfileConfig {
        current: Some("sub1".to_string()),
        items: vec![ProfileItem {
            id: "sub1".to_string(),
            name: "Main Sub".to_string(),
            profile_type: "remote".to_string(),
            url: Some("https://example.com/sub".to_string()),
            interval: None,
            updated: None,
            extra_info: None,
            sub_info: None,
            overrides: vec!["ov_sub".to_string()],
            unknown: BTreeMap::new(),
        }],
        extra: BTreeMap::new(),
    };

    let override_cfg = OverrideConfig {
        items: vec![
            OverrideItem {
                id: "ov_global".to_string(),
                name: "Global Ov".to_string(),
                ext: "yaml".to_string(),
                global: true,
                extra: BTreeMap::new(),
            },
            OverrideItem {
                id: "ov_sub".to_string(),
                name: "Sub Ov".to_string(),
                ext: "yaml".to_string(),
                global: false,
                extra: BTreeMap::new(),
            },
        ],
        extra: BTreeMap::new(),
    };

    let compiled_path = factory::compile_runtime_config(
        tmp.path(),
        &app_cfg,
        &mihomo_cfg,
        &profile_cfg,
        &override_cfg,
    )
    .unwrap();

    let doc: Value = serde_yaml_ng::from_str(&fs::read_to_string(compiled_path).unwrap()).unwrap();

    // Verify override field & normalized log-level & controlled port
    assert_eq!(doc["custom-tag"], Value::from("from-sub-override"));
    assert_eq!(doc["mixed-port"], Value::from(7899));
    assert_eq!(doc["log-level"], Value::from("info"));

    // Verify Smart Core conversion on url-test and load-balance while preserving select
    let groups = doc["proxy-groups"].as_sequence().unwrap();
    assert_eq!(groups[0]["type"], Value::from("select"));
    for smart_group in [&groups[1], &groups[2]] {
        assert_eq!(smart_group["type"], Value::from("smart"));
        assert_eq!(smart_group["uselightgbm"], Value::Bool(true));
        assert_eq!(smart_group["collectdata"], Value::Bool(true));
        assert_eq!(smart_group["strategy"], Value::from("round-robin"));
        assert!(smart_group
            .as_mapping()
            .unwrap()
            .get("expected-status")
            .is_none());
    }

    // Verify deduplicated TUN route-exclude-address
    let excludes: Vec<&str> = doc["tun"]["route-exclude-address"]
        .as_sequence()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(excludes, vec!["192.168.50.0/24", "10.10.0.0/16"]);

    // Verify rules injection & deletion
    let rules: Vec<&str> = doc["rules"]
        .as_sequence()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(rules[0], "DOMAIN-SUFFIX,priority.dev,DIRECT");
    assert!(!rules.contains(&"DOMAIN,remove-me.test,REJECT"));
    assert_eq!(
        rules,
        vec![
            "DOMAIN-SUFFIX,priority.dev,DIRECT",
            "DOMAIN,from-global-ov.test,DIRECT",
            "DOMAIN,keep.test,Manual",
            "DOMAIN-SUFFIX,before-match.dev,Manual",
            "MATCH,Manual",
        ]
    );
}

#[test]
fn quick_rule_addition_deduplicates_and_prepends() {
    let tmp = TempTestDir::new("quickrule");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();

    let r1 = profile::add_quick_rule(
        tmp.path(),
        Some("p1"),
        "domain-suffix",
        "openai.com",
        "PROXY",
    )
    .unwrap();
    assert_eq!(r1, "DOMAIN-SUFFIX,openai.com,PROXY");

    let r2 =
        profile::add_quick_rule(tmp.path(), Some("p1"), "IP-CIDR", "1.1.1.1/32", "DIRECT").unwrap();
    assert_eq!(r2, "IP-CIDR,1.1.1.1/32,DIRECT");

    // Re-adding r1 moves it back to index 0 without duplicating
    profile::add_quick_rule(
        tmp.path(),
        Some("p1"),
        "DOMAIN-SUFFIX",
        "openai.com",
        "PROXY",
    )
    .unwrap();

    let raw = fs::read_to_string(dirs::rule_file_path(tmp.path(), "p1")).unwrap();
    let parsed: factory::RuleOverrideFile = serde_yaml_ng::from_str(&raw).unwrap();
    assert_eq!(
        parsed.prepend,
        vec![
            "DOMAIN-SUFFIX,openai.com,PROXY".to_string(),
            "IP-CIDR,1.1.1.1/32,DIRECT".to_string(),
        ]
    );
}

#[test]
fn subscription_user_agent_and_yaml_validator() {
    let ua = profile::build_subscription_user_agent("v2.0.5", "2.0.5.1");
    assert_eq!(ua, "mihomo.party/v2.0.5 (clash.meta; rust-native/2.0.5.1)");

    assert!(profile::validate_profile_yaml("").is_err());
    assert!(
        profile::validate_profile_yaml("<!DOCTYPE html><html><body>403</body></html>").is_err()
    );
    assert!(profile::validate_profile_yaml("- just\n- a\n- list").is_err());
    assert!(profile::validate_profile_yaml("proxies: []\nrules:\n  - MATCH,DIRECT\n").is_ok());
}

#[test]
fn local_profile_import_and_raw_yaml_editing() {
    let tmp = TempTestDir::new("localprof");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();

    let external_yaml = tmp.path().join("my-clash.yaml");
    fs::write(
        &external_yaml,
        "mixed-port: 7890\nrules:\n  - MATCH,DIRECT\n",
    )
    .unwrap();

    let mut cfg = ProfileConfig::default();
    let item =
        profile::import_local_profile(tmp.path(), &mut cfg, "My Local", &external_yaml).unwrap();
    assert_eq!(item.name, "My Local");
    assert_eq!(item.profile_type, "local");
    assert!(
        item.updated.unwrap_or(0) >= 1_700_000_000_000,
        "ProfileItem.updated must be millisecond unix timestamp"
    );
    assert_eq!(cfg.current.as_deref(), Some(item.id.as_str()));

    let loaded = profile::load_profile_raw_yaml(tmp.path(), &item.id).unwrap();
    assert!(loaded.contains("MATCH,DIRECT"));

    // Invalid YAML edit must be rejected without corrupting file
    assert!(
        profile::save_profile_raw_yaml(tmp.path(), &mut cfg, &item.id, "invalid: [unclosed")
            .is_err()
    );

    profile::save_profile_raw_yaml(
        tmp.path(),
        &mut cfg,
        &item.id,
        "proxies: []\nrules:\n  - DOMAIN,edited.dev,DIRECT\n  - MATCH,DIRECT\n",
    )
    .unwrap();
    let updated = profile::load_profile_raw_yaml(tmp.path(), &item.id).unwrap();
    assert!(updated.contains("edited.dev"));
}

#[test]
fn process_memory_sampling_and_statm_parser_are_accurate() {
    assert_eq!(
        platform::parse_linux_statm_rss_bytes("25000 4096 1200 100 0 3000 0\n", 4096),
        Some(4096 * 4096)
    );
    assert_eq!(platform::parse_linux_statm_rss_bytes("invalid", 4096), None);

    let rss = platform::current_process_rss_bytes();
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    {
        assert!(
            rss > 512 * 1024,
            "current process RSS should be > 512 KB, got {rss}"
        );
    }
    let _elevated = platform::is_process_elevated();
}

#[test]
fn ipc_url_normalization_and_delay_path_encoding() {
    assert_eq!(
        ipc::normalize_http_controller_url(":9090").as_deref(),
        Some("http://127.0.0.1:9090")
    );
    assert_eq!(
        ipc::normalize_http_controller_url("0.0.0.0:9097").as_deref(),
        Some("http://127.0.0.1:9097")
    );
    assert_eq!(
        ipc::normalize_http_controller_url("http://127.0.0.1:9090/").as_deref(),
        Some("http://127.0.0.1:9090")
    );

    let delay_path = ipc::build_proxy_delay_path(
        "🇭🇰 香港 IEPL 01",
        "https://www.gstatic.com/generate_204",
        5000,
    );
    assert!(delay_path.starts_with("/proxies/%F0%9F%87%AD%F0%9F%87%B0%20%E9%A6%99%E6%B8%AF"));
    assert!(delay_path.contains("url=https%3A%2F%2Fwww.gstatic.com%2Fgenerate_204"));
    assert!(delay_path.ends_with("&timeout=5000"));

    assert_eq!(ipc::encode_path_segment("."), "%2E");
    assert_eq!(ipc::encode_path_segment(".."), "%2E%2E");
    assert_eq!(ipc::encode_path_segment("HK/01"), "HK%2F01");
    assert!(
        ipc::build_proxy_delay_path("..", "https://www.gstatic.com/generate_204", 3000)
            .starts_with("/proxies/%2E%2E/delay?")
    );
    assert!(
        ipc::build_proxy_delay_path(".", "https://www.gstatic.com/generate_204", 3000)
            .starts_with("/proxies/%2E/delay?")
    );
}

#[test]
fn null_connections_payload_and_bounded_ring_queues() {
    let null_payload = br#"{"downloadTotal": 1024, "uploadTotal": 2048, "connections": null}"#;
    let parsed = ipc::parse_connection_snapshot_bytes(null_payload).unwrap();
    assert_eq!(parsed.download_total, 1024);
    assert_eq!(parsed.upload_total, 2048);
    assert!(parsed.connections.is_empty());

    let mut snap = UiSnapshot::default();
    for i in 0..85u64 {
        ipc::push_traffic_sample_bounded(&mut snap, TrafficSample { up: i, down: i * 2 });
    }
    assert_eq!(snap.traffic_history.len(), ipc::MAX_TRAFFIC_HISTORY_POINTS);
    assert_eq!(snap.traffic_history.front().unwrap().up, 25);
    assert_eq!(snap.traffic_history.back().unwrap().up, 84);

    for i in 0..530usize {
        ipc::push_log_entry_bounded(
            &mut snap,
            LogEntry {
                time: "12:00:00".to_string(),
                level: LogLevel::Info,
                payload: format!("line-{i}"),
            },
        );
    }
    assert_eq!(snap.logs.len(), ipc::MAX_LOG_RING_ENTRIES);
    assert_eq!(snap.logs.front().unwrap().payload, "line-30");
    assert_eq!(snap.logs.back().unwrap().payload, "line-529");
}

#[test]
fn locate_core_binary_prioritizes_sidecar_over_cores_dir() {
    let tmp = TempTestDir::new("locatebin");
    let sidecar = tmp.path().join("sidecar");
    let cores = tmp.path().join("cores");
    fs::create_dir_all(&sidecar).unwrap();
    fs::create_dir_all(&cores).unwrap();

    let ext = if cfg!(windows) { ".exe" } else { "" };
    let cores_bin = cores.join(format!("mihomo-smart{ext}"));
    fs::write(&cores_bin, b"dummy").unwrap();

    let search = vec![sidecar.clone(), cores.clone()];
    assert_eq!(
        manager::locate_core_binary_in_dirs(CoreVariant::MihomoSmart, &search),
        Some(cores_bin)
    );

    let sidecar_bin = sidecar.join(format!("mihomo-smart{ext}"));
    fs::write(&sidecar_bin, b"dummy").unwrap();
    assert_eq!(
        manager::locate_core_binary_in_dirs(CoreVariant::MihomoSmart, &search),
        Some(sidecar_bin)
    );

    // MihomoSpecific falls back to plain `mihomo` when `mihomo-specific` is absent, and prefers `mihomo-specific` when present
    let plain_bin = cores.join(format!("mihomo{ext}"));
    fs::write(&plain_bin, b"dummy").unwrap();
    assert_eq!(
        manager::locate_core_binary_in_dirs(CoreVariant::MihomoSpecific, &search),
        Some(plain_bin)
    );

    let specific_bin = sidecar.join(format!("mihomo-specific{ext}"));
    fs::write(&specific_bin, b"dummy").unwrap();
    assert_eq!(
        manager::locate_core_binary_in_dirs(CoreVariant::MihomoSpecific, &search),
        Some(specific_bin.clone())
    );
    fs::remove_file(cores.join(format!("mihomo{ext}"))).unwrap();
    assert_eq!(
        manager::locate_core_binary_in_dirs(CoreVariant::Mihomo, &search),
        Some(specific_bin)
    );
}

#[tokio::test]
async fn mihomo_client_http_bearer_and_semaphore_group_delay() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server_task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let Ok(n) = socket.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let req_str = String::from_utf8_lossy(&buf[..n]);
                let first_line = req_str.lines().next().unwrap_or("");

                if !req_str
                    .to_ascii_lowercase()
                    .contains("authorization: bearer s3cr3t")
                {
                    let resp = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 27\r\nConnection: close\r\n\r\n{\"message\":\"unauthorized\"}";
                    let _ = socket.write_all(resp.as_bytes()).await;
                    return;
                }

                let body = if first_line.starts_with("GET /version ") {
                    r#"{"meta":true,"version":"Mihomo Meta v1.19.3"}"#.to_string()
                } else if first_line.starts_with("GET /proxies ") {
                    r#"{"proxies":{"GLOBAL":{"name":"GLOBAL","type":"Selector","now":"Proxy","all":["Proxy","DIRECT"]},"Proxy":{"name":"Proxy","type":"Selector","now":"HK-1","all":["HK-1","JP-1"]},"HK-1":{"name":"HK-1","type":"Shadowsocks","alive":true,"udp":true,"history":[{"delay":42}]},"JP-1":{"name":"JP-1","type":"Trojan","alive":true,"udp":true,"history":[{"delay":0}]}}}"#.to_string()
                } else if first_line.contains("/delay?") {
                    if first_line.contains("HK-1") {
                        r#"{"delay":36}"#.to_string()
                    } else {
                        r#"{"delay":68}"#.to_string()
                    }
                } else {
                    "{}".to_string()
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            });
        }
    });

    let endpoint = ipc::IpcEndpoint::Http {
        base_url: format!("http://{addr}"),
        secret: Some("s3cr3t".to_string()),
    };
    let client = ipc::MihomoClient::new(endpoint);

    let ver = client.get_version().await.unwrap();
    assert_eq!(ver, "Mihomo Meta v1.19.3");

    let groups = client
        .get_proxies_with_context(OutboundMode::Rule, &["Proxy".to_string()])
        .await
        .unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].name, "Proxy");
    assert_eq!(groups[0].all[0].delay_ms, Some(42));
    assert_eq!(groups[0].all[1].delay_ms, None);

    client.select_proxy("Proxy", "JP-1").await.unwrap();

    let delays = client
        .test_group_delays_concurrent(
            vec!["HK-1".to_string(), "JP-1".to_string()],
            "https://www.gstatic.com/generate_204",
            3000,
            2,
        )
        .await;
    assert_eq!(delays.get("HK-1").copied().flatten(), Some(36));
    assert_eq!(delays.get("JP-1").copied().flatten(), Some(68));

    server_task.abort();
}

#[cfg(windows)]
#[tokio::test]
async fn mihomo_client_windows_named_pipe_transport_works() {
    use tokio::net::windows::named_pipe::ServerOptions;

    let pipe_name = format!(
        r"\\.\pipe\MihomoParty\test-cp-core-{}-{}",
        std::process::id(),
        TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let server = ServerOptions::new()
        .first_pipe_instance(true)
        .create(&pipe_name)
        .expect("create named pipe test server");

    let server_handle = tokio::spawn(async move {
        let mut srv = server;
        srv.connect().await.expect("accept named pipe client");
        let mut buf = vec![0u8; 2048];
        let _ = srv.read(&mut buf).await.unwrap();
        let body = r#"{"version":"v1.19.3-pipe"}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        srv.write_all(resp.as_bytes()).await.unwrap();
        srv.flush().await.unwrap();
    });

    let client = ipc::MihomoClient::new(ipc::IpcEndpoint::NamedPipe(pipe_name));
    let version = client.get_version().await.expect("get version over pipe");
    assert_eq!(version, "v1.19.3-pipe");
    server_handle.await.unwrap();
}

#[tokio::test]
async fn start_core_runtime_and_command_dispatch_end_to_end() {
    use crate::{start_core_runtime, CoreHandle, CoreInitOptions};
    use cp_types::{AppLanguage, CoreCommand, ThemeMode};
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let tmp = TempTestDir::new("e2e_runtime");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();
    dirs::atomic_write_str(
        &dirs::mihomo_config_path(tmp.path()),
        "mixed-port: 0\nmode: rule\n",
    )
    .unwrap();

    let repaint_hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&repaint_hits);
    let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        hits_clone.fetch_add(1, Ordering::Relaxed);
    });

    let opts = CoreInitOptions {
        display_version: "2.0.5.1".to_string(),
        upstream_version: "2.0.5".to_string(),
        force_portable: true,
        startup_instant: Instant::now(),
        data_dir_override: Some(tmp.path().to_path_buf()),
        allow_external_attach: false,
    };

    let CoreHandle {
        cmd_tx,
        snapshot,
        mut shutdown_done_rx,
        ..
    } = start_core_runtime(opts, notify)
        .await
        .expect("start core runtime");

    {
        let snap = snapshot.read();
        assert_eq!(snap.display_version, "2.0.5.1");
        assert_eq!(snap.upstream_version, "2.0.5");
        assert!(snap.metrics.is_portable);
        assert_eq!(snap.data_dir, tmp.path());
    }

    cmd_tx
        .send(CoreCommand::UpdateAppPreferences {
            theme: ThemeMode::Dark,
            language: AppLanguage::EnUs,
            show_floating_window: false,
            release_window_on_close: true,
            hide_unavailable_proxies: true,
            enable_smart_override: true,
            smart_use_light_gbm: true,
            smart_collect_data: false,
            smart_strategy: SmartCoreStrategy::StickySessions,
            delay_test_url: "https://cp.cloudflare.com/generate_204".to_string(),
            delay_test_timeout: 4500,
            delay_test_concurrency: 12,
        })
        .unwrap();

    cmd_tx
        .send(CoreCommand::AddQuickRule {
            rule_type: "DOMAIN-SUFFIX".to_string(),
            payload: "rust-lang.org".to_string(),
            target: "DIRECT".to_string(),
        })
        .unwrap();

    cmd_tx.send(CoreCommand::Shutdown).unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        while !*shutdown_done_rx.borrow_and_update() {
            if shutdown_done_rx.changed().await.is_err() {
                break;
            }
        }
    })
    .await
    .expect("shutdown_done_rx must signal true promptly");

    assert!(*shutdown_done_rx.borrow());
    {
        let snap = snapshot.read();
        assert!(snap.quit_requested);
        assert_eq!(snap.app_config.app_theme, ThemeMode::Dark);
        assert_eq!(snap.app_config.language, AppLanguage::EnUs);
        assert!(snap.app_config.hide_unavailable_proxies);
    }
    assert!(repaint_hits.load(Ordering::Relaxed) > 0);
}

#[test]
fn corrupted_yaml_backup_and_xdg_relative_path_filtering() {
    let tmp = TempTestDir::new("corrupt_bak");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();

    let cfg_path = dirs::app_config_path(tmp.path());
    let broken_raw = "core: [unclosed_sequence\nsilentStart: maybe\n";
    fs::write(&cfg_path, broken_raw).unwrap();

    assert!(dirs::load_or_init_app_config(tmp.path()).is_err());
    assert_eq!(
        fs::read_to_string(&cfg_path).unwrap(),
        broken_raw,
        "failed load must never overwrite original corrupted YAML"
    );

    let bak_path = dirs::backup_corrupted_yaml(&cfg_path)
        .unwrap()
        .expect("non-empty corrupted YAML must be backed up");
    let bak_name = bak_path.file_name().unwrap().to_string_lossy();
    assert!(bak_name.starts_with("config.yaml.bak."));
    assert_eq!(fs::read_to_string(&bak_path).unwrap(), broken_raw);

    // Missing or whitespace-only files return Ok(None)
    assert!(dirs::backup_corrupted_yaml(&tmp.path().join("absent.yaml"))
        .unwrap()
        .is_none());
    let empty_path = tmp.path().join("blank.yaml");
    fs::write(&empty_path, "   \n\t  ").unwrap();
    assert!(dirs::backup_corrupted_yaml(&empty_path).unwrap().is_none());

    // XDG_CONFIG_HOME must ignore relative paths per XDG specification
    let home = tmp.path().join("fake_home");
    assert_eq!(
        dirs::resolve_xdg_config_base(Some(std::ffi::OsStr::new("relative/config")), Some(&home)),
        Some(home.join(".config"))
    );
    assert_eq!(
        dirs::resolve_xdg_config_base(Some(tmp.path().as_os_str()), Some(&home)),
        Some(tmp.path().to_path_buf())
    );
}

#[test]
fn path_traversal_blocked_across_dirs_profile_and_factory() {
    let tmp = TempTestDir::new("traversal");
    let data_dir = tmp.path().join("data");
    dirs::ensure_data_subdirs(&data_dir).unwrap();

    let outside_secret = tmp.path().join("secret.yaml");
    fs::write(&outside_secret, "proxies: []\nrules:\n  - MATCH,REJECT\n").unwrap();

    for bad_id in [
        "",
        "   ",
        ".",
        "..",
        "../secret",
        "..\\secret",
        "/etc/passwd",
        "C:\\Windows\\win.ini",
        "nested/id",
        "null\0byte",
    ] {
        assert!(
            dirs::validate_safe_id(bad_id).is_err(),
            "expected unsafe id '{bad_id}' to be rejected"
        );
    }
    assert_eq!(dirs::validate_safe_id("1960abcdef").unwrap(), "1960abcdef");
    assert_eq!(
        dirs::validate_safe_id(" sub_01-ok.v2 ").unwrap(),
        "sub_01-ok.v2"
    );

    // Override extension whitelist
    assert_eq!(
        dirs::override_file_path(&data_dir, "ov1", ".yml"),
        dirs::override_dir(&data_dir).join("ov1.yml")
    );
    assert_eq!(
        dirs::override_file_path(&data_dir, "ov1", "js"),
        dirs::override_dir(&data_dir).join("ov1.js")
    );
    assert_eq!(
        dirs::override_file_path(&data_dir, "ov1", "log"),
        dirs::override_dir(&data_dir).join("ov1.log")
    );
    assert_eq!(
        dirs::override_file_path(&data_dir, "ov1", "../../evil"),
        dirs::override_dir(&data_dir).join("ov1.yaml")
    );

    // Profile & quick-rule traversal rejection
    let mut pcfg = ProfileConfig::default();
    assert!(profile::load_profile_raw_yaml(&data_dir, "../secret").is_err());
    assert!(profile::save_profile_raw_yaml(
        &data_dir,
        &mut pcfg,
        "../secret",
        "proxies: []\nrules:\n  - MATCH,DIRECT\n"
    )
    .is_err());
    assert_eq!(
        fs::read_to_string(&outside_secret).unwrap(),
        "proxies: []\nrules:\n  - MATCH,REJECT\n"
    );
    assert!(
        profile::add_quick_rule(&data_dir, Some("../secret"), "DOMAIN", "a.com", "DIRECT").is_err()
    );

    // Factory compile traversal rejection on base profile and override IDs
    let bad_profile_cfg = ProfileConfig {
        current: Some("../secret".to_string()),
        ..ProfileConfig::default()
    };
    assert!(factory::compile_runtime_config(
        &data_dir,
        &AppConfig::default(),
        &ControledMihomoConfig::default(),
        &bad_profile_cfg,
        &OverrideConfig::default(),
    )
    .is_err());

    let bad_override_cfg = OverrideConfig {
        items: vec![OverrideItem {
            id: "../secret".to_string(),
            name: "Evil".to_string(),
            ext: "yaml".to_string(),
            global: true,
            extra: BTreeMap::new(),
        }],
        extra: BTreeMap::new(),
    };
    assert!(factory::compile_runtime_config(
        &data_dir,
        &AppConfig::default(),
        &ControledMihomoConfig::default(),
        &ProfileConfig::default(),
        &bad_override_cfg,
    )
    .is_err());
}

#[test]
fn control_dns_false_preserves_subscription_dns_and_smart_tun_excludes_proxy_ips() {
    let tmp = TempTestDir::new("dns_smart_tun");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();

    let sub_with_dns = r#"
proxies:
  - { name: "V4-A", type: ss, server: "203.0.113.10", port: 443, cipher: aes-128-gcm, password: p }
  - { name: "V4-DUP", type: ss, server: "203.0.113.10", port: 8443, cipher: aes-128-gcm, password: p }
  - { name: "V6-A", type: ss, server: "2001:db8::88", port: 443, cipher: aes-128-gcm, password: p }
  - { name: "DOMAIN-A", type: ss, server: "hk.node.example.com", port: 443, cipher: aes-128-gcm, password: p }
proxy-groups:
  - { name: "PROXY", type: url-test, proxies: ["V4-A", "V6-A", "DOMAIN-A"] }
dns:
  enable: true
  nameserver:
    - 8.8.8.8
hosts:
  router.local: 192.168.1.1
sniffer:
  enable: false
rules:
  - MATCH,PROXY
"#;
    dirs::atomic_write_str(
        &dirs::profile_file_path(tmp.path(), "sub_dns"),
        sub_with_dns,
    )
    .unwrap();

    let profile_cfg = ProfileConfig {
        current: Some("sub_dns".to_string()),
        items: vec![ProfileItem {
            id: "sub_dns".to_string(),
            name: "DNS Sub".to_string(),
            profile_type: "local".to_string(),
            url: None,
            interval: None,
            updated: None,
            extra_info: None,
            sub_info: None,
            overrides: Vec::new(),
            unknown: BTreeMap::new(),
        }],
        extra: BTreeMap::new(),
    };

    let mut mihomo_cfg = ControledMihomoConfig::default();
    mihomo_cfg.tun.enable = true;
    mihomo_cfg.tun.extra.insert(
        "dns-hijack".to_string(),
        serde_yaml_ng::from_str("['any:53']").unwrap(),
    );
    mihomo_cfg.extra.insert(
        "dns".to_string(),
        serde_yaml_ng::from_str(
            "enable: true\nnameserver:\n  - 223.5.5.5\nnameserver-policy:\n  '+.corp': '10.0.0.1'\n",
        )
        .unwrap(),
    );
    mihomo_cfg.extra.insert(
        "hosts".to_string(),
        serde_yaml_ng::from_str("override.local: 10.0.0.2\n").unwrap(),
    );
    mihomo_cfg.extra.insert(
        "sniffer".to_string(),
        serde_yaml_ng::from_str("enable: true\n").unwrap(),
    );
    mihomo_cfg
        .extra
        .insert("lan-allowed-ips".to_string(), Value::Sequence(Vec::new()));

    // 1. Default `controlDns == false`, `controlSniff == true`, Smart Core + TUN enabled
    let app_cfg = AppConfig {
        core: CoreVariant::MihomoSmart,
        enable_smart_core: true,
        enable_smart_override: true,
        ..AppConfig::default()
    };

    let out1 = factory::compile_runtime_config(
        tmp.path(),
        &app_cfg,
        &mihomo_cfg,
        &profile_cfg,
        &OverrideConfig::default(),
    )
    .unwrap();
    let doc1: Value = serde_yaml_ng::from_str(&fs::read_to_string(out1).unwrap()).unwrap();

    assert_eq!(
        doc1["dns"]["nameserver"][0],
        Value::from("8.8.8.8"),
        "controlDns: false must preserve subscription DNS"
    );
    assert_eq!(doc1["hosts"]["router.local"], Value::from("192.168.1.1"));
    assert!(doc1["hosts"]
        .as_mapping()
        .unwrap()
        .get("override.local")
        .is_none());
    assert_eq!(
        doc1["sniffer"]["enable"],
        Value::Bool(true),
        "controlSniff defaults to true"
    );
    assert!(
        doc1.as_mapping().unwrap().get("lan-allowed-ips").is_none(),
        "empty lan-allowed-ips must be stripped"
    );

    let excludes: Vec<&str> = doc1["tun"]["route-exclude-address"]
        .as_sequence()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(excludes, vec!["203.0.113.10/32", "2001:db8::88/128"]);

    // 2. When `controlDns == false` and profile does NOT enable DNS, `tun.dns-hijack` must be reset to `[]`
    let out_skeleton = factory::compile_runtime_config(
        tmp.path(),
        &app_cfg,
        &mihomo_cfg,
        &ProfileConfig::default(),
        &OverrideConfig::default(),
    )
    .unwrap();
    let doc_skel: Value =
        serde_yaml_ng::from_str(&fs::read_to_string(out_skeleton).unwrap()).unwrap();
    assert_eq!(doc_skel["tun"]["dns-hijack"], Value::Sequence(Vec::new()));

    // 3. When `controlDns == true`, `useNameserverPolicy == false`, `controlSniff == false`
    let mut app_ctrl = AppConfig::default();
    app_ctrl
        .extra
        .insert("controlDns".to_string(), Value::Bool(true));
    app_ctrl
        .extra
        .insert("useNameserverPolicy".to_string(), Value::Bool(false));
    app_ctrl
        .extra
        .insert("controlSniff".to_string(), Value::Bool(false));

    let out3 = factory::compile_runtime_config(
        tmp.path(),
        &app_ctrl,
        &mihomo_cfg,
        &profile_cfg,
        &OverrideConfig::default(),
    )
    .unwrap();
    let doc3: Value = serde_yaml_ng::from_str(&fs::read_to_string(out3).unwrap()).unwrap();
    assert_eq!(doc3["dns"]["nameserver"][0], Value::from("223.5.5.5"));
    assert!(doc3["dns"]
        .as_mapping()
        .unwrap()
        .get("nameserver-policy")
        .is_none());
    assert_eq!(doc3["sniffer"]["enable"], Value::Bool(false));
}

#[tokio::test]
async fn offline_geo_sync_and_non_utf8_bounded_log_forwarder() {
    use std::sync::Arc;

    let tmp = TempTestDir::new("geo_and_log");
    let src_files = tmp.path().join("bundled_files");
    let work_dir = tmp.path().join("work");
    fs::create_dir_all(&src_files).unwrap();
    fs::create_dir_all(&work_dir).unwrap();

    for name in dirs::BUNDLED_GEO_FILES {
        fs::write(src_files.join(name), format!("bundled-{name}")).unwrap();
    }
    // Pre-create one 0-byte file (must be replaced) and one non-empty custom file (must be preserved)
    fs::write(work_dir.join("geoip.dat"), b"").unwrap();
    fs::write(work_dir.join("country.mmdb"), b"custom-mmdb").unwrap();

    dirs::sync_geo_files_from_dirs(&[src_files], &work_dir);

    assert_eq!(
        fs::read_to_string(work_dir.join("country.mmdb")).unwrap(),
        "custom-mmdb"
    );
    assert_eq!(
        fs::read_to_string(work_dir.join("geoip.dat")).unwrap(),
        "bundled-geoip.dat"
    );
    assert_eq!(
        fs::read_to_string(work_dir.join("BundleMRS.7z")).unwrap(),
        "bundled-BundleMRS.7z"
    );

    // Log forwarder must drain non-UTF-8 bytes until EOF without EPIPE and enforce byte limit
    let log_path = tmp.path().join("core-test.log");
    let counter = Arc::new(AtomicU64::new(0));
    let (mut pipe_tx, pipe_rx) = tokio::io::duplex(256);
    let forwarder =
        manager::spawn_core_log_forwarder_with_limit(pipe_rx, log_path.clone(), counter, 32);

    let non_utf8_chunk = [0xffu8, 0xfe, 0xfd, 0x00, b'M', b'i', b'h', b'o', b'm', b'o'];
    pipe_tx.write_all(&non_utf8_chunk).await.unwrap();
    pipe_tx.write_all(&[b'X'; 512]).await.unwrap();
    drop(pipe_tx);

    forwarder.await.unwrap();
    let logged_bytes = fs::read(&log_path).unwrap();
    assert_eq!(logged_bytes.len(), 32);
    assert_eq!(&logged_bytes[..10], non_utf8_chunk.as_slice());
}

#[tokio::test]
async fn runtime_backup_warning_yaml_revision_and_nonblocking_shutdown() {
    use crate::{start_core_runtime, CoreHandle, CoreInitOptions};
    use cp_types::{CoreCommand, ToastLevel};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let tmp = TempTestDir::new("rev_shutdown");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();
    dirs::atomic_write_str(
        &dirs::mihomo_config_path(tmp.path()),
        "mixed-port: 0\nmode: rule\n",
    )
    .unwrap();
    fs::write(dirs::override_config_path(tmp.path()), "items: [broken").unwrap();

    let local_src = tmp.path().join("import.yaml");
    fs::write(&local_src, "proxies: []\nrules:\n  - MATCH,DIRECT\n").unwrap();

    let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let CoreHandle {
        cmd_tx,
        snapshot,
        mut shutdown_done_rx,
        ..
    } = start_core_runtime(
        CoreInitOptions {
            display_version: "2.0.5.1".to_string(),
            upstream_version: "2.0.5".to_string(),
            force_portable: true,
            startup_instant: Instant::now(),
            data_dir_override: Some(tmp.path().to_path_buf()),
            allow_external_attach: false,
        },
        notify,
    )
    .await
    .unwrap();

    // Corrupted override.yaml must have triggered a Warning toast and `.bak.` file
    {
        let snap = snapshot.read();
        assert!(snap.toasts.iter().any(|t| t.level == ToastLevel::Warning));
    }
    let has_bak = fs::read_dir(tmp.path()).unwrap().flatten().any(|e| {
        e.file_name()
            .to_string_lossy()
            .starts_with("override.yaml.bak.")
    });
    assert!(has_bak, "corrupted override.yaml must be backed up on init");

    // Import local profile, then verify LoadProfileRawYaml & SaveProfileRawYaml bump editing_profile_revision
    cmd_tx
        .send(CoreCommand::ImportLocalProfile {
            name: "RevTest".to_string(),
            source_path: local_src,
        })
        .unwrap();

    let mut imported_id = None;
    for _ in 0..40 {
        if let Some(first) = snapshot.read().profiles.items.first() {
            imported_id = Some(first.id.clone());
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let prof_id = imported_id.expect("profile imported");

    cmd_tx
        .send(CoreCommand::LoadProfileRawYaml {
            id: prof_id.clone(),
        })
        .unwrap();
    for _ in 0..40 {
        let ready = {
            let snap = snapshot.read();
            snap.editing_profile_revision >= 1 && !snap.editing_profile_loading
        };
        if ready {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(snapshot.read().editing_profile_revision, 1);
    assert!(!snapshot.read().editing_profile_loading);

    cmd_tx
        .send(CoreCommand::SaveProfileRawYaml {
            id: prof_id,
            yaml_content: "proxies: []\nrules:\n  - DOMAIN,rev2.example,DIRECT\n  - MATCH,DIRECT\n"
                .to_string(),
        })
        .unwrap();
    for _ in 0..40 {
        if snapshot.read().editing_profile_revision >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(snapshot.read().editing_profile_revision, 2);
    assert!(!snapshot.read().editing_profile_loading);

    // Start a stalled TCP listener simulating a hung subscription provider, then immediately Shutdown
    let slow_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let slow_addr = slow_listener.local_addr().unwrap();
    let stall_server = tokio::spawn(async move {
        if let Ok((_sock, _)) = slow_listener.accept().await {
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    });

    cmd_tx
        .send(CoreCommand::AddRemoteProfile {
            name: "HungSub".to_string(),
            url: format!("http://{slow_addr}/sub.yaml"),
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    cmd_tx.send(CoreCommand::Shutdown).unwrap();

    tokio::time::timeout(Duration::from_millis(1500), async {
        while !*shutdown_done_rx.borrow_and_update() {
            if shutdown_done_rx.changed().await.is_err() {
                break;
            }
        }
    })
    .await
    .expect("Shutdown must complete promptly without waiting for hung remote download");

    stall_server.abort();
}

#[cfg(unix)]
#[test]
fn unix_socket_security_validates_type_and_uid() {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    let tmp = TempTestDir::new("unix_sock_sec");
    let euid = unsafe { libc::geteuid() };
    let sec_dir = tmp.path().join("runtime_dir");
    manager::prepare_secure_unix_socket_dir(&sec_dir, euid).unwrap();

    let dir_mode = fs::symlink_metadata(&sec_dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700);

    let real_sock = sec_dir.join("mihomo-rust-test.sock");
    let _listener = UnixListener::bind(&real_sock).unwrap();
    assert!(manager::is_trusted_unix_socket(&real_sock, euid));

    let fake_file_sock = sec_dir.join("mihomo-party-fake.sock");
    fs::write(&fake_file_sock, b"not a socket").unwrap();
    assert!(!manager::is_trusted_unix_socket(&fake_file_sock, euid));

    let symlink_sock = sec_dir.join("mihomo-party-link.sock");
    std::os::unix::fs::symlink(&real_sock, &symlink_sock).unwrap();
    assert!(!manager::is_trusted_unix_socket(&symlink_sock, euid));
}

#[test]
fn disabled_local_external_controller_strips_inherited_subscription_listener_and_resolves_proxy_port(
) {
    let tmp = TempTestDir::new("ext_ctl_strip");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();

    let sub_yaml = r#"
external-controller: "0.0.0.0:9090"
external-ui: "ui"
external-ui-url: "https://example.com/ui.zip"
external-controller-cors:
  allow-origins: ["*"]
proxies: []
rules:
  - MATCH,DIRECT
"#;
    fs::write(dirs::profile_file_path(tmp.path(), "sub1"), sub_yaml).unwrap();

    let app_cfg = AppConfig::default();
    let mut mihomo_cfg = ControledMihomoConfig {
        external_controller: Some(String::new()),
        ..Default::default()
    };
    let prof_cfg = ProfileConfig {
        current: Some("sub1".to_string()),
        items: vec![ProfileItem {
            id: "sub1".to_string(),
            name: "Sub 1".to_string(),
            profile_type: "remote".to_string(),
            url: None,
            interval: None,
            updated: None,
            extra_info: None,
            sub_info: None,
            overrides: Vec::new(),
            unknown: Default::default(),
        }],
        extra: Default::default(),
    };
    let ov_cfg = OverrideConfig::default();

    let out_path =
        factory::compile_runtime_config(tmp.path(), &app_cfg, &mihomo_cfg, &prof_cfg, &ov_cfg)
            .unwrap();
    let compiled: Value = serde_yaml_ng::from_str(&fs::read_to_string(out_path).unwrap()).unwrap();
    let map = compiled.as_mapping().unwrap();
    assert!(!map.contains_key("external-controller"));
    assert!(!map.contains_key("external-ui"));
    assert!(!map.contains_key("external-ui-url"));
    assert!(!map.contains_key("external-controller-cors"));

    // Verify system proxy port fallback: mixed_port -> http port -> None when only socks_port > 0
    assert_eq!(
        platform::effective_system_proxy_port(&mihomo_cfg),
        Some(7890)
    );
    mihomo_cfg.mixed_port = 0;
    mihomo_cfg.port = 7891;
    mihomo_cfg.socks_port = 7892;
    assert_eq!(
        platform::effective_system_proxy_port(&mihomo_cfg),
        Some(7891)
    );
    mihomo_cfg.port = 0;
    assert_eq!(platform::effective_system_proxy_port(&mihomo_cfg), None);
}

#[tokio::test]
async fn single_instance_guard_forwards_deep_links_and_wakes_primary() {
    use crate::instance::{acquire_or_handoff, InstanceAcquireOutcome, InstanceHandoffPayload};
    use cp_types::{CoreCommand, UiSnapshot};
    use parking_lot::RwLock;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let tmp = TempTestDir::new("single_inst");
    let data_dir = tmp.path().to_path_buf();

    let first = acquire_or_handoff(
        &data_dir,
        InstanceHandoffPayload {
            wake: true,
            deep_link: None,
            replace_running: false,
        },
    )
    .expect("acquire primary instance");
    let mut primary_guard = match first {
        InstanceAcquireOutcome::Primary(g) => g,
        InstanceAcquireOutcome::ForwardedToRunning => panic!("expected primary guard"),
    };

    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let snapshot = Arc::new(RwLock::new(UiSnapshot::default()));
    let wake_hits = Arc::new(AtomicUsize::new(0));
    let wake_hits_cb = Arc::clone(&wake_hits);
    let wake_cb: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        wake_hits_cb.fetch_add(1, Ordering::SeqCst);
    });

    primary_guard
        .spawn_handoff_server(cmd_tx, Arc::clone(&snapshot), wake_cb)
        .expect("start handoff server");

    let dir_for_second = data_dir.clone();
    let second = tokio::task::spawn_blocking(move || {
        acquire_or_handoff(
            &dir_for_second,
            InstanceHandoffPayload {
                wake: true,
                deep_link: Some((
                    "Forwarded Airport".to_string(),
                    "https://sub.example.com/clash?token=a+b".to_string(),
                )),
                replace_running: false,
            },
        )
    })
    .await
    .unwrap()
    .expect("secondary handoff succeeds");

    assert!(matches!(second, InstanceAcquireOutcome::ForwardedToRunning));

    let forwarded_cmd = tokio::time::timeout(std::time::Duration::from_secs(2), cmd_rx.recv())
        .await
        .expect("handoff command timeout")
        .expect("channel open");
    match forwarded_cmd {
        CoreCommand::AddRemoteProfile { name, url } => {
            assert_eq!(name, "Forwarded Airport");
            assert_eq!(url, "https://sub.example.com/clash?token=a+b");
        }
        other => panic!("unexpected command: {other:?}"),
    }
    assert!(snapshot.read().show_window_requested);
    assert_eq!(wake_hits.load(Ordering::SeqCst), 1);

    // Elevated restart (`replace_running: true`) must wait for primary lock release instead of exiting
    let dir_for_replace = data_dir.clone();
    let replace_task = tokio::task::spawn_blocking(move || {
        acquire_or_handoff(
            &dir_for_replace,
            InstanceHandoffPayload {
                wake: true,
                deep_link: None,
                replace_running: true,
            },
        )
    });

    let shutdown_cmd = tokio::time::timeout(std::time::Duration::from_secs(2), cmd_rx.recv())
        .await
        .expect("replace shutdown command timeout")
        .expect("channel open");
    assert!(matches!(shutdown_cmd, CoreCommand::Shutdown));
    assert!(snapshot.read().quit_requested);

    // Simulate the original window taking 120ms to finish exiting before releasing its lock
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    drop(primary_guard);

    let elevated_outcome = replace_task
        .await
        .unwrap()
        .expect("elevated takeover succeeds");
    assert!(matches!(
        elevated_outcome,
        InstanceAcquireOutcome::Primary(_)
    ));
}

#[test]
fn quick_rule_preserves_sequence_form_rules_and_refuses_corrupt_overwrite() {
    let tmp = TempTestDir::new("seq_rules");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();

    let seq_path = dirs::rule_file_path(tmp.path(), "prof1");
    fs::write(
        &seq_path,
        "- DOMAIN-SUFFIX,existing.example,PROXY\n- IP-CIDR,10.0.0.0/8,DIRECT\n",
    )
    .unwrap();

    let added =
        profile::add_quick_rule(tmp.path(), Some("prof1"), "DOMAIN", "new.example", "DIRECT")
            .expect("add quick rule to sequence file");
    assert_eq!(added, "DOMAIN,new.example,DIRECT");

    let saved: factory::RuleOverrideFile =
        serde_yaml_ng::from_str(&fs::read_to_string(&seq_path).unwrap()).unwrap();
    assert_eq!(
        saved.prepend,
        vec![
            "DOMAIN,new.example,DIRECT",
            "DOMAIN-SUFFIX,existing.example,PROXY",
            "IP-CIDR,10.0.0.0/8,DIRECT",
        ]
    );

    // Corrupt YAML must return Err and leave the original bytes untouched
    let corrupt_path = dirs::rule_file_path(tmp.path(), "corrupt1");
    let raw_corrupt = "prepend: [unclosed_yaml\n";
    fs::write(&corrupt_path, raw_corrupt).unwrap();
    assert!(profile::add_quick_rule(
        tmp.path(),
        Some("corrupt1"),
        "DOMAIN",
        "blocked.example",
        "REJECT"
    )
    .is_err());
    assert_eq!(fs::read_to_string(&corrupt_path).unwrap(), raw_corrupt);

    // Verify HTTPS external controller maps to `wss://` and initializes TLS connector cleanly
    let https_url = url::Url::parse("https://controller.example.com:9443").unwrap();
    assert_eq!(
        ipc::build_http_ws_uri(&https_url, "/traffic"),
        "wss://controller.example.com:9443/traffic"
    );
    let http_url = url::Url::parse("http://127.0.0.1:9090").unwrap();
    assert_eq!(
        ipc::build_http_ws_uri(&http_url, "/logs?level=info"),
        "ws://127.0.0.1:9090/logs?level=info"
    );
    let ipv6_url = url::Url::parse("http://[::1]:9090").unwrap();
    assert_eq!(
        ipc::build_http_ws_uri(&ipv6_url, "/traffic"),
        "ws://[::1]:9090/traffic"
    );
    assert_eq!(
        ipc::strip_ipv6_brackets(ipv6_url.host_str().unwrap()),
        "::1"
    );
    let _connector = ipc::shared_ws_tls_connector();

    // Verify attached core live ports override local mihomo.yaml fallback for system proxy
    let local_cfg = ControledMihomoConfig {
        mixed_port: 7890,
        port: 0,
        socks_port: 0,
        ..Default::default()
    };
    assert_eq!(
        crate::controller::ControllerState::resolve_active_sys_proxy_port(
            Some((7897, 7892, 7891)),
            &local_cfg
        ),
        Some(7897)
    );
    assert_eq!(
        crate::controller::ControllerState::resolve_active_sys_proxy_port(
            Some((0, 7892, 7891)),
            &local_cfg
        ),
        Some(7892)
    );
    assert_eq!(
        crate::controller::ControllerState::resolve_active_sys_proxy_port(
            Some((0, 0, 7891)),
            &local_cfg
        ),
        None
    );
}

#[test]
fn malformed_active_profile_and_staged_candidate_validation_do_not_clobber_working_config() {
    let tmp = TempTestDir::new("active_prof_guard");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();

    let app_cfg = AppConfig::default();
    let mihomo_cfg = ControledMihomoConfig::default();
    let ov_cfg = OverrideConfig::default();

    // Missing active profile must return Err instead of silently routing everything DIRECT
    let missing_cfg = ProfileConfig {
        current: Some("missing_sub".to_string()),
        ..Default::default()
    };
    assert!(factory::compile_runtime_config(
        tmp.path(),
        &app_cfg,
        &mihomo_cfg,
        &missing_cfg,
        &ov_cfg
    )
    .is_err());

    // Malformed or non-mapping active profile must also return Err
    let broken_path = dirs::profile_file_path(tmp.path(), "broken_sub");
    fs::write(&broken_path, "proxies: [unclosed\n").unwrap();
    let broken_cfg = ProfileConfig {
        current: Some("broken_sub".to_string()),
        ..Default::default()
    };
    assert!(factory::compile_runtime_config(
        tmp.path(),
        &app_cfg,
        &mihomo_cfg,
        &broken_cfg,
        &ov_cfg
    )
    .is_err());

    fs::write(&broken_path, "- just-a-sequence-item\n").unwrap();
    assert!(factory::compile_runtime_config(
        tmp.path(),
        &app_cfg,
        &mihomo_cfg,
        &broken_cfg,
        &ov_cfg
    )
    .is_err());

    // Staged candidate synthesis must leave existing `profiles/{id}.yaml` completely untouched
    let good_path = dirs::profile_file_path(tmp.path(), "good_sub");
    let original_yaml = "proxies: []\nrules:\n  - DOMAIN,good.example,DIRECT\n  - MATCH,DIRECT\n";
    fs::write(&good_path, original_yaml).unwrap();
    let good_cfg = ProfileConfig {
        current: Some("good_sub".to_string()),
        ..Default::default()
    };
    let staged_out = dirs::work_dir(tmp.path()).join(".staged-good_sub.yaml");
    factory::compile_staged_profile_candidate(
        tmp.path(),
        &app_cfg,
        &mihomo_cfg,
        &good_cfg,
        &ov_cfg,
        (
            "good_sub",
            "proxies: []\nrules:\n  - DOMAIN,candidate.example,DIRECT\n  - MATCH,DIRECT\n",
        ),
        &staged_out,
    )
    .expect("staged synthesis succeeds");
    assert!(staged_out.exists());
    assert_eq!(fs::read_to_string(&good_path).unwrap(), original_yaml);
}

#[cfg(unix)]
#[tokio::test]
async fn timed_out_core_preflight_kills_and_reaps_validator_child() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempTestDir::new("preflight_timeout");
    let work = dirs::work_dir(tmp.path());
    fs::create_dir_all(&work).unwrap();
    let cfg_path = work.join("test.yaml");
    fs::write(&cfg_path, "proxies: []\nrules:\n  - MATCH,DIRECT\n").unwrap();

    let slow_script = tmp.path().join("fake-mihomo");
    fs::write(&slow_script, "#!/bin/sh\nsleep 10\n").unwrap();
    let mut perms = fs::metadata(&slow_script).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&slow_script, perms).unwrap();

    let started = std::time::Instant::now();
    let err = manager::validate_config_with_core_timeout(
        &slow_script,
        &work,
        &cfg_path,
        std::time::Duration::from_millis(120),
    )
    .await
    .expect_err("must time out and terminate hung preflight process");
    assert!(err.to_string().contains("超时"));
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
}

#[tokio::test]
async fn subscription_auth_token_forwarding_and_ancestor_resources_sidecar_discovery() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // 1. Ancestor `resources/sidecar` discovery from nested `rust-gui/target/release`
    let tmp = TempTestDir::new("auth_and_sidecar");
    let repo_root = tmp.path().join("repo");
    let resources_sidecar = repo_root.join("resources").join("sidecar");
    let fake_target_release = repo_root.join("rust-gui").join("target").join("release");
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(&resources_sidecar).unwrap();
    fs::create_dir_all(&fake_target_release).unwrap();
    fs::create_dir_all(&data_dir).unwrap();

    let dirs = manager::collect_sidecar_candidate_dirs(
        Some(&fake_target_release),
        Some(&repo_root),
        &data_dir,
    );
    assert!(
        dirs.contains(&resources_sidecar),
        "must discover <repo_root>/resources/sidecar from rust-gui/target/release: {dirs:?}"
    );

    // macOS `.app` bundle layout (`Clash Party Rust.app/Contents/MacOS` -> `Contents/Resources/{sidecar,files}`)
    let mac_contents = tmp.path().join("Clash Party Rust.app").join("Contents");
    let mac_macos_dir = mac_contents.join("MacOS");
    let mac_res_sidecar = mac_contents.join("Resources").join("sidecar");
    let mac_res_files = mac_contents.join("Resources").join("files");
    fs::create_dir_all(&mac_macos_dir).unwrap();
    fs::create_dir_all(&mac_res_sidecar).unwrap();
    fs::create_dir_all(&mac_res_files).unwrap();
    let mac_sidecar_dirs =
        manager::collect_sidecar_candidate_dirs(Some(&mac_macos_dir), None, &data_dir);
    assert!(mac_sidecar_dirs.contains(&mac_res_sidecar));
    let mac_geo_dirs = dirs::collect_bundled_geo_dirs(Some(&mac_macos_dir), None);
    assert!(mac_geo_dirs.contains(&mac_res_files));

    // 2. Saved `authToken` & custom `userAgent` extraction and HTTP Authorization header forwarding
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut req_buf = vec![0u8; 4096];
            let n = sock.read(&mut req_buf).await.unwrap_or(0);
            let req_text = String::from_utf8_lossy(&req_buf[..n]).to_ascii_lowercase();
            let authorized = req_text.contains("authorization: bearer secret-sub-token-42")
                && req_text.contains("user-agent: customsubagent/1.0");
            let resp = if authorized {
                let body = "proxies: []\nrules:\n  - MATCH,DIRECT\n";
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/yaml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
            } else {
                "HTTP/1.1 401 Unauthorized\r\nContent-Length: 12\r\nConnection: close\r\n\r\nUnauthorized".to_string()
            };
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let profile_yaml = format!(
        r#"
current: sub_auth
items:
  - id: sub_auth
    name: Auth Protected Sub
    type: remote
    url: "http://{addr}/sub.yaml"
    authToken: "Bearer secret-sub-token-42"
    userAgent: "CustomSubAgent/1.0"
    updateTimeout: 15
"#
    );
    let parsed_cfg: ProfileConfig = serde_yaml_ng::from_str(&profile_yaml).unwrap();
    let target =
        profile::resolve_remote_fetch_target(&parsed_cfg, Some("GlobalUA/2.0"), "sub_auth")
            .expect("resolve remote target");
    assert_eq!(
        target.auth_token.as_deref(),
        Some("Bearer secret-sub-token-42")
    );
    assert_eq!(
        target.user_agent_override.as_deref(),
        Some("CustomSubAgent/1.0")
    );
    assert_eq!(target.timeout_override_ms, Some(15_000));

    // Request without authToken must fail with 401
    let unauth_res = profile::fetch_remote_subscription(
        &target.url,
        &profile::SubscriptionFetchParams {
            upstream_version: "2.0.5",
            display_version: "2.0.5.1",
            timeout_ms: 5_000,
            mixed_port: 0,
            auth_token: None,
            user_agent_override: None,
            prefer_proxy: false,
        },
    )
    .await;
    assert!(unauth_res.is_err());

    // Request forwarding saved authToken & userAgent must succeed
    let authed_res = profile::fetch_remote_subscription(
        &target.url,
        &profile::SubscriptionFetchParams {
            upstream_version: "2.0.5",
            display_version: "2.0.5.1",
            timeout_ms: target.timeout_override_ms.unwrap_or(5_000),
            mixed_port: 0,
            auth_token: target.auth_token.as_deref(),
            user_agent_override: target.user_agent_override.as_deref(),
            prefer_proxy: target.prefer_proxy,
        },
    )
    .await
    .expect("authenticated subscription fetch succeeds");
    assert!(authed_res.yaml_content.contains("MATCH,DIRECT"));

    let _ = server.await;
}

#[tokio::test]
async fn save_profile_raw_yaml_preserves_revision_on_rejection_and_advances_on_success() {
    use crate::{controller, CoreInitOptions};
    use cp_types::CoreCommand;

    let tmp = TempTestDir::new("save-yaml-revision-guard");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();

    let mut pcfg = ProfileConfig::default();
    let src_file = tmp.path().join("seed.yaml");
    fs::write(&src_file, "proxies: []\nrules:\n  - MATCH,DIRECT\n").unwrap();
    let item = profile::import_local_profile(tmp.path(), &mut pcfg, "Editor Test", &src_file)
        .expect("seed local profile");

    // Disable external controller probing so runtime stays offline in this isolated data_dir
    let mcfg = ControledMihomoConfig {
        external_controller: Some(String::new()),
        ..Default::default()
    };
    dirs::save_mihomo_config(tmp.path(), &mcfg).unwrap();

    let mut handle = controller::start_core_runtime(
        CoreInitOptions {
            data_dir_override: Some(tmp.path().to_path_buf()),
            force_portable: false,
            startup_instant: std::time::Instant::now(),
            allow_external_attach: false,
            display_version: "2.0.5.1".into(),
            upstream_version: "2.0.5".into(),
        },
        std::sync::Arc::new(|| {}),
    )
    .await
    .expect("start isolated core runtime");

    handle
        .cmd_tx
        .send(CoreCommand::LoadProfileRawYaml {
            id: item.id.clone(),
        })
        .unwrap();

    let mut loaded_rev = 0;
    for _ in 0..40 {
        {
            let snap = handle.snapshot.read();
            if !snap.editing_profile_loading
                && snap.editing_profile_id.as_deref() == Some(item.id.as_str())
            {
                loaded_rev = snap.editing_profile_revision;
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    assert!(loaded_rev > 0, "initial load must bump revision");

    // Rejected YAML (not a mapping) must leave revision unchanged and reset `editing_profile_saving`
    handle
        .cmd_tx
        .send(CoreCommand::SaveProfileRawYaml {
            id: item.id.clone(),
            yaml_content: "- invalid-sequence-root\n".into(),
        })
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    {
        let snap = handle.snapshot.read();
        assert!(!snap.editing_profile_saving);
        assert_eq!(
            snap.editing_profile_revision, loaded_rev,
            "failed save must not advance revision so UI keeps user draft open"
        );
    }

    // Valid YAML must advance revision and reset `editing_profile_saving`
    handle
        .cmd_tx
        .send(CoreCommand::SaveProfileRawYaml {
            id: item.id.clone(),
            yaml_content: "proxies: []\nrules:\n  - DOMAIN,ok.example,DIRECT\n  - MATCH,DIRECT\n"
                .into(),
        })
        .unwrap();

    let mut saved_ok = false;
    for _ in 0..50 {
        {
            let snap = handle.snapshot.read();
            if !snap.editing_profile_saving && snap.editing_profile_revision > loaded_rev {
                assert!(snap.editing_profile_yaml.contains("ok.example"));
                saved_ok = true;
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(saved_ok, "valid save must advance editing_profile_revision");

    let _ = handle.cmd_tx.send(CoreCommand::Shutdown);
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        handle.shutdown_done_rx.wait_for(|&done| done),
    )
    .await;
}

#[tokio::test]
async fn shutdown_preempts_inflight_preflight_and_tracks_exit_cleanup_state() {
    use crate::{controller, CoreInitOptions};
    use cp_types::CoreCommand;

    let tmp = TempTestDir::new("shutdown-preempt-guard");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();

    let mut pcfg = ProfileConfig::default();
    let src_file = tmp.path().join("seed.yaml");
    fs::write(&src_file, "proxies: []\nrules:\n  - MATCH,DIRECT\n").unwrap();
    let item = profile::import_local_profile(tmp.path(), &mut pcfg, "Slow Preflight", &src_file)
        .expect("seed local profile");

    let mcfg = ControledMihomoConfig {
        external_controller: Some(String::new()),
        ..Default::default()
    };
    dirs::save_mihomo_config(tmp.path(), &mcfg).unwrap();

    let mut handle = controller::start_core_runtime(
        CoreInitOptions {
            data_dir_override: Some(tmp.path().to_path_buf()),
            force_portable: false,
            startup_instant: std::time::Instant::now(),
            allow_external_attach: false,
            display_version: "2.0.5.1".into(),
            upstream_version: "2.0.5".into(),
        },
        std::sync::Arc::new(|| {}),
    )
    .await
    .expect("start isolated runtime");

    // Wait for `initial_connect_or_start` to finish before installing the slow mock core binary
    for _ in 0..40 {
        if !handle.snapshot.read().toasts.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    #[cfg(unix)]
    let uses_fake_core = {
        use std::os::unix::fs::PermissionsExt;
        let fake_core = dirs::cores_dir(tmp.path()).join("mihomo");
        fs::write(&fake_core, "#!/bin/sh\nsleep 10\n").unwrap();
        fs::set_permissions(&fake_core, fs::Permissions::from_mode(0o755)).unwrap();
        crate::manager::locate_core_binary(tmp.path(), CoreVariant::Mihomo).as_deref()
            == Some(fake_core.as_path())
    };

    // Dispatch a SaveProfileRawYaml (which blocks for 10s in preflight on Unix) followed by Shutdown
    handle
        .cmd_tx
        .send(CoreCommand::SaveProfileRawYaml {
            id: item.id.clone(),
            yaml_content: "proxies: []\nrules:\n  - DOMAIN,slow.test,DIRECT\n  - MATCH,DIRECT\n"
                .into(),
        })
        .unwrap();

    #[cfg(unix)]
    if uses_fake_core {
        for _ in 0..30 {
            if handle.snapshot.read().editing_profile_saving {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        assert!(
            handle.snapshot.read().editing_profile_saving,
            "SaveProfileRawYaml should be mid-flight inside slow preflight"
        );
    }

    let shutdown_started = std::time::Instant::now();
    handle.cmd_tx.send(CoreCommand::Shutdown).unwrap();

    let wait_res = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        handle.shutdown_done_rx.wait_for(|&done| done),
    )
    .await;
    assert!(
        wait_res.is_ok(),
        "Shutdown must preempt slow in-flight work instead of waiting for 10-12s preflight timeout"
    );
    assert!(
        shutdown_started.elapsed() < std::time::Duration::from_secs(2),
        "Shutdown took too long: {:?}",
        shutdown_started.elapsed()
    );
    assert!(handle.snapshot.read().quit_requested);
    assert!(!handle.snapshot.read().editing_profile_saving);

    // Emergency cleanup must be a safe no-op after clean shutdown completed
    handle.emergency_cleanup.run_if_needed();
}

#[test]
fn sys_proxy_host_resolution_and_lossless_roundtrip_match_upstream() {
    let default_cfg = cp_types::SysProxyConfig::default();
    assert_eq!(default_cfg.resolved_host(), "127.0.0.1");

    let blank_yaml = "sysProxy:\n  enable: true\n  host: \"   \"\n";
    let blank_app: AppConfig = serde_yaml_ng::from_str(blank_yaml).unwrap();
    assert_eq!(blank_app.sys_proxy.resolved_host(), "127.0.0.1");

    let custom_yaml = "sysProxy:\n  enable: true\n  host: 192.168.50.10\n  mode: manual\n";
    let custom_app: AppConfig = serde_yaml_ng::from_str(custom_yaml).unwrap();
    assert_eq!(custom_app.sys_proxy.resolved_host(), "192.168.50.10");

    let reserialized = serde_yaml_ng::to_string(&custom_app).unwrap();
    let reparsed: AppConfig = serde_yaml_ng::from_str(&reserialized).unwrap();
    assert_eq!(reparsed.sys_proxy.host.as_deref(), Some("192.168.50.10"));
    assert_eq!(reparsed.sys_proxy.resolved_host(), "192.168.50.10");
}

#[test]
fn compile_runtime_config_loads_existing_default_profile_when_current_is_unset() {
    let tmp = TempTestDir::new("default-profile-fallback");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();

    let default_profile_path = dirs::profile_file_path(tmp.path(), "default");
    fs::write(
        &default_profile_path,
        "proxies: []\nrules:\n  - DOMAIN-SUFFIX,custom-default.internal,DIRECT\n  - MATCH,REJECT\n",
    )
    .unwrap();

    let app_cfg = AppConfig::default();
    let mihomo_cfg = ControledMihomoConfig::default();
    let profile_cfg = ProfileConfig {
        current: None,
        items: Vec::new(),
        extra: Default::default(),
    };
    let override_cfg = OverrideConfig::default();

    let compiled_path = factory::compile_runtime_config(
        tmp.path(),
        &app_cfg,
        &mihomo_cfg,
        &profile_cfg,
        &override_cfg,
    )
    .expect("compile runtime config from profiles/default.yaml");
    let compiled_yaml = fs::read_to_string(compiled_path).unwrap();
    assert!(
        compiled_yaml.contains("custom-default.internal"),
        "expected profiles/default.yaml rules to be honored when current is unset, got:\n{compiled_yaml}"
    );
}

#[tokio::test]
async fn five_field_cron_and_startup_auto_update_scheduler_refresh_saved_subscriptions() {
    use crate::{controller, CoreInitOptions};
    use chrono::{Local, TimeZone};
    use cp_types::CoreCommand;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // 1. Validate 5-field Cron parser & next-tick calculation (and rejection of 6-field second cron)
    assert!(profile::FiveFieldCron::parse("*/15 * * * * *").is_none());
    assert!(profile::FiveFieldCron::parse("0 0 31 2 *").is_none());

    let cron = profile::FiveFieldCron::parse("15,45 */6 * * MON-FRI").expect("valid 5-field cron");
    let base = Local
        .with_ymd_and_hms(2026, 5, 4, 5, 50, 0)
        .single()
        .unwrap(); // Monday 05:50
    let next = cron.next_fire_after(base).expect("next cron tick");
    assert_eq!(
        next,
        Local
            .with_ymd_and_hms(2026, 5, 4, 6, 15, 0)
            .single()
            .unwrap()
    );

    // 2. End-to-end runtime test: saved remote profile with `autoUpdate: true` + `interval: 30`
    //    automatically refreshes during runtime initialization (`autoUpdateProfileOnStart` default true)
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = vec![0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let body =
                "proxies: []\nrules:\n  - DOMAIN,auto-updated.example,DIRECT\n  - MATCH,DIRECT\n";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/yaml\r\nSubscription-Userinfo: upload=10; download=20; total=1000; expire=1999999999\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let tmp = TempTestDir::new("auto-update-scheduler");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();
    fs::write(
        dirs::profile_file_path(tmp.path(), "sub_sched"),
        "proxies: []\nrules:\n  - DOMAIN,stale.example,DIRECT\n  - MATCH,DIRECT\n",
    )
    .unwrap();
    fs::write(
        dirs::profile_config_path(tmp.path()),
        format!(
            "current: sub_sched\nitems:\n  - id: sub_sched\n    name: Scheduled Sub\n    type: remote\n    url: \"http://{addr}/sub.yaml\"\n    autoUpdate: true\n    interval: 30\n"
        ),
    )
    .unwrap();
    let mcfg = ControledMihomoConfig {
        external_controller: Some(String::new()),
        ..Default::default()
    };
    dirs::save_mihomo_config(tmp.path(), &mcfg).unwrap();

    let mut handle = controller::start_core_runtime(
        CoreInitOptions {
            data_dir_override: Some(tmp.path().to_path_buf()),
            force_portable: false,
            startup_instant: std::time::Instant::now(),
            allow_external_attach: false,
            display_version: "2.0.5.1".into(),
            upstream_version: "2.0.5".into(),
        },
        std::sync::Arc::new(|| {}),
    )
    .await
    .expect("start isolated runtime with scheduled subscription");

    let mut refreshed = false;
    for _ in 0..80 {
        if let Ok(disk_yaml) = fs::read_to_string(dirs::profile_file_path(tmp.path(), "sub_sched"))
        {
            if disk_yaml.contains("auto-updated.example") {
                refreshed = true;
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(
        refreshed,
        "saved remote subscription with autoUpdate: true must refresh automatically on runtime init"
    );

    let _ = handle.cmd_tx.send(CoreCommand::Shutdown);
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        handle.shutdown_done_rx.wait_for(|&done| done),
    )
    .await;
    let _ = server.await;
}

#[test]
fn parse_live_outbound_mode_resolves_remote_configs_case_insensitively() {
    assert_eq!(
        crate::controller::parse_live_outbound_mode(&serde_json::json!({ "mode": "Rule" })),
        Some(OutboundMode::Rule)
    );
    assert_eq!(
        crate::controller::parse_live_outbound_mode(&serde_json::json!({ "mode": "GLOBAL" })),
        Some(OutboundMode::Global)
    );
    assert_eq!(
        crate::controller::parse_live_outbound_mode(&serde_json::json!({ "mode": "direct" })),
        Some(OutboundMode::Direct)
    );
    assert_eq!(
        crate::controller::parse_live_outbound_mode(&serde_json::json!({})),
        None
    );
}

#[test]
fn pac_auto_proxy_server_and_elevated_data_dir_relaunch_args_match_upstream() {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    // 1. PAC template substitution & embedded HTTP server response
    let pac_yaml = "sysProxy:\n  enable: true\n  mode: auto\n  pacScript: |\n    function FindProxyForURL(url, host) {\n      if (shExpMatch(host, \"*.direct.local\")) return \"DIRECT\";\n      return \"PROXY 127.0.0.1:%mixed-port%\";\n    }\n";
    let app_cfg: AppConfig = serde_yaml_ng::from_str(pac_yaml).unwrap();
    assert!(app_cfg.sys_proxy.is_auto_mode());
    let rendered = app_cfg.sys_proxy.render_pac_script(7899);
    assert!(rendered.contains("127.0.0.1:7899"));
    assert!(rendered.contains("*.direct.local"));

    let pac_srv =
        platform::start_pac_http_server("127.0.0.1", rendered.clone()).expect("bind PAC server");
    let mut client =
        TcpStream::connect(("127.0.0.1", pac_srv.port())).expect("connect to PAC server");
    client
        .write_all(b"GET /pac HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
        .unwrap();
    let mut raw_resp = String::new();
    client.read_to_string(&mut raw_resp).unwrap();
    assert!(raw_resp.contains("Content-Type: application/x-ns-proxy-autoconfig"));
    assert!(raw_resp.contains("127.0.0.1:7899"));
    drop(pac_srv);

    // Unspecified `0.0.0.0` PAC listener must also stop promptly without hanging `join()`
    let wildcard_pac =
        platform::start_pac_http_server("0.0.0.0", rendered).expect("bind wildcard PAC server");
    let stop_started = std::time::Instant::now();
    drop(wildcard_pac);
    assert!(
        stop_started.elapsed() < std::time::Duration::from_secs(1),
        "stopping 0.0.0.0 PAC server hung for {:?}",
        stop_started.elapsed()
    );

    // 2. Elevated relaunch preserves user's resolved `--data-dir` without duplicating old flags
    let user_dir = Path::new("/Users/alice/Library/Application Support/mihomo-party");
    let args = platform::build_elevated_relaunch_args(
        vec![
            "--minimized".to_string(),
            "--data-dir".to_string(),
            "/stale/dir".to_string(),
            "--replace-running".to_string(),
            "clash://install-config?url=https%3A%2F%2Fexample.com".to_string(),
        ],
        user_dir,
        false,
    );
    assert_eq!(
        args,
        vec![
            "--minimized".to_string(),
            "--replace-running".to_string(),
            "--data-dir".to_string(),
            "/Users/alice/Library/Application Support/mihomo-party".to_string(),
        ]
    );

    let osascript = platform::build_macos_admin_osascript(
        Path::new("/Applications/Clash Party Rust.app/Contents/MacOS/clash-party"),
        &args,
    );
    assert!(osascript.contains("with administrator privileges"));
    assert!(osascript.contains("--data-dir"));
    assert!(osascript.contains("/Users/alice/Library/Application Support/mihomo-party"));

    // 3. When GUI does not own an active PAC server, attached-session PAC exit cleanup is a strict no-op
    assert!(!platform::has_owned_pac_server());
    assert!(!platform::cleanup_owned_pac_on_attached_exit(Some(7897), &app_cfg.sys_proxy).unwrap());
}
