use crate::{
    check_and_compile_runtime_config, controller, dirs, factory, ipc, load_window_state, manager,
    platform, profile, save_window_state,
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
                override_type: "local".to_string(),
                url: None,
                ext: "yaml".to_string(),
                global: true,
                updated: None,
                extra: BTreeMap::new(),
            },
            OverrideItem {
                id: "ov_sub".to_string(),
                name: "Sub Ov".to_string(),
                override_type: "local".to_string(),
                url: None,
                ext: "yaml".to_string(),
                global: false,
                updated: None,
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
    // `Mihomo` never silently falls back to `clash-rs` (which needs explicit Clash RS config adaptations
    // and UI gating); explicit `ClashRs` also returns `None` when `clash-rs` itself is absent.
    assert_eq!(
        manager::locate_core_binary_in_dirs(CoreVariant::ClashRs, &search),
        None
    );
    assert_eq!(
        manager::locate_core_binary_in_dirs(CoreVariant::Mihomo, &search),
        Some(specific_bin.clone())
    );
    let clash_rs_bin = cores.join(format!("clash-rs{ext}"));
    fs::write(&clash_rs_bin, b"dummy").unwrap();
    assert_eq!(
        manager::locate_core_binary_in_dirs(CoreVariant::Mihomo, &search),
        Some(specific_bin)
    );
    assert_eq!(
        manager::locate_core_binary_in_dirs(CoreVariant::ClashRs, &search),
        Some(clash_rs_bin)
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
        ..CoreInitOptions::default()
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
            silent_start: false,
            use_window_frame: false,
            show_floating_window: false,
            spin_floating_icon: true,
            show_desktop_widget: false,
            desktop_widget_size: cp_types::DesktopWidgetSize::Medium,
            desktop_widget_pin_desktop: true,
            desktop_widget_locked: false,
            release_window_on_close: true,
            hide_unavailable_proxies: true,
            disable_animations: false,
            auto_check_update: true,
            github_proxy: String::new(),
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
            override_type: "local".to_string(),
            url: None,
            ext: "yaml".to_string(),
            global: true,
            updated: None,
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
    let mut app_ctrl = AppConfig {
        core: CoreVariant::Mihomo,
        ..AppConfig::default()
    };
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
            ..CoreInitOptions::default()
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
            widget_action: None,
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
                widget_action: None,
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
                widget_action: None,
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

    // macOS `.app` bundle layout (`Clash Macaron.app/Contents/MacOS` -> `Contents/Resources/{sidecar,files}`)
    let mac_contents = tmp.path().join("Clash Macaron.app").join("Contents");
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
            request_headers: &[],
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
            request_headers: &target.request_headers,
        },
    )
    .await
    .expect("authenticated subscription fetch succeeds");
    assert!(authed_res.yaml_content.contains("MATCH,DIRECT"));

    let _ = server.await;
}

#[tokio::test]
async fn remote_subscription_fetch_honors_custom_provider_headers_from_linked_local_profile() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut raw = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let n = sock.read(&mut chunk).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..n]);
            if raw.windows(4).any(|w| w == b"\r\n\r\n") || raw.len() >= 16_384 {
                break;
            }
        }
        let req_text = String::from_utf8_lossy(&raw).to_ascii_lowercase();
        let ok_accept = req_text.contains("accept: application/vnd.github.raw+json");
        let ok_auth = req_text.contains("authorization: bearer test-header-token");
        let ok_multi_1 = req_text.contains("x-profile-tier: pro");
        let ok_multi_2 = req_text.contains("x-profile-tier: beta");
        let no_bad_encoding = !req_text.contains("accept-encoding: br");
        let resp = if ok_accept && ok_auth && ok_multi_1 && ok_multi_2 && no_bad_encoding {
            let body = "proxies: []\nrules:\n  - MATCH,DIRECT\n";
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
        } else {
            "HTTP/1.1 403 Forbidden\r\nContent-Length: 9\r\nConnection: close\r\n\r\nforbidden"
                .to_string()
        };
        let _ = sock.write_all(resp.as_bytes()).await;
    });

    let tmp = TempTestDir::new("custom-provider-headers");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();
    let local_yaml = r#"
proxy-providers:
  Private:
    type: http
    url: "https://example.test/private"
    header:
      Accept:
        - "application/vnd.github.raw+json"
      X-Profile-Tier:
        - "pro"
        - "beta"
      Accept-Encoding:
        - "br"
      Authorization:
        - "should-be-ignored"
      User-Agent:
        - "should-be-ignored"
      X-Injected:
        - "ok\r\nEvil: 1"
"#;
    std::fs::write(
        dirs::profile_file_path(tmp.path(), "local_base"),
        local_yaml,
    )
    .unwrap();

    let profile_yaml = format!(
        r#"
current: remote_linked
items:
  - id: remote_linked
    name: Linked Private Sub
    type: remote
    url: "http://{addr}/private.yaml"
    authToken: "Bearer test-header-token"
    nodeSource:
      localProfileId: local_base
      name: Private
      prefix: ""
      mode: http
  - id: substore_linked
    name: SubStore Sub
    type: remote
    substore: true
    url: "http://{addr}/substore.yaml"
    headers:
      X-Direct: "should-be-skipped-for-substore"
    nodeSource:
      localProfileId: local_base
      name: Private
      prefix: ""
      mode: http
  - id: direct_scalar
    name: Direct Header Sub
    type: remote
    url: "http://{addr}/direct.yaml"
    headers:
      X-Custom: "scalar-val"
"#
    );
    let parsed_cfg: ProfileConfig = serde_yaml_ng::from_str(&profile_yaml).unwrap();
    let target = profile::resolve_remote_fetch_target_with_data_dir(
        &parsed_cfg,
        None,
        Some(tmp.path()),
        "remote_linked",
    )
    .expect("resolve linked remote target");
    assert_eq!(target.request_headers.len(), 3);
    assert!(target
        .request_headers
        .iter()
        .any(|(k, v)| k == "Accept" && v == "application/vnd.github.raw+json"));
    assert!(target
        .request_headers
        .iter()
        .any(|(k, v)| k == "X-Profile-Tier" && v == "pro"));
    assert!(target
        .request_headers
        .iter()
        .any(|(k, v)| k == "X-Profile-Tier" && v == "beta"));

    // substore: true skips BOTH direct headers AND linked nodeSource provider headers
    let substore_target = profile::resolve_remote_fetch_target_with_data_dir(
        &parsed_cfg,
        None,
        Some(tmp.path()),
        "substore_linked",
    )
    .expect("resolve substore target");
    assert!(substore_target.request_headers.is_empty());

    // Direct scalar header value on ProfileItem is parsed cleanly
    let direct_target = profile::resolve_remote_fetch_target_with_data_dir(
        &parsed_cfg,
        None,
        Some(tmp.path()),
        "direct_scalar",
    )
    .expect("resolve direct header target");
    assert_eq!(
        direct_target.request_headers,
        vec![("X-Custom".to_string(), "scalar-val".to_string())]
    );

    let fetched = profile::fetch_remote_subscription(
        &target.url,
        &profile::SubscriptionFetchParams {
            upstream_version: "2.0.5",
            display_version: "2.0.5.12",
            timeout_ms: 5_000,
            mixed_port: 0,
            auth_token: target.auth_token.as_deref(),
            user_agent_override: target.user_agent_override.as_deref(),
            prefer_proxy: false,
            request_headers: &target.request_headers,
        },
    )
    .await
    .expect("fetch with linked provider custom headers succeeds");
    assert!(fetched.yaml_content.contains("MATCH,DIRECT"));
    let _ = server.await;
}

#[test]
fn traffic_stream_stays_active_during_hibernation_when_desktop_widget_or_floating_pill_is_open() {
    assert!(!ipc::should_pause_traffic_stream(false, false, false));
    assert!(!ipc::should_pause_traffic_stream(false, true, false));
    assert!(!ipc::should_pause_traffic_stream(false, false, true));
    assert!(!ipc::should_pause_traffic_stream(false, true, true));
    assert!(ipc::should_pause_traffic_stream(true, false, false));
    assert!(!ipc::should_pause_traffic_stream(true, true, false));
    assert!(!ipc::should_pause_traffic_stream(true, false, true));
    assert!(!ipc::should_pause_traffic_stream(true, true, true));
}

#[test]
fn connections_stream_stays_active_during_hibernation_when_desktop_widget_is_open() {
    assert!(!ipc::should_pause_connections_stream(false, false));
    assert!(!ipc::should_pause_connections_stream(false, true));
    assert!(ipc::should_pause_connections_stream(true, false));
    assert!(!ipc::should_pause_connections_stream(true, true));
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
            ..CoreInitOptions::default()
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
            ..CoreInitOptions::default()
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
        let default_core = CoreVariant::default();
        let fake_core = dirs::cores_dir(tmp.path()).join(default_core.executable_stem());
        fs::write(&fake_core, "#!/bin/sh\nsleep 10\n").unwrap();
        fs::set_permissions(&fake_core, fs::Permissions::from_mode(0o755)).unwrap();
        crate::manager::locate_core_binary(tmp.path(), default_core).as_deref()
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
            ..CoreInitOptions::default()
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
        Path::new("/Applications/Clash Macaron.app/Contents/MacOS/clash-macaron"),
        &args,
    );
    assert!(osascript.contains("with administrator privileges"));
    assert!(osascript.contains("--data-dir"));
    assert!(osascript.contains("/Users/alice/Library/Application Support/mihomo-party"));

    // 3. When GUI does not own an active PAC server, attached-session PAC exit cleanup is a strict no-op
    assert!(!platform::has_owned_pac_server());
    assert!(!platform::cleanup_owned_pac_on_attached_exit(Some(7897), &app_cfg.sys_proxy).unwrap());
}

#[test]
fn route_preview_engine_matches_cidr_domain_suffix_ports_and_outbound_chains() {
    use crate::controller::{
        domain_suffix_matches, evaluate_route_preview, ip_cidr_contains,
        normalize_route_preview_target, resolve_outbound_chain,
    };
    use cp_types::{
        MihomoDnsAnswer, OutboundMode, ProxyGroupView, RoutePreviewQuery, RuleExtraInfo, RuleItem,
    };
    use std::net::IpAddr;

    // 1. Pure Rust IPv4 & IPv6 CIDR matching (including `,no-resolve` suffix & /0, /32, /128 edges)
    assert!(ip_cidr_contains(
        "192.168.0.0/16,no-resolve",
        "192.168.42.99".parse::<IpAddr>().unwrap()
    ));
    assert!(!ip_cidr_contains(
        "192.168.0.0/16",
        "192.169.0.1".parse::<IpAddr>().unwrap()
    ));
    assert!(ip_cidr_contains(
        "10.0.0.1/32",
        "10.0.0.1".parse::<IpAddr>().unwrap()
    ));
    assert!(!ip_cidr_contains(
        "10.0.0.1/32",
        "10.0.0.2".parse::<IpAddr>().unwrap()
    ));
    assert!(ip_cidr_contains(
        "0.0.0.0/0",
        "8.8.8.8".parse::<IpAddr>().unwrap()
    ));
    assert!(ip_cidr_contains(
        "2001:4860::/32,no-resolve",
        "2001:4860:4860::8888".parse::<IpAddr>().unwrap()
    ));
    assert!(!ip_cidr_contains(
        "2001:4860::/32",
        "2001:4861::1".parse::<IpAddr>().unwrap()
    ));
    assert!(!ip_cidr_contains(
        "10.0.0.0/33",
        "10.0.0.1".parse::<IpAddr>().unwrap()
    ));

    // 2. DOMAIN-SUFFIX strict dot-boundary matching
    assert!(domain_suffix_matches("google.com", "google.com"));
    assert!(domain_suffix_matches("Mail.Google.COM.", "+.google.com"));
    assert!(domain_suffix_matches("a.b.google.com", ".google.com"));
    assert!(!domain_suffix_matches("notgoogle.com", "google.com"));

    // 3. Target normalization
    assert_eq!(
        normalize_route_preview_target("https://www.google.com:8443/generate_204", 443),
        Some(("www.google.com".to_string(), 8443))
    );
    assert_eq!(
        normalize_route_preview_target("[2001:4860:4860::8888]:853", 443),
        Some(("2001:4860:4860::8888".to_string(), 853))
    );

    // 4. Multi-hop outbound chain expansion & cycle protection
    let groups = vec![
        ProxyGroupView {
            name: "GLOBAL".to_string(),
            group_type: "Selector".to_string(),
            now: "🔍 Google".to_string(),
            all: Vec::new(),
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        },
        ProxyGroupView {
            name: "🔍 Google".to_string(),
            group_type: "Selector".to_string(),
            now: "MESL".to_string(),
            all: Vec::new(),
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        },
        ProxyGroupView {
            name: "MESL".to_string(),
            group_type: "Smart".to_string(),
            now: "🇶🇦 卡塔尔".to_string(),
            all: Vec::new(),
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        },
        ProxyGroupView {
            name: "LoopA".to_string(),
            group_type: "Selector".to_string(),
            now: "LoopB".to_string(),
            all: Vec::new(),
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        },
        ProxyGroupView {
            name: "LoopB".to_string(),
            group_type: "Selector".to_string(),
            now: "LoopA".to_string(),
            all: Vec::new(),
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        },
    ];

    let (loop_chain, _) = resolve_outbound_chain("LoopA", &groups);
    assert_eq!(loop_chain, vec!["LoopA", "LoopB", "LoopA"]);

    let rules = vec![
        // Disabled rule must be skipped
        RuleItem {
            index: 0,
            rule_type: "DOMAIN-SUFFIX".to_string(),
            payload: "google.com".to_string(),
            proxy: "REJECT".to_string(),
            size: None,
            extra: Some(RuleExtraInfo {
                disabled: true,
                ..Default::default()
            }),
        },
        RuleItem {
            index: 1,
            rule_type: "DOMAIN-SUFFIX".to_string(),
            payload: "google.com".to_string(),
            proxy: "🔍 Google".to_string(),
            size: None,
            extra: Some(RuleExtraInfo {
                disabled: false,
                hit_count: 18,
                ..Default::default()
            }),
        },
        RuleItem {
            index: 2,
            rule_type: "IP-CIDR".to_string(),
            payload: "142.250.0.0/15".to_string(),
            proxy: "MESL".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 3,
            rule_type: "DST-PORT".to_string(),
            payload: "8000-8090".to_string(),
            proxy: "DIRECT".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 4,
            rule_type: "PROCESS-NAME".to_string(),
            payload: "curl.exe".to_string(),
            proxy: "DIRECT".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 5,
            rule_type: "MATCH".to_string(),
            payload: String::new(),
            proxy: "GLOBAL".to_string(),
            size: None,
            extra: None,
        },
    ];

    // Rule mode: skips disabled index 0, matches DOMAIN-SUFFIX at index 1 -> expands chain
    let q_dom = RoutePreviewQuery {
        host_or_ip: "docs.google.com".to_string(),
        dst_port: 443,
        network: "tcp".to_string(),
        process_name: String::new(),
    };
    let out_dom = evaluate_route_preview(
        &q_dom,
        "docs.google.com",
        443,
        OutboundMode::Rule,
        &rules,
        &groups,
        vec![MihomoDnsAnswer {
            name: "docs.google.com.".to_string(),
            record_type: 1,
            ttl: 300,
            data: "142.250.188.14".to_string(),
        }],
        vec!["142.250.188.14".to_string()],
        None,
    );
    assert_eq!(out_dom.matched_rule_index, Some(1));
    assert_eq!(out_dom.matched_rule_type, "DOMAIN-SUFFIX");
    assert_eq!(
        out_dom.outbound_chain,
        vec!["🔍 Google", "MESL", "🇶🇦 卡塔尔"]
    );
    assert_eq!(out_dom.final_exit_node, "🇶🇦 卡塔尔");

    // Rule mode: pure IP skips DOMAIN-SUFFIX and hits IP-CIDR at index 2
    let q_ip = RoutePreviewQuery {
        host_or_ip: "142.251.32.46".to_string(),
        dst_port: 443,
        network: "tcp".to_string(),
        process_name: String::new(),
    };
    let out_ip = evaluate_route_preview(
        &q_ip,
        "142.251.32.46",
        443,
        OutboundMode::Rule,
        &rules,
        &groups,
        Vec::new(),
        vec!["142.251.32.46".to_string()],
        None,
    );
    assert_eq!(out_ip.matched_rule_index, Some(2));
    assert_eq!(out_ip.matched_rule_type, "IP-CIDR");
    assert_eq!(out_ip.outbound_chain, vec!["MESL", "🇶🇦 卡塔尔"]);

    // Direct & Global mode overrides
    let out_direct = evaluate_route_preview(
        &q_dom,
        "docs.google.com",
        443,
        OutboundMode::Direct,
        &rules,
        &groups,
        Vec::new(),
        Vec::new(),
        None,
    );
    assert_eq!(out_direct.outbound_chain, vec!["DIRECT"]);
    assert_eq!(out_direct.final_exit_node, "DIRECT");

    let out_global = evaluate_route_preview(
        &q_dom,
        "docs.google.com",
        443,
        OutboundMode::Global,
        &rules,
        &groups,
        Vec::new(),
        Vec::new(),
        None,
    );
    assert_eq!(
        out_global.outbound_chain,
        vec!["GLOBAL", "🔍 Google", "MESL", "🇶🇦 卡塔尔"]
    );
    assert_eq!(out_global.final_exit_node, "🇶🇦 卡塔尔");
}

#[test]
fn private_memory_working_set_and_floating_window_state_roundtrip() {
    use crate::{
        cores_dir, current_process_private_bytes, current_process_rss_bytes,
        custom_rules_file_path, load_floating_window_state, logs_dir, override_file_path,
        save_floating_window_state, trim_current_process_working_set, work_dir,
    };
    use cp_types::FloatingWindowSavedState;

    // 1. Windows PSAPI_WORKING_SET_INFORMATION `!Shared` (`Flags & 0x100 == 0`) counter
    // 5 total pages: 3 private (0x004, 0x021, 0x000) and 2 shared DLL pages (0x104, 0x164)
    let fake_ws: Vec<usize> = vec![5, 0x004, 0x104, 0x021, 0x164, 0x000];
    assert_eq!(
        platform::count_windows_private_working_set_bytes(&fake_ws, 4096),
        Some(3 * 4096)
    );
    // Insufficient buffer (`NumberOfEntries > slice.len() - 1`) returns None for retry
    assert_eq!(
        platform::count_windows_private_working_set_bytes(&[10, 0x004, 0x004], 4096),
        None
    );

    // 2. Linux `/proc/self/status` `RssAnon:` with fallback to `VmRSS:`
    let status_with_anon =
        "Name:\tclash-macaron\nVmRSS:\t   28400 kB\nRssAnon:\t    9200 kB\nRssFile:\t   19200 kB\n";
    assert_eq!(
        platform::parse_linux_status_private_bytes(status_with_anon),
        Some(9200 * 1024)
    );
    let status_legacy = "Name:\tclash-macaron\nVmRSS:\t   16000 kB\n";
    assert_eq!(
        platform::parse_linux_status_private_bytes(status_legacy),
        Some(16000 * 1024)
    );

    // 3. Live OS sampling & working-set trim smoke test
    let rss_before_trim = current_process_rss_bytes();
    trim_current_process_working_set();
    let rss_after_trim = current_process_rss_bytes();
    let priv_bytes = current_process_private_bytes();
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    {
        assert!(
            priv_bytes > 128 * 1024,
            "current_process_private_bytes must be positive (>128 KB), got {priv_bytes}"
        );
        assert!(
            rss_before_trim > 128 * 1024,
            "pre-trim RSS must exceed 128 KB, got {rss_before_trim}"
        );
        assert!(
            rss_after_trim > 0,
            "post-trim RSS must remain non-zero, got {rss_after_trim}"
        );
    }

    // 4. Floating window saved state & newly exported `dirs` helpers
    let tmp = TempTestDir::new("floating_state");
    let def_pill = load_floating_window_state(tmp.path());
    assert_eq!(def_pill.width, 148);
    assert_eq!(def_pill.height, 44);

    let mut saved_pill = FloatingWindowSavedState {
        width: 40,
        height: 12,
        x: Some(1520),
        y: Some(860),
        extra: BTreeMap::new(),
    };
    saved_pill
        .extra
        .insert("locked".to_string(), Value::Bool(true));
    save_floating_window_state(tmp.path(), &saved_pill).unwrap();

    let reloaded_pill = load_floating_window_state(tmp.path());
    assert_eq!(reloaded_pill.width, 80, "must clamp tiny width to >= 80");
    assert_eq!(reloaded_pill.height, 28, "must clamp tiny height to >= 28");
    assert_eq!(reloaded_pill.x, Some(1520));
    assert_eq!(reloaded_pill.y, Some(860));
    assert_eq!(reloaded_pill.extra.get("locked"), Some(&Value::Bool(true)));

    assert_eq!(logs_dir(tmp.path()), tmp.path().join("logs"));
    assert_eq!(work_dir(tmp.path()), tmp.path().join("work"));
    assert_eq!(cores_dir(tmp.path()), tmp.path().join("cores"));
    assert_eq!(
        override_file_path(tmp.path(), "ov1", "yaml"),
        tmp.path().join("override").join("ov1.yaml")
    );
    assert_eq!(
        custom_rules_file_path(tmp.path(), "sub_abc"),
        tmp.path().join("rules").join("sub_abc.yaml")
    );
    assert_eq!(
        custom_rules_file_path(tmp.path(), "  "),
        tmp.path().join("rules").join("default.yaml")
    );
}

#[test]
fn five_exit_ip_providers_json_parsing_unifies_all_schemas() {
    use crate::controller::parse_exit_ip_geo_json;
    use cp_types::IpProviderKind;

    // 1. IP.SB (`api.ip.sb/geoip`)
    let ipsb_json = r#"{
        "organization": "Cloudflare, Inc.",
        "longitude": -122.3933,
        "city": "San Francisco",
        "timezone": "America/Los_Angeles",
        "isp": "Cloudflare, Inc.",
        "region": "California",
        "asn": 13335,
        "asn_organization": "Cloudflare, Inc.",
        "country": "United States",
        "ip": "104.16.132.229",
        "latitude": 37.7697,
        "country_code": "US"
    }"#;
    let info1 = parse_exit_ip_geo_json(IpProviderKind::IpSb, ipsb_json).unwrap();
    assert_eq!(info1.ip, "104.16.132.229");
    assert_eq!(info1.country.as_deref(), Some("United States"));
    assert_eq!(info1.country_code.as_deref(), Some("US"));
    assert_eq!(info1.region.as_deref(), Some("California"));
    assert_eq!(info1.city.as_deref(), Some("San Francisco"));
    assert_eq!(info1.timezone.as_deref(), Some("America/Los_Angeles"));
    assert_eq!(info1.asn, Some(13335));
    assert_eq!(info1.org.as_deref(), Some("Cloudflare, Inc."));

    // 2. ipwho.is (`ipwho.is/`) with nested `connection`, `timezone { id }`, `security`
    let ipwhois_json = r#"{
        "ip": "8.8.4.4",
        "success": true,
        "country": "United States",
        "country_code": "US",
        "region": "California",
        "city": "Mountain View",
        "latitude": 37.386,
        "longitude": -122.0838,
        "connection": {
            "asn": 15169,
            "org": "Google LLC",
            "isp": "Google Fiber"
        },
        "timezone": {
            "id": "America/Los_Angeles",
            "utc": "-07:00"
        },
        "security": {
            "proxy": false,
            "vpn": true
        }
    }"#;
    let info2 = parse_exit_ip_geo_json(IpProviderKind::IpWhoIs, ipwhois_json).unwrap();
    assert_eq!(info2.ip, "8.8.4.4");
    assert_eq!(info2.asn, Some(15169));
    assert_eq!(info2.org.as_deref(), Some("Google LLC"));
    assert_eq!(info2.isp.as_deref(), Some("Google Fiber"));
    assert_eq!(info2.timezone.as_deref(), Some("America/Los_Angeles"));
    assert_eq!(info2.is_proxy, Some(false));
    assert_eq!(info2.is_vpn, Some(true));

    // Verify `ipwho.is` failure detection
    assert!(parse_exit_ip_geo_json(
        IpProviderKind::IpWhoIs,
        r#"{"ip":"invalid","success":false,"message":"Invalid IP address"}"#
    )
    .is_err());

    // 3. ipapi.is (`api.ipapi.is/`) with nested `location`, `asn`, `company`
    let ipapi_json = r#"{
        "ip": "1.1.1.1",
        "is_proxy": false,
        "is_vpn": false,
        "company": { "name": "Cloudflare Net" },
        "asn": { "asn": 13335, "org": "APNIC Research" },
        "location": {
            "country": "Australia",
            "country_code": "AU",
            "state": "New South Wales",
            "city": "Sydney",
            "latitude": -33.8688,
            "longitude": 151.2093,
            "timezone": "Australia/Sydney"
        }
    }"#;
    let info3 = parse_exit_ip_geo_json(IpProviderKind::IpApiIs, ipapi_json).unwrap();
    assert_eq!(info3.ip, "1.1.1.1");
    assert_eq!(info3.country.as_deref(), Some("Australia"));
    assert_eq!(info3.country_code.as_deref(), Some("AU"));
    assert_eq!(info3.region.as_deref(), Some("New South Wales"));
    assert_eq!(info3.city.as_deref(), Some("Sydney"));
    assert_eq!(info3.timezone.as_deref(), Some("Australia/Sydney"));
    assert_eq!(info3.asn, Some(13335));
    assert_eq!(info3.org.as_deref(), Some("APNIC Research"));
    assert_eq!(info3.isp.as_deref(), Some("Cloudflare Net"));
    assert_eq!(info3.is_proxy, Some(false));
    assert_eq!(info3.is_vpn, Some(false));

    // 4. InternetData (`api.internetdata.io/myip`) with `query`, `countryCode`, `"AS24940 Hetzner"`
    let idata_json = r#"{
        "query": "95.216.10.20",
        "country": "Finland",
        "countryCode": "FI",
        "regionName": "Uusimaa",
        "city": "Helsinki",
        "lat": 60.1719,
        "lon": 24.9347,
        "timezone": "Europe/Helsinki",
        "as": "AS24940 Hetzner Online GmbH",
        "isp": "Hetzner Online",
        "proxy": true
    }"#;
    let info4 = parse_exit_ip_geo_json(IpProviderKind::InternetData, idata_json).unwrap();
    assert_eq!(info4.ip, "95.216.10.20");
    assert_eq!(info4.country_code.as_deref(), Some("FI"));
    assert_eq!(info4.region.as_deref(), Some("Uusimaa"));
    assert_eq!(info4.asn, Some(24940));
    assert_eq!(info4.org.as_deref(), Some("Hetzner Online GmbH"));
    assert_eq!(info4.is_proxy, Some(true));

    // 5. IP2Location (`api.ip2location.io/`) with string `asn`, `as`, `city_name`, `time_zone`
    let ip2loc_json = r#"{
        "ip": "8.8.8.8",
        "country_code": "US",
        "country_name": "United States of America",
        "region_name": "California",
        "city_name": "Mountain View",
        "latitude": 37.405992,
        "longitude": -122.078515,
        "time_zone": "-07:00",
        "asn": "15169",
        "as": "Google LLC",
        "is_proxy": false
    }"#;
    let info5 = parse_exit_ip_geo_json(IpProviderKind::Ip2Location, ip2loc_json).unwrap();
    assert_eq!(info5.ip, "8.8.8.8");
    assert_eq!(info5.country.as_deref(), Some("United States of America"));
    assert_eq!(info5.country_code.as_deref(), Some("US"));
    assert_eq!(info5.city.as_deref(), Some("Mountain View"));
    assert_eq!(info5.timezone.as_deref(), Some("-07:00"));
    assert_eq!(info5.asn, Some(15169));
    assert_eq!(info5.org.as_deref(), Some("Google LLC"));
    assert_eq!(info5.is_proxy, Some(false));
}

#[tokio::test]
async fn custom_rules_overrides_dns_sniffer_providers_and_connection_tracker_e2e() {
    use crate::{start_core_runtime, CoreInitOptions};
    use cp_types::{
        ConnectionItem, ConnectionSnapshot, CoreCommand, MihomoDnsConfig, MihomoSnifferConfig,
        NetworkLatencyTarget, ProfileCustomRules, UiSnapshot,
    };
    use parking_lot::Mutex;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    // 1. Connection metadata extended fields + speed calculation + 200-cap closed ring queue
    let rich_conn_json = br#"{
        "downloadTotal": 5000,
        "uploadTotal": 2000,
        "connections": [{
            "id": "c-1",
            "upload": 1000,
            "download": 4000,
            "start": "2026-05-01T00:00:00Z",
            "chains": ["GLOBAL", "HK-01"],
            "rule": "DOMAIN-SUFFIX",
            "rulePayload": "google.com",
            "metadata": {
                "network": "tcp",
                "type": "HTTPS",
                "sourceIP": "127.0.0.1",
                "destinationIP": "142.250.1.1",
                "sourcePort": "54321",
                "destinationPort": "443",
                "host": "",
                "sniffHost": "www.google.com",
                "remoteDestination": "142.250.1.1",
                "inboundName": "mixed-in",
                "destinationGeoIP": ["US", "Google"],
                "destinationIPASN": "AS15169 Google LLC"
            }
        }]
    }"#;
    let parsed_snap = ipc::parse_connection_snapshot_bytes(rich_conn_json).unwrap();
    let meta = &parsed_snap.connections[0].metadata;
    assert_eq!(meta.sniff_host, "www.google.com");
    assert_eq!(meta.remote_destination, "142.250.1.1");
    assert_eq!(meta.inbound_name, "mixed-in");
    assert_eq!(meta.destination_geo_ip, vec!["US", "Google"]);
    assert_eq!(meta.destination_ip_asn, "AS15169 Google LLC");

    let tracker = Mutex::new(ipc::ConnectionTracker::default());
    let mut ui_snap = UiSnapshot::default();
    let t0 = Instant::now();

    let mut frame0_conns = Vec::with_capacity(205);
    for idx in 0..205 {
        frame0_conns.push(ConnectionItem {
            id: format!("conn-{idx}"),
            upload: 1000,
            download: 2000,
            ..Default::default()
        });
    }
    ipc::apply_connection_snapshot_with_tracker(
        &tracker,
        &mut ui_snap,
        ConnectionSnapshot {
            download_total: 10_000,
            upload_total: 5_000,
            connections: frame0_conns,
        },
        t0,
    );

    // 1 second later: only `conn-0` remains active with +2048 B up and +8192 B down; 204 closed!
    let t1 = t0 + Duration::from_secs(1);
    ipc::apply_connection_snapshot_with_tracker(
        &tracker,
        &mut ui_snap,
        ConnectionSnapshot {
            download_total: 18_192,
            upload_total: 7_048,
            connections: vec![ConnectionItem {
                id: "conn-0".to_string(),
                upload: 3048,
                download: 10_192,
                ..Default::default()
            }],
        },
        t1,
    );
    assert_eq!(ui_snap.connections.connections[0].upload_speed, 2048);
    assert_eq!(ui_snap.connections.connections[0].download_speed, 8192);
    assert_eq!(
        ui_snap.closed_connections.len(),
        ipc::MAX_CLOSED_CONNECTIONS,
        "closed_connections ring must cap at 200"
    );
    assert_eq!(ui_snap.closed_connections.front().unwrap().id, "conn-5");
    assert_eq!(ui_snap.closed_connections.back().unwrap().id, "conn-204");

    // 2. `/rules` index backfill + `extra`, `/dns/query`, providers & healthcheck 404 fallback
    let rules_json = br#"{"rules":[
        {"type":"DOMAIN","payload":"a.com","proxy":"DIRECT","extra":{"disabled":true,"hitCount":5,"hitAt":"2026-05-01T12:00:00Z","missCount":1,"missAt":null}},
        {"type":"MATCH","payload":"","proxy":"PROXY"}
    ]}"#;
    let parsed_rules = ipc::parse_rules_bytes(rules_json).unwrap();
    assert_eq!(parsed_rules.len(), 2);
    assert_eq!(parsed_rules[0].index, 0);
    assert!(parsed_rules[0].extra.as_ref().unwrap().disabled);
    assert_eq!(parsed_rules[0].extra.as_ref().unwrap().hit_count, 5);
    assert_eq!(parsed_rules[1].index, 1);

    let dns_json = br#"{"Status":0,"Answer":[{"name":"google.com.","type":1,"TTL":120,"data":"142.250.1.1"}]}"#;
    let dns_ans = ipc::parse_dns_query_bytes(dns_json).unwrap();
    assert_eq!(dns_ans.len(), 1);
    assert_eq!(dns_ans[0].data, "142.250.1.1");

    let prov_json = br#"{"providers":{
        "default":{"name":"default","vehicleType":"Compatible","proxies":[{}]},
        "AirportA":{"name":"AirportA","vehicleType":"HTTP","updatedAt":"2026-05-01T00:00:00Z","proxies":[{},{}],"subscriptionInfo":{"Upload":100,"Download":200,"Total":1000,"Expire":1890000000}}
    }}"#;
    let p_provs = ipc::parse_proxy_providers_bytes(prov_json).unwrap();
    assert_eq!(p_provs.len(), 1);
    assert_eq!(p_provs[0].name, "AirportA");
    assert_eq!(p_provs[0].node_count, 2);
    assert_eq!(p_provs[0].sub_info.as_ref().unwrap().total, 1000);

    // Mock HTTP server verifying provider healthcheck 404 fallback to `/proxies/{proxy}/delay`
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        for _ in 0..2 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 2048];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let first = req.lines().next().unwrap_or("");
            let resp = if first.contains("/providers/proxies/AirportA/Node-1/healthcheck") {
                "HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"
                    .to_string()
            } else if first.contains("/proxies/Node-1/delay") {
                let body = r#"{"delay":55}"#;
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
            } else {
                "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_string()
            };
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });
    let cli = ipc::MihomoClient::new(ipc::IpcEndpoint::Http {
        base_url: format!("http://{addr}"),
        secret: None,
    });
    let delay = cli
        .test_proxy_delay_with_provider(
            "Node-1",
            Some("AirportA"),
            "https://www.gstatic.com/generate_204",
            3000,
        )
        .await
        .expect("404 on provider healthcheck must fall back to /proxies/{proxy}/delay");
    assert_eq!(delay, 55);
    let _ = srv.await;

    // 3. End-to-end controller commands: Overrides CRUD, Custom Rules, DNS/Sniffer, Runtime Config, Latency Target
    let tmp = TempTestDir::new("e2e_new_cmds");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();
    dirs::save_app_config(
        tmp.path(),
        &AppConfig {
            core: CoreVariant::Mihomo,
            ..AppConfig::default()
        },
    )
    .unwrap();
    dirs::save_mihomo_config(
        tmp.path(),
        &ControledMihomoConfig {
            mixed_port: 0,
            external_controller: Some(String::new()),
            ..Default::default()
        },
    )
    .unwrap();

    let mut handle = start_core_runtime(
        CoreInitOptions {
            display_version: "2.0.5.2".to_string(),
            upstream_version: "2.0.5".to_string(),
            force_portable: true,
            startup_instant: Instant::now(),
            data_dir_override: Some(tmp.path().to_path_buf()),
            allow_external_attach: false,
            ..CoreInitOptions::default()
        },
        Arc::new(|| {}),
    )
    .await
    .unwrap();

    handle
        .cmd_tx
        .send(CoreCommand::AddLocalOverride {
            name: "My Local Ov".to_string(),
            content: "ipv6: true\n".to_string(),
        })
        .unwrap();
    handle
        .cmd_tx
        .send(CoreCommand::SaveProfileCustomRules {
            id: "default".to_string(),
            rules: ProfileCustomRules {
                prepend: vec!["DOMAIN-SUFFIX,custom-rule.test,DIRECT".to_string()],
                append: Vec::new(),
                delete: Vec::new(),
            },
        })
        .unwrap();
    handle
        .cmd_tx
        .send(CoreCommand::UpdateDnsSnifferSettings {
            control_dns: true,
            use_nameserver_policy: false,
            dns_fake_ip_bypass: Vec::new(),
            dns: Box::new(MihomoDnsConfig {
                enable: true,
                fake_ip_range: "198.18.0.1/16".to_string(),
                nameserver: vec!["https://dns.alidns.com/dns-query".to_string()],
                ..Default::default()
            }),
            control_sniff: true,
            sniffer: MihomoSnifferConfig {
                enable: true,
                override_destination: true,
                ..Default::default()
            },
        })
        .unwrap();
    handle
        .cmd_tx
        .send(CoreCommand::AddNetworkLatencyTarget(NetworkLatencyTarget {
            name: String::new(),
            url: "example.org/ping".to_string(),
        }))
        .unwrap();
    handle
        .cmd_tx
        .send(CoreCommand::LoadRuntimeConfigYaml)
        .unwrap();

    for _ in 0..60 {
        if handle.snapshot.read().runtime_config_revision >= 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let ov_id = {
        let snap = handle.snapshot.read();
        assert_eq!(snap.overrides.items.len(), 1);
        assert_eq!(snap.custom_rules_revision, 1);
        assert_eq!(
            snap.app_config.network_latency_targets[0].url,
            "https://example.org/ping"
        );
        assert_eq!(
            snap.app_config.network_latency_targets[0].name,
            "example.org"
        );
        assert!(snap.runtime_config_yaml.contains("custom-rule.test"));
        assert!(snap.runtime_config_yaml.contains("dns.alidns.com"));
        assert!(snap
            .runtime_config_yaml
            .contains("override-destination: true"));
        snap.overrides.items[0].id.clone()
    };

    handle
        .cmd_tx
        .send(CoreCommand::ToggleGlobalOverride {
            id: ov_id.clone(),
            global: true,
        })
        .unwrap();
    handle
        .cmd_tx
        .send(CoreCommand::SaveOverrideContent {
            id: ov_id.clone(),
            content: "ipv6: true\n+rules:\n  - DOMAIN,from-ov-edit.test,DIRECT\n".to_string(),
        })
        .unwrap();
    handle
        .cmd_tx
        .send(CoreCommand::LoadRuntimeConfigYaml)
        .unwrap();

    for _ in 0..60 {
        if handle.snapshot.read().runtime_config_revision >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(handle
        .snapshot
        .read()
        .runtime_config_yaml
        .contains("from-ov-edit.test"));

    handle.cmd_tx.send(CoreCommand::Shutdown).unwrap();
    let _ = tokio::time::timeout(
        Duration::from_secs(2),
        handle.shutdown_done_rx.wait_for(|&done| done),
    )
    .await;
}

#[tokio::test]
async fn detached_core_marker_reclaim_and_direct_file_log_rotation() {
    use crate::manager::{
        load_detached_core_marker, open_rotated_core_log_stdio, save_detached_core_marker,
        try_reclaim_detached_core, CoreProcessManager, DetachedCoreMarker,
    };

    let tmp = TempTestDir::new("detached_reclaim");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();

    // 1. Direct OS file Stdio rotation (`core-{date}.log` >= max_bytes rotates to `.old` and clones fd for stdout+stderr)
    let log_path = dirs::logs_dir(tmp.path()).join("core-2026-05-01.log");
    let oversized_seed = "A".repeat(64);
    fs::write(&log_path, &oversized_seed).unwrap();

    let (stdout_stdio, stderr_stdio) = open_rotated_core_log_stdio(&log_path, 32);
    let old_log_path = dirs::logs_dir(tmp.path()).join("core-2026-05-01.log.old");
    assert!(
        old_log_path.exists(),
        "oversized log file must rotate to .log.old before spawning core"
    );
    assert_eq!(fs::read_to_string(&old_log_path).unwrap(), oversized_seed);

    // Verify a real child process can write to both stdout and stderr via the cloned file handles without pipes
    #[cfg(windows)]
    let status = std::process::Command::new("cmd")
        .args(["/C", "echo stdout-ok & echo stderr-ok 1>&2"])
        .stdout(stdout_stdio)
        .stderr(stderr_stdio)
        .status()
        .unwrap();
    #[cfg(not(windows))]
    let status = std::process::Command::new("sh")
        .args(["-c", "echo stdout-ok; echo stderr-ok >&2"])
        .stdout(stdout_stdio)
        .stderr(stderr_stdio)
        .status()
        .unwrap();
    assert!(status.success());
    let fresh_logged = fs::read_to_string(&log_path).unwrap();
    assert!(fresh_logged.contains("stdout-ok"));
    assert!(fresh_logged.contains("stderr-ok"));

    // 2. Detached core marker persistence, reclaim (`attached_external == false`), and stale cleanup
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mock_core = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 2048];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let body = r#"{"meta":true,"version":"Mihomo Meta v1.19.4-detached"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let marker = DetachedCoreMarker {
        endpoint: format!("http://{addr}"),
        secret: None,
        pid: None,
        tun_suppressed: None,
    };
    save_detached_core_marker(tmp.path(), &marker).unwrap();
    assert!(dirs::detached_core_marker_path(tmp.path()).exists());

    let compiled_cfg = dirs::work_config_path(tmp.path());
    fs::write(&compiled_cfg, "proxies: []\nrules:\n  - MATCH,DIRECT\n").unwrap();

    let mut mgr = CoreProcessManager::with_allow_attach(false);
    let (_cli, ver) = mgr
        .connect_or_start(
            tmp.path(),
            &AppConfig::default(),
            &ControledMihomoConfig::default(),
            &compiled_cfg,
            false,
        )
        .await
        .expect("must reclaim surviving detached core from detached-core.json");

    assert_eq!(ver, "Mihomo Meta v1.19.4-detached");
    assert!(
        !dirs::detached_core_marker_path(tmp.path()).exists(),
        "detached-core.json must be removed upon reclaim"
    );
    assert!(
        !mgr.is_attached_external(),
        "reclaimed detached core must have attached_external == false (re-adopted as own core)"
    );

    // Re-detaching writes detached-core.json back and flips `attached_external` to true for exit
    mgr.detach_core_on_exit(tmp.path());
    assert!(mgr.is_attached_external());
    assert_eq!(
        load_detached_core_marker(tmp.path()).as_ref(),
        Some(&marker)
    );

    mock_core.abort();
    let _ = mock_core.await;

    // Stale marker pointing to a dead endpoint must be cleaned up automatically
    save_detached_core_marker(
        tmp.path(),
        &DetachedCoreMarker {
            endpoint: "http://127.0.0.1:1".to_string(),
            secret: None,
            pid: None,
            tun_suppressed: None,
        },
    )
    .unwrap();
    assert!(try_reclaim_detached_core(tmp.path()).await.is_none());
    assert!(!dirs::detached_core_marker_path(tmp.path()).exists());
}

#[tokio::test]
async fn custom_rules_loading_flag_and_quick_rule_snapshot_sync() {
    use crate::{start_core_runtime, CoreInitOptions};
    use cp_types::CoreCommand;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let tmp = TempTestDir::new("custom_rules_sync");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();
    dirs::save_mihomo_config(
        tmp.path(),
        &ControledMihomoConfig {
            mixed_port: 0,
            external_controller: Some(String::new()),
            ..Default::default()
        },
    )
    .unwrap();

    let mut handle = start_core_runtime(
        CoreInitOptions {
            display_version: "2.0.5.2".to_string(),
            upstream_version: "2.0.5".to_string(),
            force_portable: true,
            startup_instant: Instant::now(),
            data_dir_override: Some(tmp.path().to_path_buf()),
            allow_external_attach: false,
            ..CoreInitOptions::default()
        },
        Arc::new(|| {}),
    )
    .await
    .unwrap();

    // 1. Invalid ID on LoadProfileCustomRules must reset `custom_rules_loading` back to false
    handle
        .cmd_tx
        .send(CoreCommand::LoadProfileCustomRules {
            id: "../bad_id".to_string(),
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(!handle.snapshot.read().custom_rules_loading);

    // 2. Valid LoadProfileCustomRules populates profile_id, bumps revision to 1, and clears loading
    handle
        .cmd_tx
        .send(CoreCommand::LoadProfileCustomRules {
            id: "default".to_string(),
        })
        .unwrap();
    for _ in 0..40 {
        let ready = {
            let snap = handle.snapshot.read();
            snap.custom_rules_revision >= 1 && !snap.custom_rules_loading
        };
        if ready {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    {
        let snap = handle.snapshot.read();
        assert!(!snap.custom_rules_loading);
        assert_eq!(snap.custom_rules_profile_id.as_deref(), Some("default"));
        assert_eq!(snap.custom_rules_revision, 1);
        assert!(snap.custom_rules.prepend.is_empty());
    }

    // 3. AddQuickRule while custom_rules_profile_id matches active profile must immediately sync `custom_rules` & bump revision
    handle
        .cmd_tx
        .send(CoreCommand::AddQuickRule {
            rule_type: "DOMAIN-SUFFIX".to_string(),
            payload: "sync-guard.example".to_string(),
            target: "DIRECT".to_string(),
        })
        .unwrap();
    for _ in 0..40 {
        if handle.snapshot.read().custom_rules_revision >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    {
        let snap = handle.snapshot.read();
        assert_eq!(snap.custom_rules_revision, 2);
        assert_eq!(
            snap.custom_rules.prepend,
            vec!["DOMAIN-SUFFIX,sync-guard.example,DIRECT".to_string()]
        );
    }

    handle.cmd_tx.send(CoreCommand::Shutdown).unwrap();
    let _ = tokio::time::timeout(
        Duration::from_secs(2),
        handle.shutdown_done_rx.wait_for(|&done| done),
    )
    .await;
}

#[tokio::test]
async fn override_yaml_yml_extension_resolution_prevents_split_brain_files() {
    use crate::{resolve_existing_override_path, start_core_runtime, CoreInitOptions};
    use cp_types::CoreCommand;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let tmp = TempTestDir::new("ov_ext_unify");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();

    // Case A: item metadata says `ext: "yaml"`, but actual file on disk is `ov_legacy.yml`
    let yml_on_disk = dirs::override_file_path(tmp.path(), "ov_legacy", "yml");
    let yaml_sibling = dirs::override_file_path(tmp.path(), "ov_legacy", "yaml");
    fs::write(&yml_on_disk, "ipv6: false\n").unwrap();
    assert_eq!(
        resolve_existing_override_path(tmp.path(), "ov_legacy", "yaml"),
        yml_on_disk
    );

    // Case B: item metadata says `ext: "yml"`, but actual file on disk is `ov_swap.yaml`
    let swap_yaml_on_disk = dirs::override_file_path(tmp.path(), "ov_swap", "yaml");
    fs::write(&swap_yaml_on_disk, "allow-lan: true\n").unwrap();
    assert_eq!(
        resolve_existing_override_path(tmp.path(), "ov_swap", "yml"),
        swap_yaml_on_disk
    );

    // Seed override.yaml with `ov_legacy` (`ext: "yaml"`, `global: true`)
    dirs::save_override_config(
        tmp.path(),
        &OverrideConfig {
            items: vec![OverrideItem {
                id: "ov_legacy".to_string(),
                name: "Legacy YML Override".to_string(),
                override_type: "local".to_string(),
                url: None,
                ext: "yaml".to_string(),
                global: true,
                updated: None,
                extra: BTreeMap::new(),
            }],
            extra: BTreeMap::new(),
        },
    )
    .unwrap();
    dirs::save_mihomo_config(
        tmp.path(),
        &ControledMihomoConfig {
            mixed_port: 0,
            external_controller: Some(String::new()),
            ..Default::default()
        },
    )
    .unwrap();

    let mut handle = start_core_runtime(
        CoreInitOptions {
            display_version: "2.0.5.2".to_string(),
            upstream_version: "2.0.5".to_string(),
            force_portable: true,
            startup_instant: Instant::now(),
            data_dir_override: Some(tmp.path().to_path_buf()),
            allow_external_attach: false,
            ..CoreInitOptions::default()
        },
        Arc::new(|| {}),
    )
    .await
    .unwrap();

    // LoadOverrideContent must locate and read `ov_legacy.yml`
    handle
        .cmd_tx
        .send(CoreCommand::LoadOverrideContent {
            id: "ov_legacy".to_string(),
        })
        .unwrap();
    for _ in 0..40 {
        if handle.snapshot.read().editing_override_revision >= 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        handle.snapshot.read().editing_override_yaml.as_str(),
        "ipv6: false\n"
    );

    // SaveOverrideContent must update `ov_legacy.yml` in-place WITHOUT creating `ov_legacy.yaml`
    handle
        .cmd_tx
        .send(CoreCommand::SaveOverrideContent {
            id: "ov_legacy".to_string(),
            content: "+rules:\n  - DOMAIN,unified-yml.test,DIRECT\n".to_string(),
        })
        .unwrap();
    for _ in 0..40 {
        if handle.snapshot.read().editing_override_revision >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        !yaml_sibling.exists(),
        "SaveOverrideContent must not create duplicate .yaml sibling when .yml exists"
    );
    assert!(fs::read_to_string(&yml_on_disk)
        .unwrap()
        .contains("unified-yml.test"));
    assert!(
        fs::read_to_string(dirs::work_config_path(tmp.path()))
            .unwrap()
            .contains("unified-yml.test"),
        "factory must apply updated .yml override without shadowed stale file"
    );

    // DeleteOverride must remove `ov_legacy.yml` cleanly
    handle
        .cmd_tx
        .send(CoreCommand::DeleteOverride {
            id: "ov_legacy".to_string(),
        })
        .unwrap();
    for _ in 0..40 {
        if handle.snapshot.read().overrides.items.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!yml_on_disk.exists());

    handle.cmd_tx.send(CoreCommand::Shutdown).unwrap();
    let _ = tokio::time::timeout(
        Duration::from_secs(2),
        handle.shutdown_done_rx.wait_for(|&done| done),
    )
    .await;
}

#[test]
fn probe_generation_ids_discard_stale_out_of_order_responses() {
    use crate::controller::{
        try_commit_exit_ip_probe_result, try_commit_latency_probe_result,
        try_commit_route_preview_result,
    };
    use cp_types::{IpGeoInfo, IpProviderKind, RoutePreviewOutcome, UiSnapshot};
    use std::sync::atomic::{AtomicU64, Ordering};

    let mut snap = UiSnapshot::default();

    // 1. RoutePreview generation guard: stale seq=1 arriving while seq=2 is loading must NOT clear loading or overwrite
    let route_seq = AtomicU64::new(0);
    let seq1 = route_seq.fetch_add(1, Ordering::AcqRel) + 1;
    snap.network_probe.route_preview_loading = true;
    let seq2 = route_seq.fetch_add(1, Ordering::AcqRel) + 1;

    assert!(!try_commit_route_preview_result(
        &mut snap,
        &route_seq,
        seq1,
        RoutePreviewOutcome {
            query_target: "stale.example".to_string(),
            final_exit_node: "STALE".to_string(),
            ..Default::default()
        },
    ));
    assert!(
        snap.network_probe.route_preview_loading,
        "stale completion must not clear newer request's loading state"
    );
    assert!(snap.network_probe.route_preview.is_none());

    assert!(try_commit_route_preview_result(
        &mut snap,
        &route_seq,
        seq2,
        RoutePreviewOutcome {
            query_target: "fresh.example".to_string(),
            final_exit_node: "FRESH-NODE".to_string(),
            ..Default::default()
        },
    ));
    assert!(!snap.network_probe.route_preview_loading);
    assert_eq!(
        snap.network_probe
            .route_preview
            .as_ref()
            .unwrap()
            .final_exit_node,
        "FRESH-NODE"
    );

    // Late arrival of seq1 after seq2 already finished must also be discarded
    assert!(!try_commit_route_preview_result(
        &mut snap,
        &route_seq,
        seq1,
        RoutePreviewOutcome {
            query_target: "very-late.example".to_string(),
            final_exit_node: "STALE".to_string(),
            ..Default::default()
        },
    ));
    assert_eq!(
        snap.network_probe
            .route_preview
            .as_ref()
            .unwrap()
            .final_exit_node,
        "FRESH-NODE"
    );

    // 2. ExitIpProbe generation guard
    let ip_seq = AtomicU64::new(0);
    let ip_s1 = ip_seq.fetch_add(1, Ordering::AcqRel) + 1;
    let ip_s2 = ip_seq.fetch_add(1, Ordering::AcqRel) + 1;
    snap.network_probe.ip_loading = true;

    assert!(try_commit_exit_ip_probe_result(
        &mut snap,
        &ip_seq,
        ip_s2,
        Ok(IpGeoInfo {
            provider: IpProviderKind::IpSb,
            ip: "1.1.1.1".to_string(),
            ..Default::default()
        }),
    ));
    assert!(!try_commit_exit_ip_probe_result(
        &mut snap,
        &ip_seq,
        ip_s1,
        Err(anyhow::anyhow!("stale timeout")),
    ));
    assert_eq!(
        snap.network_probe.ip_info.as_ref().unwrap().ip,
        "1.1.1.1",
        "stale error must not overwrite newer IP result"
    );
    assert!(snap.network_probe.ip_error.is_none());

    // 3. LatencyProbe generation guard
    let lat_seq = AtomicU64::new(0);
    let lat_s1 = lat_seq.fetch_add(1, Ordering::AcqRel) + 1;
    let lat_s2 = lat_seq.fetch_add(1, Ordering::AcqRel) + 1;
    snap.network_probe.latency_testing = true;

    let mut stale_map = BTreeMap::new();
    stale_map.insert("https://a.test".to_string(), Some(999));
    assert!(!try_commit_latency_probe_result(
        &mut snap, &lat_seq, lat_s1, stale_map
    ));
    assert!(snap.network_probe.latency_testing);

    let mut fresh_map = BTreeMap::new();
    fresh_map.insert("https://a.test".to_string(), Some(42));
    assert!(try_commit_latency_probe_result(
        &mut snap, &lat_seq, lat_s2, fresh_map
    ));
    assert!(!snap.network_probe.latency_testing);
    assert_eq!(
        snap.network_probe.latency_results.get("https://a.test"),
        Some(&Some(42))
    );
}

#[test]
fn route_preview_matches_mihomo_camelcase_rules_geoip_wildcards_logic_and_rulesets() {
    use crate::controller::{
        domain_regex_matches, domain_wildcard_matches, evaluate_route_preview,
        evaluate_route_preview_with_context, normalize_rule_type, RouteMatchContext,
    };
    use crate::geoip::{self, MmdbReader, RuleProviderEntry};
    use cp_types::{OutboundMode, ProxyGroupView, RoutePreviewQuery, RuleItem};
    use std::sync::Arc;

    // 1. Rule type normalization across YAML hyphenated & Mihomo `/rules` API CamelCase
    assert_eq!(normalize_rule_type("DomainSuffix"), "DOMAINSUFFIX");
    assert_eq!(normalize_rule_type("DOMAIN-SUFFIX"), "DOMAINSUFFIX");
    assert_eq!(normalize_rule_type("IPCIDR"), "IPCIDR");
    assert_eq!(normalize_rule_type("IP-CIDR"), "IPCIDR");
    assert_eq!(normalize_rule_type("IPCIDR6"), "IPCIDR6");
    assert_eq!(normalize_rule_type("IP-CIDR6"), "IPCIDR6");
    assert_eq!(normalize_rule_type("GeoIP"), "GEOIP");
    assert_eq!(normalize_rule_type("RuleSet"), "RULESET");
    assert_eq!(normalize_rule_type("RULE-SET"), "RULESET");
    assert_eq!(normalize_rule_type("DstPort"), "DSTPORT");
    assert_eq!(normalize_rule_type("ProcessName"), "PROCESSNAME");

    // 2. Helper to build a synthetic IPv6 24-bit MMDB where 128.0.0.0/1 (incl. 223.111.252.67) -> CN
    //    and 0.0.0.0/1 (incl. 8.8.8.8) -> US.
    let build_test_mmdb = || -> Arc<MmdbReader> {
        let mut data = Vec::new();
        // offset 0: {"country": {"iso_code": "CN"}}
        let off_cn = data.len();
        data.push((7u8 << 5) | 1);
        data.push((2u8 << 5) | 7);
        data.extend_from_slice(b"country");
        data.push((7u8 << 5) | 1);
        data.push((2u8 << 5) | 8);
        data.extend_from_slice(b"iso_code");
        data.push((2u8 << 5) | 2);
        data.extend_from_slice(b"CN");

        // offset off_us: direct MetaCubeX string "US"
        let off_us = data.len();
        data.push((2u8 << 5) | 2);
        data.extend_from_slice(b"US");

        let node_count: u32 = 97;
        let rec = |off: usize| node_count + 16 + off as u32;
        let mut raw = Vec::new();
        for i in 0..96u32 {
            let left = i + 1;
            let right = node_count;
            raw.extend_from_slice(&[
                ((left >> 16) & 0xFF) as u8,
                ((left >> 8) & 0xFF) as u8,
                (left & 0xFF) as u8,
                ((right >> 16) & 0xFF) as u8,
                ((right >> 8) & 0xFF) as u8,
                (right & 0xFF) as u8,
            ]);
        }
        let left = rec(off_us);
        let right = rec(off_cn);
        raw.extend_from_slice(&[
            ((left >> 16) & 0xFF) as u8,
            ((left >> 8) & 0xFF) as u8,
            (left & 0xFF) as u8,
            ((right >> 16) & 0xFF) as u8,
            ((right >> 8) & 0xFF) as u8,
            (right & 0xFF) as u8,
        ]);
        raw.extend_from_slice(&[0u8; 16]);
        raw.extend_from_slice(&data);
        raw.extend_from_slice(b"\xAB\xCD\xEFMaxMind.com");
        // Metadata map: node_count=97, record_size=24, ip_version=6
        raw.push((7u8 << 5) | 3);
        raw.push((2u8 << 5) | 10);
        raw.extend_from_slice(b"node_count");
        raw.push((6u8 << 5) | 1);
        raw.push(97);
        raw.push((2u8 << 5) | 11);
        raw.extend_from_slice(b"record_size");
        raw.push((5u8 << 5) | 1);
        raw.push(24);
        raw.push((2u8 << 5) | 10);
        raw.extend_from_slice(b"ip_version");
        raw.push((5u8 << 5) | 1);
        raw.push(6);

        Arc::new(MmdbReader::from_bytes(raw).expect("valid synthetic test mmdb"))
    };

    let mmdb = build_test_mmdb();
    let groups = vec![ProxyGroupView {
        name: "Final".to_string(),
        group_type: "Selector".to_string(),
        now: "HK-01".to_string(),
        all: Vec::new(),
        hidden: false,
        testing: false,
        tested_count: 0,
        total_test_count: 0,
    }];

    // 3. CamelCase Mihomo API rules: `www.bilibili.com` MUST hit `DomainSuffix("bilibili.com")`,
    //    NOT fall through to `Match -> Final`!
    let camel_rules = vec![
        RuleItem {
            index: 0,
            rule_type: "DomainSuffix".to_string(),
            payload: "bilibili.com".to_string(),
            proxy: "DIRECT".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 1,
            rule_type: "DomainKeyword".to_string(),
            payload: "openai".to_string(),
            proxy: "Final".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 2,
            rule_type: "IPCIDR".to_string(),
            payload: "1.1.1.0/24".to_string(),
            proxy: "DIRECT".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 3,
            rule_type: "DstPort".to_string(),
            payload: "8443,9000-9010".to_string(),
            proxy: "DIRECT".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 4,
            rule_type: "ProcessName".to_string(),
            payload: "git.exe".to_string(),
            proxy: "DIRECT".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 5,
            rule_type: "GeoIP".to_string(),
            payload: "CN".to_string(),
            proxy: "DIRECT".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 6,
            rule_type: "Match".to_string(),
            payload: String::new(),
            proxy: "Final".to_string(),
            size: None,
            extra: None,
        },
    ];

    let q_bili = RoutePreviewQuery {
        host_or_ip: "www.bilibili.com".to_string(),
        dst_port: 443,
        network: "tcp".to_string(),
        process_name: String::new(),
    };
    let out_bili_suffix = evaluate_route_preview(
        &q_bili,
        "www.bilibili.com",
        443,
        OutboundMode::Rule,
        &camel_rules,
        &groups,
        Vec::new(),
        vec!["223.111.252.67".to_string()],
        None,
    );
    assert_eq!(out_bili_suffix.matched_rule_index, Some(0));
    assert_eq!(out_bili_suffix.matched_rule_type, "DomainSuffix");
    assert_eq!(out_bili_suffix.final_exit_node, "DIRECT");

    // 4. Without a bilibili domain rule, `www.bilibili.com` with resolved IP `223.111.252.67`
    //    MUST match `GeoIP("CN") -> DIRECT` instead of `Match -> Final`!
    let geoip_only_rules = vec![
        RuleItem {
            index: 10,
            rule_type: "DomainSuffix".to_string(),
            payload: "google.com".to_string(),
            proxy: "Final".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 11,
            rule_type: "GeoIP".to_string(),
            payload: "CN".to_string(),
            proxy: "DIRECT".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 12,
            rule_type: "Match".to_string(),
            payload: String::new(),
            proxy: "Final".to_string(),
            size: None,
            extra: None,
        },
    ];
    let ctx_with_mmdb = RouteMatchContext {
        mmdb_override: Some(Arc::clone(&mmdb)),
        ..RouteMatchContext::default()
    };
    let out_bili_geoip = evaluate_route_preview_with_context(
        &q_bili,
        "www.bilibili.com",
        443,
        OutboundMode::Rule,
        &geoip_only_rules,
        &groups,
        Vec::new(),
        vec!["223.111.252.67".to_string()],
        None,
        &ctx_with_mmdb,
    );
    assert_eq!(out_bili_geoip.matched_rule_index, Some(11));
    assert_eq!(out_bili_geoip.matched_rule_type, "GeoIP");
    assert_eq!(out_bili_geoip.matched_rule_payload, "CN");
    assert_eq!(out_bili_geoip.final_exit_node, "DIRECT");

    // US IP `8.8.8.8` does NOT match GeoIP("CN"), so it falls through to `Match -> Final`
    let out_us_geoip = evaluate_route_preview_with_context(
        &q_bili,
        "example.org",
        443,
        OutboundMode::Rule,
        &geoip_only_rules,
        &groups,
        Vec::new(),
        vec!["8.8.8.8".to_string()],
        None,
        &ctx_with_mmdb,
    );
    assert_eq!(out_us_geoip.matched_rule_index, Some(12));
    assert_eq!(out_us_geoip.matched_rule_type, "Match");
    assert_eq!(out_us_geoip.final_exit_node, "HK-01");

    // Verify other CamelCase rule types (`DomainKeyword`, `IPCIDR`, `DstPort`, `ProcessName`)
    let out_kw = evaluate_route_preview(
        &q_bili,
        "api.openai.com",
        443,
        OutboundMode::Rule,
        &camel_rules,
        &groups,
        Vec::new(),
        Vec::new(),
        None,
    );
    assert_eq!(out_kw.matched_rule_index, Some(1));

    let out_cidr = evaluate_route_preview(
        &q_bili,
        "1.1.1.1",
        443,
        OutboundMode::Rule,
        &camel_rules,
        &groups,
        Vec::new(),
        vec!["1.1.1.1".to_string()],
        None,
    );
    assert_eq!(out_cidr.matched_rule_index, Some(2));

    let out_port = evaluate_route_preview(
        &q_bili,
        "unmatched.example",
        9005,
        OutboundMode::Rule,
        &camel_rules,
        &groups,
        Vec::new(),
        Vec::new(),
        None,
    );
    assert_eq!(out_port.matched_rule_index, Some(3));

    let q_proc = RoutePreviewQuery {
        host_or_ip: "unmatched.example".to_string(),
        dst_port: 443,
        network: "tcp".to_string(),
        process_name: r"C:\Program Files\Git\cmd\git.exe".to_string(),
    };
    let out_proc = evaluate_route_preview(
        &q_proc,
        "unmatched.example",
        443,
        OutboundMode::Rule,
        &camel_rules,
        &groups,
        Vec::new(),
        Vec::new(),
        None,
    );
    assert_eq!(out_proc.matched_rule_index, Some(4));

    // 5. `GEOIP,LAN` and `GEOIP,PRIVATE`
    let lan_rules = vec![
        RuleItem {
            index: 0,
            rule_type: "GeoIP".to_string(),
            payload: "LAN".to_string(),
            proxy: "DIRECT".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 1,
            rule_type: "GEOIP".to_string(),
            payload: "PRIVATE".to_string(),
            proxy: "DIRECT".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 2,
            rule_type: "Match".to_string(),
            payload: String::new(),
            proxy: "Final".to_string(),
            size: None,
            extra: None,
        },
    ];
    for lan_ip in ["192.168.1.1", "10.0.0.1", "127.0.0.1", "::1", "fc00::1"] {
        let out = evaluate_route_preview(
            &q_bili,
            lan_ip,
            443,
            OutboundMode::Rule,
            &lan_rules,
            &groups,
            Vec::new(),
            vec![lan_ip.to_string()],
            None,
        );
        assert_eq!(
            out.matched_rule_index,
            Some(0),
            "expected {lan_ip} to match GEOIP,LAN"
        );
    }
    let out_pub_lan = evaluate_route_preview(
        &q_bili,
        "8.8.8.8",
        443,
        OutboundMode::Rule,
        &lan_rules,
        &groups,
        Vec::new(),
        vec!["8.8.8.8".to_string()],
        None,
    );
    assert_eq!(out_pub_lan.matched_rule_index, Some(2));

    // 6. `no-resolve` semantics: domain skips `,no-resolve` before DNS resolution, IP literal matches
    let no_resolve_rules = vec![
        RuleItem {
            index: 0,
            rule_type: "IP-CIDR".to_string(),
            payload: "223.111.0.0/16,no-resolve".to_string(),
            proxy: "REJECT".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 1,
            rule_type: "GeoIP".to_string(),
            payload: "CN".to_string(),
            proxy: "DIRECT".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 2,
            rule_type: "Match".to_string(),
            payload: String::new(),
            proxy: "Final".to_string(),
            size: None,
            extra: None,
        },
    ];
    let out_dom_no_res = evaluate_route_preview_with_context(
        &q_bili,
        "cdn.example.cn",
        443,
        OutboundMode::Rule,
        &no_resolve_rules,
        &groups,
        Vec::new(),
        vec!["223.111.252.67".to_string()],
        None,
        &ctx_with_mmdb,
    );
    assert_eq!(
        out_dom_no_res.matched_rule_index,
        Some(1),
        "domain target must skip IP-CIDR,no-resolve and proceed to GeoIP,CN"
    );
    let out_ip_no_res = evaluate_route_preview_with_context(
        &q_bili,
        "223.111.252.67",
        443,
        OutboundMode::Rule,
        &no_resolve_rules,
        &groups,
        Vec::new(),
        vec!["223.111.252.67".to_string()],
        None,
        &ctx_with_mmdb,
    );
    assert_eq!(
        out_ip_no_res.matched_rule_index,
        Some(0),
        "IP literal target must match IP-CIDR,no-resolve immediately"
    );

    // 7. `DomainWildcard` & `DomainRegex`
    assert!(domain_wildcard_matches("www.google.com", "*.google.com"));
    assert!(!domain_wildcard_matches("a.b.google.com", "*.google.com"));
    assert!(!domain_wildcard_matches("google.com", "*.google.com"));
    assert!(domain_wildcard_matches("google.com", "+.google.com"));
    assert!(domain_wildcard_matches("a.b.google.com", "+.google.com"));
    assert!(domain_wildcard_matches("a.b.google.com", ".google.com"));
    assert!(!domain_wildcard_matches("google.com", ".google.com"));
    assert!(domain_wildcard_matches("img01.hdslb.com", "img*.hdslb.com"));
    assert!(domain_wildcard_matches(
        "a.b.c.example.com",
        "a.+.example.com"
    ));
    assert!(domain_regex_matches(
        "img123.hdslb.com",
        r"^img\d+\.hdslb\.com$"
    ));
    assert!(!domain_regex_matches(
        "imgabc.hdslb.com",
        r"^img\d+\.hdslb\.com$"
    ));
    assert!(domain_regex_matches(
        "api.v2.bilibili.com",
        r"(?:^|\.)bilibili\.com$"
    ));

    // 8. `AND` / `OR` / `NOT` composite logic rules
    let logic_rules = vec![
        RuleItem {
            index: 0,
            rule_type: "AND".to_string(),
            payload: "((DOMAIN-SUFFIX,google.com),(DST-PORT,443),(NOT,((DOMAIN,ads.google.com))))"
                .to_string(),
            proxy: "Final".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 1,
            rule_type: "OR".to_string(),
            payload: "((DomainWildcard,*.bilibili.com),(DomainRegex,^hdslb\\.com$))".to_string(),
            proxy: "DIRECT".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 2,
            rule_type: "NOT".to_string(),
            payload: "((NETWORK,udp))".to_string(),
            proxy: "DIRECT".to_string(),
            size: None,
            extra: None,
        },
    ];
    let out_and_hit = evaluate_route_preview(
        &q_bili,
        "mail.google.com",
        443,
        OutboundMode::Rule,
        &logic_rules,
        &groups,
        Vec::new(),
        Vec::new(),
        None,
    );
    assert_eq!(out_and_hit.matched_rule_index, Some(0));

    let out_and_negated = evaluate_route_preview(
        &q_bili,
        "ads.google.com",
        443,
        OutboundMode::Rule,
        &logic_rules,
        &groups,
        Vec::new(),
        Vec::new(),
        None,
    );
    assert_eq!(out_and_negated.matched_rule_index, Some(2));

    let out_or_hit = evaluate_route_preview(
        &q_bili,
        "www.bilibili.com",
        80,
        OutboundMode::Rule,
        &logic_rules,
        &groups,
        Vec::new(),
        Vec::new(),
        None,
    );
    assert_eq!(out_or_hit.matched_rule_index, Some(1));

    // 8b. `SrcPort` matching when `src_port` is provided in context
    let src_port_rules = vec![
        RuleItem {
            index: 0,
            rule_type: "SrcPort".to_string(),
            payload: "50000-50010".to_string(),
            proxy: "DIRECT".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 1,
            rule_type: "Match".to_string(),
            payload: String::new(),
            proxy: "Final".to_string(),
            size: None,
            extra: None,
        },
    ];
    let ctx_src_port = RouteMatchContext {
        src_port: Some(50005),
        ..RouteMatchContext::default()
    };
    let out_src_port = evaluate_route_preview_with_context(
        &q_bili,
        "example.org",
        443,
        OutboundMode::Rule,
        &src_port_rules,
        &groups,
        Vec::new(),
        Vec::new(),
        None,
        &ctx_src_port,
    );
    assert_eq!(out_src_port.matched_rule_index, Some(0));

    // 9. `RuleSet` evaluation over cached YAML, plain-text, classical, and binary `.mrs` files
    let tmp = TempTestDir::new("ruleset_preview");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();
    let ruleset_dir = dirs::work_dir(tmp.path()).join("ruleset");
    fs::create_dir_all(&ruleset_dir).unwrap();

    fs::write(
        ruleset_dir.join("gfw.yaml"),
        "payload:\n  - '+.youtube.com'\n  - '.subonly.org'\n  - 'exact.example.net'\n",
    )
    .unwrap();
    fs::write(
        ruleset_dir.join("custom_classical.txt"),
        "# comment\nDOMAIN-SUFFIX,bilivideo.com\nIP-CIDR,198.51.100.0/24\n",
    )
    .unwrap();
    fs::write(ruleset_dir.join("binary_only.mrs"), b"MRS\x00\x01\x02\xFF").unwrap();

    let loaded_gfw = geoip::load_rule_provider_entries(tmp.path(), "gfw").expect("load gfw.yaml");
    assert_eq!(
        loaded_gfw,
        vec![
            RuleProviderEntry::DomainSuffix("youtube.com".to_string()),
            RuleProviderEntry::DomainSubdomain("subonly.org".to_string()),
            RuleProviderEntry::DomainExact("exact.example.net".to_string()),
        ]
    );
    assert!(
        geoip::load_rule_provider_entries(tmp.path(), "binary_only").is_none(),
        "binary .mrs files must silently return None"
    );

    let ruleset_rules = vec![
        RuleItem {
            index: 0,
            rule_type: "RuleSet".to_string(),
            payload: "binary_only".to_string(),
            proxy: "REJECT".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 1,
            rule_type: "RuleSet".to_string(),
            payload: "gfw".to_string(),
            proxy: "Final".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 2,
            rule_type: "RULE-SET".to_string(),
            payload: "custom_classical".to_string(),
            proxy: "DIRECT".to_string(),
            size: None,
            extra: None,
        },
        RuleItem {
            index: 3,
            rule_type: "Match".to_string(),
            payload: String::new(),
            proxy: "DIRECT".to_string(),
            size: None,
            extra: None,
        },
    ];
    let ctx_ruleset = RouteMatchContext::for_data_dir(tmp.path().to_path_buf());

    let out_rs_yt = evaluate_route_preview_with_context(
        &q_bili,
        "www.youtube.com",
        443,
        OutboundMode::Rule,
        &ruleset_rules,
        &groups,
        Vec::new(),
        Vec::new(),
        None,
        &ctx_ruleset,
    );
    assert_eq!(out_rs_yt.matched_rule_index, Some(1));
    assert_eq!(out_rs_yt.final_exit_node, "HK-01");

    // `.subonly.org` matches subdomain `a.subonly.org` but NOT apex `subonly.org`
    let out_rs_sub = evaluate_route_preview_with_context(
        &q_bili,
        "a.subonly.org",
        443,
        OutboundMode::Rule,
        &ruleset_rules,
        &groups,
        Vec::new(),
        Vec::new(),
        None,
        &ctx_ruleset,
    );
    assert_eq!(out_rs_sub.matched_rule_index, Some(1));

    let out_rs_apex = evaluate_route_preview_with_context(
        &q_bili,
        "subonly.org",
        443,
        OutboundMode::Rule,
        &ruleset_rules,
        &groups,
        Vec::new(),
        Vec::new(),
        None,
        &ctx_ruleset,
    );
    assert_eq!(out_rs_apex.matched_rule_index, Some(3));

    // Classical text ruleset matches both domain and IP-CIDR entries
    let out_rs_classical_dom = evaluate_route_preview_with_context(
        &q_bili,
        "upos.bilivideo.com",
        443,
        OutboundMode::Rule,
        &ruleset_rules,
        &groups,
        Vec::new(),
        Vec::new(),
        None,
        &ctx_ruleset,
    );
    assert_eq!(out_rs_classical_dom.matched_rule_index, Some(2));

    let out_rs_classical_ip = evaluate_route_preview_with_context(
        &q_bili,
        "198.51.100.42",
        443,
        OutboundMode::Rule,
        &ruleset_rules,
        &groups,
        Vec::new(),
        vec!["198.51.100.42".to_string()],
        None,
        &ctx_ruleset,
    );
    assert_eq!(out_rs_classical_ip.matched_rule_index, Some(2));
}

#[test]
fn local_real_geoip_databases_parse_if_present() {
    use crate::geoip::{self, MmdbReader};
    use std::net::IpAddr;

    let app_data_base = std::env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let Some(base) = app_data_base else {
        return;
    };
    let data_dir = base.join("mihomo-party");
    let work = dirs::work_dir(&data_dir);
    let cn_ip: IpAddr = "223.111.252.67".parse().unwrap();
    let google_ip: IpAddr = "8.8.8.8".parse().unwrap();

    let country_mmdb = work.join("country.mmdb");
    if country_mmdb.is_file() {
        let reader = MmdbReader::from_file(&country_mmdb)
            .expect("local work/country.mmdb must parse cleanly");
        let cn_codes = reader.lookup_country_codes(cn_ip);
        assert!(
            cn_codes.iter().any(|c| c == "CN"),
            "expected country.mmdb to map 223.111.252.67 to CN, got {cn_codes:?}"
        );
    }

    let geoip_metadb = work.join("geoip.metadb");
    if geoip_metadb.is_file() {
        let reader = MmdbReader::from_file(&geoip_metadb)
            .expect("local work/geoip.metadb must parse cleanly");
        let cn_codes = reader.lookup_country_codes(cn_ip);
        assert!(
            cn_codes.iter().any(|c| c == "CN"),
            "expected geoip.metadb to map 223.111.252.67 to CN, got {cn_codes:?}"
        );
        let us_codes = reader.lookup_country_codes(google_ip);
        assert!(
            !us_codes.is_empty(),
            "expected geoip.metadb to map 8.8.8.8 to a non-empty code list"
        );
    }

    if country_mmdb.is_file() || geoip_metadb.is_file() {
        assert!(geoip::lookup_ip_matches_geoip_code(&data_dir, cn_ip, "CN"));
        assert!(
            geoip::lookup_ip_matches_geoip_code(&data_dir, google_ip, "US")
                || geoip::lookup_ip_matches_geoip_code(&data_dir, google_ip, "GOOGLE")
        );
    }

    if work.join("ruleset").join("gfw.yaml").is_file() {
        let entries = geoip::load_rule_provider_entries(&data_dir, "gfw")
            .expect("local work/ruleset/gfw.yaml must parse cleanly");
        assert!(!entries.is_empty());
    }
}

#[test]
fn auto_launch_xml_escape_handles_all_special_chars() {
    assert_eq!(
        platform::xml_escape("plain/path/clash-macaron"),
        "plain/path/clash-macaron"
    );
    assert_eq!(
        platform::xml_escape(r#"A&B <C> "D" 'E'"#),
        "A&amp;B &lt;C&gt; &quot;D&quot; &apos;E&apos;"
    );
}

#[test]
fn auto_launch_windows_task_xml_supports_admin_silent_and_xml_escaping() {
    let normal_exe = Path::new(r"C:\Program Files\Clash & Macaron\clash-macaron.exe");
    let xml_normal = platform::build_windows_autostart_task_xml(normal_exe, false, false);
    assert!(xml_normal.starts_with(r#"<?xml version="1.0" encoding="UTF-16"?>"#));
    assert!(xml_normal.contains(r#"<Task version="1.2""#));
    assert!(xml_normal.contains("<LogonTrigger>"));
    assert!(xml_normal.contains("<Delay>PT3S</Delay>"));
    assert!(xml_normal.contains("<RunLevel>LeastPrivilege</RunLevel>"));
    assert!(xml_normal.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
    assert!(xml_normal.contains("<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>"));
    assert!(xml_normal.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
    assert!(xml_normal.contains(
        r#"<Command>"C:\Program Files\Clash &amp; Macaron\clash-macaron.exe"</Command>"#
    ));
    assert!(!xml_normal.contains("<Arguments>"));

    let xml_admin_silent = platform::build_windows_autostart_task_xml(normal_exe, true, true);
    assert!(xml_admin_silent.contains("<RunLevel>HighestAvailable</RunLevel>"));
    assert!(xml_admin_silent.contains("<Arguments>--minimized</Arguments>"));
    assert!(xml_admin_silent.contains(
        r#"<Command>"C:\Program Files\Clash &amp; Macaron\clash-macaron.exe"</Command>"#
    ));
}

#[test]
fn auto_launch_macos_plist_and_linux_desktop_builders_format_cleanly() {
    let mac_exe = Path::new("/Applications/Clash & Macaron.app/Contents/MacOS/clash-macaron");
    let plist_normal = platform::build_macos_launch_agent_plist(mac_exe, false);
    assert!(plist_normal.contains("<key>Label</key>\n  <string>org.nix18.clash-macaron</string>"));
    assert!(plist_normal.contains(
        "<string>/Applications/Clash &amp; Macaron.app/Contents/MacOS/clash-macaron</string>"
    ));
    assert!(!plist_normal.contains("<string>--minimized</string>"));
    assert!(plist_normal.contains("<key>RunAtLoad</key>\n  <true/>"));
    assert!(plist_normal.contains("<key>KeepAlive</key>\n  <false/>"));
    assert!(plist_normal.contains("<key>ProcessType</key>\n  <string>Interactive</string>"));

    let plist_silent = platform::build_macos_launch_agent_plist(mac_exe, true);
    assert!(plist_silent.contains("<string>--minimized</string>"));

    let linux_exe = Path::new("/opt/Clash Macaron/bin/clash-macaron");
    let desktop_normal = platform::build_linux_autostart_desktop(linux_exe, false);
    assert!(desktop_normal.starts_with("[Desktop Entry]\n"));
    assert!(desktop_normal.contains("Type=Application\n"));
    assert!(desktop_normal.contains("Name=Clash Macaron\n"));
    assert!(desktop_normal.contains("Comment=Clash Macaron (Rust Native)\n"));
    assert!(desktop_normal.contains("Exec=\"/opt/Clash Macaron/bin/clash-macaron\"\n"));
    assert!(desktop_normal.contains("Terminal=false\n"));
    assert!(desktop_normal.contains("Icon=clash-macaron\n"));
    assert!(desktop_normal.contains("X-GNOME-Autostart-enabled=true\n"));

    let linux_special_exe = Path::new("/opt/a\"b$c`d%e\\f\ng\rh/clash-macaron");
    let desktop_silent = platform::build_linux_autostart_desktop(linux_special_exe, true);
    assert!(
        desktop_silent.contains(
            "Exec=\"/opt/a\\\\\"b\\\\$c\\\\`d%%e\\\\\\\\fgh/clash-macaron\" --minimized\n"
        ),
        "unexpected desktop entry: {desktop_silent}"
    );

    assert_eq!(
        platform::strip_windows_extended_prefix(Path::new(
            r"\\?\C:\Program Files\clash-macaron.exe"
        )),
        Path::new(r"C:\Program Files\clash-macaron.exe")
    );
    assert_eq!(
        platform::strip_windows_extended_prefix(Path::new(
            r"\\?\UNC\fileserver\apps\clash-macaron.exe"
        )),
        Path::new(r"\\fileserver\apps\clash-macaron.exe")
    );
}

#[test]
fn resolve_active_core_dir_and_has_installed_specific_core_cover_all_locations() {
    let tmp = TempTestDir::new("active_core_dir");
    let exe_dir = tmp.path().join("app");
    let sidecar_dir = exe_dir.join("resources").join("sidecar");
    let data_dir = tmp.path().join("data");
    let cores_dir = dirs::cores_dir(&data_dir);
    fs::create_dir_all(&sidecar_dir).unwrap();
    fs::create_dir_all(&cores_dir).unwrap();

    let ext = if cfg!(windows) { ".exe" } else { "" };
    let search_dirs = manager::collect_sidecar_candidate_dirs(Some(&exe_dir), None, &data_dir);

    // 1. Absent in both `cores/` and `sidecar/` -> falls back to `<data_dir>/cores`
    assert!(!manager::has_installed_specific_core(&data_dir));
    assert_eq!(
        manager::resolve_active_core_dir_in_dirs(&data_dir, CoreVariant::Mihomo, &search_dirs),
        cores_dir
    );
    assert_eq!(
        manager::resolve_active_core_dir_in_dirs(
            &data_dir,
            CoreVariant::MihomoSpecific,
            &search_dirs
        ),
        cores_dir
    );

    // 2. Absent in `cores/` but present in `sidecar/` -> returns `sidecar/` (never empty `cores/`)
    fs::write(sidecar_dir.join(format!("mihomo{ext}")), b"bundled-mihomo").unwrap();
    fs::write(
        sidecar_dir.join(format!("mihomo-alpha{ext}")),
        b"bundled-alpha",
    )
    .unwrap();
    assert!(!manager::has_installed_specific_core(&data_dir));
    assert_eq!(
        manager::resolve_active_core_dir_in_dirs(&data_dir, CoreVariant::Mihomo, &search_dirs),
        sidecar_dir
    );
    assert_eq!(
        manager::resolve_active_core_dir_in_dirs(&data_dir, CoreVariant::MihomoAlpha, &search_dirs),
        sidecar_dir
    );

    // 3. Present in `cores/mihomo-specific` -> returns `cores/` and `has_installed_specific_core` is true
    fs::write(
        cores_dir.join(format!("mihomo-specific{ext}")),
        b"user-specific",
    )
    .unwrap();
    assert!(manager::has_installed_specific_core(&data_dir));
    assert_eq!(
        manager::resolve_active_core_dir_in_dirs(
            &data_dir,
            CoreVariant::MihomoSpecific,
            &search_dirs
        ),
        cores_dir
    );
    assert_eq!(
        manager::resolve_active_core_dir(&data_dir, CoreVariant::MihomoSpecific),
        cores_dir
    );

    // 4. Coexistence priority: when `cores/mihomo` also exists alongside `sidecar/mihomo`,
    //    `cores/` overrides `sidecar/` for Stable while Alpha still resolves to `sidecar/`.
    fs::write(cores_dir.join(format!("mihomo{ext}")), b"user-mihomo").unwrap();
    assert_eq!(
        manager::resolve_active_core_dir_in_dirs(&data_dir, CoreVariant::Mihomo, &search_dirs),
        cores_dir
    );
    assert_eq!(
        manager::resolve_active_core_dir_in_dirs(&data_dir, CoreVariant::MihomoAlpha, &search_dirs),
        sidecar_dir
    );
}

#[tokio::test]
async fn update_app_preferences_persists_silent_start_and_guards_uninstalled_specific_core() {
    use crate::{start_core_runtime, CoreHandle, CoreInitOptions};
    use cp_types::{AppLanguage, CoreCommand, ThemeMode, ToastLevel};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let tmp = TempTestDir::new("silent_start_and_specific");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();
    dirs::atomic_write_str(
        &dirs::mihomo_config_path(tmp.path()),
        "mixed-port: 0\nmode: rule\n",
    )
    .unwrap();

    let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let opts = CoreInitOptions {
        display_version: "2.0.5.6".to_string(),
        upstream_version: "2.0.5".to_string(),
        force_portable: true,
        startup_instant: Instant::now(),
        data_dir_override: Some(tmp.path().to_path_buf()),
        allow_external_attach: false,
        ..CoreInitOptions::default()
    };

    let CoreHandle {
        cmd_tx,
        snapshot,
        mut shutdown_done_rx,
        ..
    } = start_core_runtime(opts, notify)
        .await
        .expect("start core runtime");

    // Prevent test from mutating real OS auto-launch state if enabled on host
    snapshot.write().auto_launch_enabled = false;
    assert!(!snapshot.read().app_config.silent_start);
    assert_eq!(
        snapshot.read().active_core_path,
        manager::locate_core_binary(tmp.path(), CoreVariant::Mihomo)
    );

    cmd_tx
        .send(CoreCommand::UpdateAppPreferences {
            theme: ThemeMode::System,
            language: AppLanguage::ZhCn,
            silent_start: true,
            use_window_frame: false,
            show_floating_window: false,
            spin_floating_icon: false,
            show_desktop_widget: false,
            desktop_widget_size: cp_types::DesktopWidgetSize::Medium,
            desktop_widget_pin_desktop: true,
            desktop_widget_locked: false,
            release_window_on_close: true,
            hide_unavailable_proxies: false,
            disable_animations: false,
            auto_check_update: false,
            github_proxy: String::new(),
            enable_smart_override: true,
            smart_use_light_gbm: true,
            smart_collect_data: false,
            smart_strategy: SmartCoreStrategy::StickySessions,
            delay_test_url: "https://www.gstatic.com/generate_204".to_string(),
            delay_test_timeout: 5000,
            delay_test_concurrency: 10,
        })
        .unwrap();

    // Without `<data_dir>/cores/mihomo-specific`, switching to MihomoSpecific must guide user without overwriting config
    cmd_tx
        .send(CoreCommand::SwitchCoreVariant(CoreVariant::MihomoSpecific))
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

    {
        let snap = snapshot.read();
        assert!(snap.app_config.silent_start);
        assert_eq!(snap.app_config.core, CoreVariant::ClashRs);
        assert!(snap.core_update.last_error.is_none());
        assert_eq!(
            snap.core_update.status_message.as_deref(),
            Some("尚未安装指定历史版本，请在下方拉取版本列表并下载安装")
        );
        assert!(snap
            .toasts
            .iter()
            .any(|t| t.level == ToastLevel::Info && t.text.contains("尚未安装指定历史版本")));
    }

    let persisted = dirs::load_or_init_app_config(tmp.path()).expect("reload persisted config");
    assert!(persisted.silent_start);
    assert_eq!(persisted.core, CoreVariant::ClashRs);
}

#[test]
fn desktop_widget_state_yaml_roundtrip_and_malformed_fallback() {
    use cp_types::DesktopWidgetSavedState;

    let tmp = TempTestDir::new("desktop_widget_state");
    assert_eq!(
        dirs::desktop_widget_state_path(tmp.path()),
        tmp.path().join("desktop-widget.yaml")
    );
    assert_eq!(
        dirs::widget_snapshot_path(tmp.path()),
        tmp.path().join("widget-snapshot.json")
    );

    // Missing file returns default coordinates
    let def = dirs::load_desktop_widget_state(tmp.path());
    assert_eq!(def.x, None);
    assert_eq!(def.y, None);

    // Save & reload roundtrip preserving unknown keys
    let mut saved = DesktopWidgetSavedState {
        x: Some(1280),
        y: Some(64),
        extra: BTreeMap::new(),
    };
    saved
        .extra
        .insert("monitor".to_string(), Value::String("primary".to_string()));
    dirs::save_desktop_widget_state(tmp.path(), &saved).expect("save desktop-widget.yaml");

    let loaded = dirs::load_desktop_widget_state(tmp.path());
    assert_eq!(loaded.x, Some(1280));
    assert_eq!(loaded.y, Some(64));
    assert_eq!(
        loaded.extra.get("monitor"),
        Some(&Value::String("primary".to_string()))
    );

    // Malformed YAML degrades cleanly to default without panicking
    fs::write(dirs::desktop_widget_state_path(tmp.path()), "x: [broken").unwrap();
    let fallback = dirs::load_desktop_widget_state(tmp.path());
    assert_eq!(fallback.x, None);
    assert_eq!(fallback.y, None);
}

#[tokio::test]
async fn instance_handoff_supports_legacy_json_and_silent_widget_actions() {
    use crate::instance::{acquire_or_handoff, InstanceAcquireOutcome, InstanceHandoffPayload};
    use cp_types::{CoreCommand, UiSnapshot, WidgetAction};
    use parking_lot::RwLock;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    // 1. Legacy JSON payload without `widget_action` must deserialize cleanly
    let legacy_json = r#"{"wake":true,"deep_link":null,"replace_running":false}"#;
    let parsed_legacy: InstanceHandoffPayload =
        serde_json::from_str(legacy_json).expect("deserialize legacy handoff JSON");
    assert!(parsed_legacy.wake);
    assert_eq!(parsed_legacy.deep_link, None);
    assert!(!parsed_legacy.replace_running);
    assert_eq!(parsed_legacy.widget_action, None);

    // `widget_action: None` must be omitted from serialized wire JSON for backward compatibility
    let encoded_legacy = serde_json::to_string(&parsed_legacy).expect("serialize legacy payload");
    assert!(!encoded_legacy.contains("widget_action"));

    // 2. End-to-end loopback handoff: silent TogglePrimaryProxy must NOT wake main window,
    //    whereas OpenMainWindow MUST wake main window.
    let tmp = TempTestDir::new("handoff_widget");
    let data_dir = tmp.path().to_path_buf();
    let first = acquire_or_handoff(
        &data_dir,
        InstanceHandoffPayload {
            wake: true,
            deep_link: None,
            replace_running: false,
            widget_action: None,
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

    // Silent widget action (`wake: false`, `!wakes_main_window()`)
    let dir_silent = data_dir.clone();
    let silent_res = tokio::task::spawn_blocking(move || {
        acquire_or_handoff(
            &dir_silent,
            InstanceHandoffPayload {
                wake: false,
                deep_link: None,
                replace_running: false,
                widget_action: Some(WidgetAction::TogglePrimaryProxy),
            },
        )
    })
    .await
    .unwrap()
    .expect("forward silent widget action");
    assert!(matches!(
        silent_res,
        InstanceAcquireOutcome::ForwardedToRunning
    ));

    let cmd1 = tokio::time::timeout(std::time::Duration::from_secs(2), cmd_rx.recv())
        .await
        .expect("receive silent widget command")
        .expect("channel open");
    assert!(matches!(
        cmd1,
        CoreCommand::ExecuteWidgetAction(WidgetAction::TogglePrimaryProxy)
    ));
    assert!(
        !snapshot.read().show_window_requested,
        "silent widget action must not request main window focus"
    );
    assert_eq!(wake_hits.load(Ordering::SeqCst), 0);

    // Waking widget action (`OpenMainWindow`)
    let dir_open = data_dir.clone();
    let open_res = tokio::task::spawn_blocking(move || {
        acquire_or_handoff(
            &dir_open,
            InstanceHandoffPayload {
                wake: false,
                deep_link: None,
                replace_running: false,
                widget_action: Some(WidgetAction::OpenMainWindow),
            },
        )
    })
    .await
    .unwrap()
    .expect("forward open widget action");
    assert!(matches!(
        open_res,
        InstanceAcquireOutcome::ForwardedToRunning
    ));

    let cmd2 = tokio::time::timeout(std::time::Duration::from_secs(2), cmd_rx.recv())
        .await
        .expect("receive open widget command")
        .expect("channel open");
    assert!(matches!(
        cmd2,
        CoreCommand::ExecuteWidgetAction(WidgetAction::OpenMainWindow)
    ));
    assert!(snapshot.read().show_window_requested);
    assert_eq!(wake_hits.load(Ordering::SeqCst), 1);

    drop(primary_guard);
}

#[tokio::test]
async fn core_runtime_executes_widget_actions_and_persists_widget_snapshot() {
    use crate::{start_core_runtime, widget_bridge, CoreHandle, CoreInitOptions};
    use cp_types::{AppLanguage, CoreCommand, DesktopWidgetSize, ThemeMode, WidgetAction};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let tmp = TempTestDir::new("runtime_widget");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();
    dirs::atomic_write_str(
        &dirs::mihomo_config_path(tmp.path()),
        "mixed-port: 0\nmode: rule\n",
    )
    .unwrap();

    let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let CoreHandle {
        cmd_tx,
        snapshot,
        mut shutdown_done_rx,
        ..
    } = start_core_runtime(
        CoreInitOptions {
            display_version: "2.0.5.12".to_string(),
            upstream_version: "2.0.5".to_string(),
            force_portable: true,
            startup_instant: Instant::now(),
            data_dir_override: Some(tmp.path().to_path_buf()),
            allow_external_attach: false,
            ..CoreInitOptions::default()
        },
        notify,
    )
    .await
    .expect("start core runtime");

    cmd_tx
        .send(CoreCommand::UpdateAppPreferences {
            theme: ThemeMode::Dark,
            language: AppLanguage::EnUs,
            silent_start: false,
            use_window_frame: false,
            show_floating_window: false,
            spin_floating_icon: true,
            show_desktop_widget: true,
            desktop_widget_size: DesktopWidgetSize::Large,
            desktop_widget_pin_desktop: false,
            desktop_widget_locked: true,
            release_window_on_close: true,
            hide_unavailable_proxies: false,
            disable_animations: false,
            auto_check_update: false,
            github_proxy: String::new(),
            enable_smart_override: true,
            smart_use_light_gbm: true,
            smart_collect_data: false,
            smart_strategy: SmartCoreStrategy::StickySessions,
            delay_test_url: "https://www.gstatic.com/generate_204".to_string(),
            delay_test_timeout: 5000,
            delay_test_concurrency: 16,
        })
        .unwrap();

    cmd_tx
        .send(CoreCommand::ExecuteWidgetAction(WidgetAction::SetMode {
            mode: OutboundMode::Global,
        }))
        .unwrap();
    cmd_tx
        .send(CoreCommand::ExecuteWidgetAction(
            WidgetAction::TestNodeDelay {
                group: "MESL".to_string(),
                node: "QA 卡塔尔".to_string(),
            },
        ))
        .unwrap();
    cmd_tx
        .send(CoreCommand::ExecuteWidgetAction(
            WidgetAction::OpenMainWindow,
        ))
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

    {
        let snap = snapshot.read();
        assert!(snap.app_config.show_desktop_widget);
        assert_eq!(
            snap.app_config.desktop_widget_size,
            DesktopWidgetSize::Large
        );
        assert!(!snap.app_config.desktop_widget_pin_desktop);
        assert!(snap.app_config.desktop_widget_locked);
        assert_eq!(snap.mihomo_config.mode, OutboundMode::Global);
        assert!(snap.show_window_requested);
        assert!(
            snap.toasts
                .iter()
                .any(|t| t.text.contains("无法测试节点延迟")),
            "WidgetAction::TestNodeDelay must route to single-node delay test handler, toasts={:?}",
            snap.toasts
        );
        assert!(
            !snap
                .toasts
                .iter()
                .any(|t| t.text.contains("无法执行组测速")),
            "WidgetAction::TestNodeDelay must NOT route to group delay test handler"
        );
    }

    let persisted_cfg = dirs::load_or_init_app_config(tmp.path()).expect("reload app config");
    assert!(persisted_cfg.show_desktop_widget);
    assert_eq!(persisted_cfg.desktop_widget_size, DesktopWidgetSize::Large);
    assert!(!persisted_cfg.desktop_widget_pin_desktop);
    assert!(persisted_cfg.desktop_widget_locked);

    let raw_snap = fs::read_to_string(dirs::widget_snapshot_path(tmp.path()))
        .expect("widget-snapshot.json must exist after runtime updates");
    let parsed_snap: widget_bridge::WidgetSnapshotPayload =
        serde_json::from_str(&raw_snap).expect("parse widget-snapshot.json");
    assert_eq!(
        parsed_snap.schema_version,
        widget_bridge::WIDGET_SNAPSHOT_SCHEMA_VERSION
    );
    assert_eq!(parsed_snap.app_version, "2.0.5.12");
    assert_eq!(parsed_snap.mode, "global");
    assert_eq!(parsed_snap.theme, "dark");
    assert_eq!(parsed_snap.language, "en-US");
    assert!(!parsed_snap.core_running);
}

#[tokio::test]
async fn primary_instance_guard_rejects_handoffs_after_stop_accepting() {
    use crate::instance::{
        acquire_or_handoff, try_forward_to_primary, InstanceAcquireOutcome, InstanceHandoffPayload,
    };
    use cp_types::UiSnapshot;
    use parking_lot::RwLock;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    let tmp = TempTestDir::new("stop_handoff");
    let data_dir = tmp.path().to_path_buf();

    let first = acquire_or_handoff(
        &data_dir,
        InstanceHandoffPayload {
            wake: true,
            deep_link: None,
            replace_running: false,
            widget_action: None,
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

    // Signal shutdown on the primary guard: incoming handoffs must be rejected rather than swallowed.
    primary_guard.stop_accepting_handoffs();

    let meta_path = data_dir.join("single-instance.json");
    let forward_res = tokio::task::spawn_blocking(move || {
        try_forward_to_primary(
            &meta_path,
            &InstanceHandoffPayload {
                wake: true,
                deep_link: Some((
                    "RelaunchSub".to_string(),
                    "https://example.com/sub.yaml".to_string(),
                )),
                replace_running: false,
                widget_action: None,
            },
        )
    })
    .await
    .unwrap();
    let err =
        forward_res.expect_err("handoff must be rejected once stop_accepting_handoffs is called");
    assert!(
        err.to_string().contains("ERR shutting_down"),
        "expected 'ERR shutting_down' rejection, got: {err:#}"
    );
    assert!(
        matches!(
            cmd_rx.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        ),
        "shutting-down primary must not dispatch rejected handoff commands"
    );
    assert!(!snapshot.read().show_window_requested);
    assert_eq!(wake_hits.load(Ordering::SeqCst), 0);

    // Concurrent relaunch while the old guard is tearing down must retry and acquire Primary cleanly.
    // Synchronize the drop with a started flag so the blocking worker genuinely hits contention
    // before `primary_guard` drops without relying on a flaky blind sleep.
    let dir_relaunch = data_dir.clone();
    let relaunch_started = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let started_worker = Arc::clone(&relaunch_started);
    let relaunch_task = tokio::task::spawn_blocking(move || {
        started_worker.store(true, Ordering::Release);
        acquire_or_handoff(
            &dir_relaunch,
            InstanceHandoffPayload {
                wake: true,
                deep_link: None,
                replace_running: false,
                widget_action: None,
            },
        )
    });
    while !relaunch_started.load(Ordering::Acquire) {
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_millis(60)).await;
    drop(primary_guard);

    let relaunch_outcome = relaunch_task
        .await
        .unwrap()
        .expect("relaunch must acquire primary lock once old guard drops");
    assert!(matches!(
        relaunch_outcome,
        InstanceAcquireOutcome::Primary(_)
    ));
}

#[tokio::test]
async fn add_remote_profile_unwraps_subscription_deep_link_and_fetches_mock_http() {
    use crate::{start_core_runtime, CoreHandle, CoreInitOptions};
    use cp_types::CoreCommand;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (req_tx, req_rx) = tokio::sync::oneshot::channel::<String>();

    let server = tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req_line = String::from_utf8_lossy(&buf[..n])
                .lines()
                .next()
                .unwrap_or_default()
                .to_string();
            let _ = req_tx.send(req_line);

            let body = "proxies: []\nrules:\n  - MATCH,DIRECT\n";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/yaml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });

    let tmp = TempTestDir::new("dl_remote_add");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();
    dirs::atomic_write_str(
        &dirs::mihomo_config_path(tmp.path()),
        "mixed-port: 0\nmode: rule\n",
    )
    .unwrap();

    let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let CoreHandle {
        cmd_tx,
        snapshot,
        mut shutdown_done_rx,
        ..
    } = start_core_runtime(
        CoreInitOptions {
            display_version: "2.0.5.12".to_string(),
            upstream_version: "2.0.5".to_string(),
            force_portable: true,
            startup_instant: Instant::now(),
            data_dir_override: Some(tmp.path().to_path_buf()),
            allow_external_attach: false,
            ..CoreInitOptions::default()
        },
        notify,
    )
    .await
    .expect("start core runtime");

    let expected_url = format!("http://127.0.0.1:{}/sub.yaml?token=a+b", addr.port());
    let deep_link = format!(
        "clash://install-config?url=http%3A%2F%2F127.0.0.1%3A{}%2Fsub.yaml%3Ftoken%3Da+b&name=DeepLink%20Airport",
        addr.port()
    );
    cmd_tx
        .send(CoreCommand::AddRemoteProfile {
            name: "install-config".to_string(),
            url: deep_link,
        })
        .unwrap();

    let received_req_line = tokio::time::timeout(Duration::from_secs(5), req_rx)
        .await
        .expect("mock HTTP server should receive subscription fetch")
        .expect("request line channel");
    assert!(
        received_req_line.starts_with("GET /sub.yaml?token=a+b "),
        "unexpected mock HTTP request line: {received_req_line}"
    );

    let mut imported_item = None;
    for _ in 0..120 {
        {
            let snap = snapshot.read();
            if let Some(item) = snap
                .profiles
                .items
                .iter()
                .find(|p| p.url.as_deref() == Some(expected_url.as_str()))
            {
                imported_item = Some(item.clone());
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let item = imported_item.expect("deep-link remote subscription must be imported into snapshot");
    assert_eq!(item.name, "DeepLink Airport");
    assert_eq!(item.url.as_deref(), Some(expected_url.as_str()));

    cmd_tx.send(CoreCommand::Shutdown).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !*shutdown_done_rx.borrow_and_update() {
            if shutdown_done_rx.changed().await.is_err() {
                break;
            }
        }
    })
    .await
    .expect("shutdown_done_rx must complete cleanly");

    server.abort();
}

#[test]
fn macos_grant_core_osascript_sets_setuid_with_tcc_fallback_and_heals_root_data_dir() {
    let sidecar_bin =
        PathBuf::from("/Applications/Clash Macaron.app/Contents/Resources/sidecar/mihomo");
    let cores_dir = PathBuf::from("/Users/alice's/Library/Application Support/mihomo-party/cores/");
    let specific_bin = PathBuf::from(
        "/Users/alice's/Library/Application Support/mihomo-party/cores/mihomo-specific",
    );
    let data_dir = PathBuf::from("/Users/alice's/Library/Application Support/mihomo-party/");
    let dummy_sha = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string();

    let script = platform::build_macos_grant_core_osascript(
        &[
            (sidecar_bin, dummy_sha.clone()),
            (specific_bin, dummy_sha.clone()),
        ],
        &cores_dir,
        &data_dir,
        Some((501, 20)),
    );
    assert!(script.contains("with administrator privileges"));
    assert!(script.contains("/usr/bin/perl"));
    assert!(script.contains("/usr/bin/env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin /usr/bin/perl"));
    assert!(script.contains("O_NOFOLLOW"));
    assert!(script.contains("Digest::SHA->new(256)->addfile($fh)"));
    assert!(script.contains("$copy_sha->hexdigest"));
    assert!(script.contains("$st[3] != 1"));
    assert!(script.contains("chown(0, $gid, $fh)"));
    assert!(script.contains("chmod(04755, $fh)"));
    assert!(
        script.contains("O_EXCL | O_NOFOLLOW")
            && script.contains("syswrite")
            && script.contains("rename($tmp, $fb)")
            && script.contains("cores/mihomo"),
        "bundle sidecar must stage via exclusive fd-based write + rename if macOS TCC blocks .app: {script}"
    );
    assert!(
        script.contains(&dummy_sha),
        "expected SHA-256 digest must be passed into privileged helper: {script}"
    );
    assert!(
        script.contains("/usr/bin/find -P --")
            && script.contains("-prune -o \\\\( -type f -links 1 -o -type d -o -type l \\\\) -user 0 -exec /usr/sbin/chown -h 501:20")
            && !script.contains("mihomo-party//cores"),
        "must trim trailing slash so find -prune protects cores_dir while healing root-owned data_dir files: {script}"
    );

    let relaunch_args = platform::build_elevated_relaunch_args(
        vec![
            "-psn_0_123456".to_string(),
            "clash-macaron://widget/toggle-tun".to_string(),
            "--minimized".to_string(),
        ],
        &data_dir,
        false,
    );
    assert!(!relaunch_args.iter().any(|a| a.starts_with("-psn_")));
    assert!(!relaunch_args
        .iter()
        .any(|a| a.to_ascii_lowercase().starts_with("clash-macaron:")));
    assert!(relaunch_args.iter().any(|a| a == "--minimized"));
    assert!(relaunch_args.iter().any(|a| a == "--replace-running"));
}

#[tokio::test]
async fn initial_connect_recovers_proxy_groups_when_first_poll_returns_empty() {
    use crate::controller::ControllerState;
    use crate::ipc::{IpcEndpoint, MihomoClient};
    use cp_types::OutboundMode;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind mock mihomo controller");
    let addr = listener.local_addr().unwrap();
    let proxies_calls = Arc::new(AtomicUsize::new(0));
    let reload_calls = Arc::new(AtomicUsize::new(0));
    let calls_srv = Arc::clone(&proxies_calls);
    let reload_srv = Arc::clone(&reload_calls);

    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let calls_conn = Arc::clone(&calls_srv);
            let reload_conn = Arc::clone(&reload_srv);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or_default();
                let (status, body) = if first_line.starts_with("PUT /configs") {
                    reload_conn.fetch_add(1, Ordering::AcqRel);
                    ("204 No Content", String::new())
                } else if first_line.starts_with("GET /proxies ") {
                    let count = calls_conn.fetch_add(1, Ordering::AcqRel);
                    if count == 0 && reload_conn.load(Ordering::Acquire) == 0 {
                        // First poll after hydration delay is still empty -> triggers PUT /configs reload.
                        ("200 OK", r#"{"proxies":{}}"#.to_string())
                    } else {
                        (
                            "200 OK",
                            r#"{"proxies":{"Proxy":{"name":"Proxy","type":"Selector","now":"HK-01","all":["HK-01"],"alive":true},"HK-01":{"name":"HK-01","type":"Trojan","alive":true,"udp":true,"history":[{"delay":38}]}}}"#
                                .to_string(),
                        )
                    }
                } else {
                    ("200 OK", "{}".to_string())
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    let tmp = TempTestDir::new("initial_groups_recover");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();
    let compiled_path = dirs::work_config_path(tmp.path());
    dirs::atomic_write_str(
        &compiled_path,
        "proxies:\n  - name: HK-01\n    type: ss\n    server: 1.1.1.1\n    port: 443\n    cipher: aes-128-gcm\n    password: test\nproxy-groups:\n  - name: Proxy\n    type: select\n    proxies:\n      - HK-01\nrules:\n  - MATCH,Proxy\n",
    )
    .unwrap();

    let client = MihomoClient::new(IpcEndpoint::Http {
        base_url: format!("http://127.0.0.1:{}", addr.port()),
        secret: None,
    });
    let (_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);

    let (groups, did_reload) = ControllerState::recover_empty_initial_proxy_groups(
        &client,
        tmp.path(),
        &compiled_path,
        OutboundMode::Rule,
        false,
        Duration::from_millis(20),
        &mut shutdown_rx,
    )
    .await;

    assert!(
        did_reload,
        "managed core with compiled proxy-groups must issue PUT /configs reload when re-poll is still empty"
    );
    assert_eq!(reload_calls.load(Ordering::Acquire), 1);
    assert!(proxies_calls.load(Ordering::Acquire) >= 2);
    assert!(
        groups
            .iter()
            .any(|g| g.name == "Proxy" && g.all.iter().any(|n| n.name == "HK-01")),
        "recovered proxy groups must contain Proxy -> HK-01"
    );

    // Guard-rail 1: When first delayed GET /proxies already returns groups, PUT /configs must NOT run.
    let prev_reloads = reload_calls.load(Ordering::Acquire);
    let (groups_warm, reloaded_warm) = ControllerState::recover_empty_initial_proxy_groups(
        &client,
        tmp.path(),
        &compiled_path,
        OutboundMode::Rule,
        false,
        Duration::from_millis(10),
        &mut shutdown_rx,
    )
    .await;
    assert!(!reloaded_warm);
    assert_eq!(reload_calls.load(Ordering::Acquire), prev_reloads);
    assert!(!groups_warm.is_empty());

    // Guard-rail 2: Attached external core (`was_attached = true`) must NEVER issue PUT /configs even when empty.
    proxies_calls.store(0, Ordering::Release);
    reload_calls.store(0, Ordering::Release);
    let (groups_attached, reloaded_attached) = ControllerState::recover_empty_initial_proxy_groups(
        &client,
        tmp.path(),
        &compiled_path,
        OutboundMode::Rule,
        true,
        Duration::from_millis(10),
        &mut shutdown_rx,
    )
    .await;
    assert!(!reloaded_attached);
    assert_eq!(reload_calls.load(Ordering::Acquire), 0);
    assert!(groups_attached.is_empty());

    server.abort();
}

#[test]
fn compile_runtime_config_persists_tun_route_excludes_and_intranet_nameserver_policy() {
    let tmp = TempTestDir::new("tun-route-exclude-dns-policy");
    let data_dir = tmp.path();
    dirs::ensure_data_subdirs(data_dir).expect("ensure subdirs");

    let profile_yaml = r#"
proxies:
  - name: HK-01
    type: ss
    server: 1.2.3.4
    port: 443
    cipher: aes-128-gcm
    password: secret
proxy-groups:
  - name: Proxy
    type: select
    proxies: [HK-01]
tun:
  route-exclude-address:
    - 192.168.0.0/16
rules:
  - MATCH,Proxy
"#;
    fs::write(data_dir.join("profiles").join("p1.yaml"), profile_yaml).expect("write profile");

    let profile_cfg = ProfileConfig {
        current: Some("p1".to_string()),
        ..Default::default()
    };
    let override_cfg = OverrideConfig::default();

    let mut app_cfg = AppConfig {
        control_dns: true,
        use_nameserver_policy: true,
        ..Default::default()
    };

    let mut mihomo_cfg = ControledMihomoConfig::default();
    mihomo_cfg.tun.enable = true;
    mihomo_cfg.tun.route_exclude_address = vec![
        "10.0.0.0/8".to_string(),
        "172.16.0.0/12".to_string(),
        "192.168.0.0/16".to_string(),
    ];
    let mut dns = cp_types::MihomoDnsConfig::default();
    dns.fake_ip_filter.push("+.intranet.example".to_string());
    dns.nameserver_policy
        .insert("+.intranet.example".to_string(), vec!["system".to_string()]);
    dns.nameserver_policy.insert(
        "+.corp.local".to_string(),
        vec!["172.16.0.1".to_string(), "system".to_string()],
    );
    mihomo_cfg.dns = Some(dns);

    let out_path = factory::compile_runtime_config(
        data_dir,
        &app_cfg,
        &mihomo_cfg,
        &profile_cfg,
        &override_cfg,
    )
    .expect("compile runtime config");
    let compiled_raw = fs::read_to_string(&out_path).expect("read compiled yaml");
    let doc: serde_yaml_ng::Value = serde_yaml_ng::from_str(&compiled_raw).expect("parse compiled");

    // 1. `tun.route-exclude-address` must merge & deduplicate profile + controlled CIDRs
    let excludes: Vec<String> = doc["tun"]["route-exclude-address"]
        .as_sequence()
        .expect("route-exclude-address sequence")
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    assert_eq!(
        excludes,
        vec![
            "192.168.0.0/16".to_string(),
            "10.0.0.0/8".to_string(),
            "172.16.0.0/12".to_string(),
        ]
    );

    // 2. `dns.nameserver-policy` and `fake-ip-filter` are emitted when `use_nameserver_policy = true`
    let compiled_fake_ip: Vec<String> = doc["dns"]["fake-ip-filter"]
        .as_sequence()
        .expect("fake-ip-filter sequence")
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    assert!(compiled_fake_ip.contains(&"+.intranet.example".to_string()));
    assert_eq!(
        doc["dns"]["nameserver-policy"]["+.intranet.example"],
        serde_yaml_ng::Value::from("system")
    );
    let corp_seq = doc["dns"]["nameserver-policy"]["+.corp.local"]
        .as_sequence()
        .expect("+.corp.local resolver sequence");
    assert_eq!(corp_seq.len(), 2);
    assert_eq!(corp_seq[0], serde_yaml_ng::Value::from("172.16.0.1"));
    assert_eq!(corp_seq[1], serde_yaml_ng::Value::from("system"));

    // 3. Disabling `use_nameserver_policy` strips controlled `nameserver-policy` cleanly
    app_cfg.use_nameserver_policy = false;
    let out_path2 = factory::compile_runtime_config(
        data_dir,
        &app_cfg,
        &mihomo_cfg,
        &profile_cfg,
        &override_cfg,
    )
    .expect("compile runtime config without policy");
    let doc2: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(&fs::read_to_string(&out_path2).expect("read compiled 2"))
            .expect("parse compiled 2");
    assert!(
        doc2["dns"]
            .as_mapping()
            .and_then(|m| m.get("nameserver-policy"))
            .is_none(),
        "use_nameserver_policy=false must omit controlled nameserver-policy"
    );
}

#[tokio::test]
async fn controller_update_tun_and_dns_policy_validates_persists_and_compiles() {
    use cp_types::{CoreCommand, MihomoDnsConfig, MihomoSnifferConfig, ToastLevel};
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use std::time::Duration;

    let tmp = TempTestDir::new("ctrl-tun-dns-policy");
    let data_dir = tmp.path();
    dirs::ensure_data_subdirs(data_dir).expect("ensure subdirs");

    // Seed legacy `extra` keys to verify UpdateTunSettings & UpdateDnsSnifferSettings clear them cleanly
    let mut seed_app = AppConfig {
        core: CoreVariant::Mihomo,
        ..AppConfig::default()
    };
    seed_app
        .extra
        .insert("useNameserverPolicy".to_string(), Value::Bool(true));
    dirs::save_app_config(data_dir, &seed_app).expect("save seed app config");
    let mut seed_mihomo = ControledMihomoConfig::default();
    seed_mihomo.tun.extra.insert(
        "route-exclude-address".to_string(),
        Value::Sequence(vec![Value::String("192.168.100.0/24".to_string())]),
    );
    dirs::save_mihomo_config(data_dir, &seed_mihomo).expect("save seed mihomo config");

    let handle = crate::start_core_runtime(
        crate::CoreInitOptions {
            display_version: "2.0.5.12".to_string(),
            upstream_version: "2.0.5".to_string(),
            release_repo: "nix18/clash-macaron".to_string(),
            force_portable: false,
            startup_instant: std::time::Instant::now(),
            data_dir_override: Some(data_dir.to_path_buf()),
            allow_external_attach: false,
            ui_hibernating: Arc::new(AtomicBool::new(false)),
        },
        Arc::new(|| {}),
    )
    .await
    .expect("start core runtime");

    // 1. Invalid CIDR must emit a Warning toast and leave mihomo.yaml untouched
    handle
        .cmd_tx
        .send(CoreCommand::UpdateTunSettings {
            enable: false,
            stack: "mixed".to_string(),
            mtu: 1500,
            auto_route: true,
            strict_route: false,
            auto_detect_interface: true,
            dns_hijack: vec!["any:53".to_string()],
            route_exclude_address: vec!["not-a-cidr/99".to_string()],
        })
        .unwrap();

    for _ in 0..50 {
        if handle
            .snapshot
            .read()
            .toasts
            .iter()
            .any(|t| t.level == ToastLevel::Warning && t.text.contains("not-a-cidr/99"))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(handle
        .snapshot
        .read()
        .toasts
        .iter()
        .any(|t| t.level == ToastLevel::Warning && t.text.contains("not-a-cidr/99")));

    // 2. Valid CIDRs normalize bare IPs, dedup, persist to mihomo.yaml & clear legacy extra key
    handle
        .cmd_tx
        .send(CoreCommand::UpdateTunSettings {
            enable: false,
            stack: "mixed".to_string(),
            mtu: 1500,
            auto_route: true,
            strict_route: false,
            auto_detect_interface: true,
            dns_hijack: vec!["any:53".to_string()],
            route_exclude_address: vec![
                "172.16.0.0/12".to_string(),
                "203.0.113.8".to_string(),
                "172.16.0.0/12".to_string(),
            ],
        })
        .unwrap();

    let mut policy = BTreeMap::new();
    policy.insert("+.intranet.example".to_string(), vec!["system".to_string()]);
    let mut dns = MihomoDnsConfig {
        enable: true,
        nameserver_policy: policy,
        ..Default::default()
    };
    dns.fake_ip_filter.push("+.intranet.example".to_string());
    dns.extra.insert(
        "nameserver-policy".to_string(),
        Value::Mapping(serde_yaml_ng::Mapping::new()),
    );
    handle
        .cmd_tx
        .send(CoreCommand::UpdateDnsSnifferSettings {
            control_dns: true,
            use_nameserver_policy: true,
            dns_fake_ip_bypass: Vec::new(),
            dns: Box::new(dns),
            control_sniff: true,
            sniffer: MihomoSnifferConfig::default(),
        })
        .unwrap();

    for _ in 0..80 {
        let synced = {
            let s = handle.snapshot.read();
            s.app_config.use_nameserver_policy
                && s.mihomo_config.tun.route_exclude_address
                    == vec!["172.16.0.0/12".to_string(), "203.0.113.8/32".to_string()]
        };
        if synced {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let persisted_app = dirs::load_or_init_app_config(data_dir).expect("reload app config");
    assert!(persisted_app.control_dns);
    assert!(persisted_app.use_nameserver_policy);
    assert!(!persisted_app.extra.contains_key("useNameserverPolicy"));

    let persisted_mihomo = dirs::load_or_init_mihomo_config(data_dir).expect("reload mihomo cfg");
    assert_eq!(
        persisted_mihomo.tun.route_exclude_address,
        vec!["172.16.0.0/12".to_string(), "203.0.113.8/32".to_string()]
    );
    assert!(!persisted_mihomo
        .tun
        .extra
        .contains_key("route-exclude-address"));
    let persisted_dns = persisted_mihomo.dns.expect("persisted dns");
    assert_eq!(
        persisted_dns.nameserver_policy.get("+.intranet.example"),
        Some(&vec!["system".to_string()])
    );
    assert!(!persisted_dns.extra.contains_key("nameserver-policy"));

    let work_yaml =
        fs::read_to_string(dirs::work_config_path(data_dir)).expect("read compiled work config");
    let compiled: Value = serde_yaml_ng::from_str(&work_yaml).expect("parse work config");
    assert_eq!(
        compiled["dns"]["nameserver-policy"]["+.intranet.example"],
        Value::from("system")
    );
    assert_eq!(
        compiled["tun"]["route-exclude-address"][1],
        Value::from("203.0.113.8/32")
    );

    let _ = handle.cmd_tx.send(CoreCommand::Shutdown);
    let mut done_rx = handle.shutdown_done_rx.clone();
    let _ = tokio::time::timeout(Duration::from_secs(3), done_rx.wait_for(|d| *d)).await;
}

#[test]
fn clash_rs_custom_doh_path_detector_flags_non_standard_paths_only() {
    let parse_root = |yaml: &str| -> serde_yaml_ng::Mapping {
        match serde_yaml_ng::from_str::<serde_yaml_ng::Value>(yaml).unwrap() {
            serde_yaml_ng::Value::Mapping(m) => m,
            other => panic!("expected YAML mapping, got {other:?}"),
        }
    };

    // Standard `/dns-query`, bare https host, UDP, DoT -> false
    assert!(!crate::controller::has_clash_rs_custom_doh_path_in_root(
        &parse_root(
            r#"
dns:
  enable: true
  nameserver:
    - "https://dns.alidns.com/dns-query"
    - "https://1.1.1.1/dns-query#DIRECT"
    - "https://doh.pub/"
    - "tls://dns.pub:853"
    - "223.5.5.5"
"#,
        )
    ));

    // Disabled DNS -> false even with custom path
    assert!(!crate::controller::has_clash_rs_custom_doh_path_in_root(
        &parse_root(
            r#"
dns:
  enable: false
  nameserver:
    - "https://doh.example.com:8443/api-query/token123"
"#,
        )
    ));

    // Custom DoH path in nameserver -> true
    assert!(crate::controller::has_clash_rs_custom_doh_path_in_root(
        &parse_root(
            r#"
dns:
  enable: true
  nameserver:
    - "https://doh.example.com:39933/api-query/abc123#DIRECT"
"#,
        )
    ));

    // Omitted dns.enable -> false even with custom path
    assert!(!crate::controller::has_clash_rs_custom_doh_path_in_root(
        &parse_root(
            r#"
dns:
  nameserver:
    - "https://doh.example.com:8443/api-query/token123"
"#,
        )
    ));

    // Standard `/dns-query` with query string -> true (`clash-rs` discards query params too)
    assert!(crate::controller::has_clash_rs_custom_doh_path_in_root(
        &parse_root(
            r#"
dns:
  enable: true
  nameserver:
    - "https://doh.example.com/dns-query?token=xyz"
"#,
        )
    ));

    // Custom DoH path in nameserver-policy -> true
    assert!(crate::controller::has_clash_rs_custom_doh_path_in_root(
        &parse_root(
            r#"
dns:
  enable: true
  nameserver:
    - "223.5.5.5"
  nameserver-policy:
    "+.example.com": "https://dns.nextdns.io/abc123"
"#,
        )
    ));
}

#[test]
fn compiled_runtime_config_defaults_store_selected_and_preserves_explicit_false() {
    use cp_types::MihomoDnsConfig;

    let dir = TempTestDir::new("store_selected_default");
    let data_dir = dir.path();
    dirs::ensure_data_subdirs(data_dir).unwrap();

    let app_cfg = AppConfig::default();
    let mut mihomo_cfg = ControledMihomoConfig::default();
    let dns = MihomoDnsConfig {
        enhanced_mode: "fake-ip".to_string(),
        ..Default::default()
    };
    mihomo_cfg.dns = Some(dns);

    let profile_cfg = ProfileConfig {
        current: Some("p1".to_string()),
        ..Default::default()
    };
    let override_cfg = OverrideConfig::default();

    // 1. Profile without `profile:` section gets `store-selected: true` and `store-fake-ip: true`
    fs::write(
        dirs::profile_file_path(data_dir, "p1"),
        "proxies: []\nproxy-groups:\n  - name: PROXY\n    type: select\n    proxies: [DIRECT]\nrules:\n  - MATCH,DIRECT\n",
    )
    .unwrap();
    let compiled_path = factory::compile_runtime_config(
        data_dir,
        &app_cfg,
        &mihomo_cfg,
        &profile_cfg,
        &override_cfg,
    )
    .expect("compile runtime config");
    let doc: Value = serde_yaml_ng::from_str(&fs::read_to_string(&compiled_path).unwrap()).unwrap();
    assert_eq!(doc["profile"]["store-selected"], Value::Bool(true));
    assert_eq!(doc["profile"]["store-fake-ip"], Value::Bool(true));

    // 2. Explicit `store-selected: false` in user profile is preserved untouched
    fs::write(
        dirs::profile_file_path(data_dir, "p1"),
        "profile:\n  store-selected: false\n  store-fake-ip: false\nproxies: []\nrules:\n  - MATCH,DIRECT\n",
    )
    .unwrap();
    let compiled_path2 = factory::compile_runtime_config(
        data_dir,
        &app_cfg,
        &mihomo_cfg,
        &profile_cfg,
        &override_cfg,
    )
    .expect("compile runtime config with explicit false");
    let doc2: Value =
        serde_yaml_ng::from_str(&fs::read_to_string(&compiled_path2).unwrap()).unwrap();
    assert_eq!(doc2["profile"]["store-selected"], Value::Bool(false));
    assert_eq!(doc2["profile"]["store-fake-ip"], Value::Bool(false));
}

#[test]
fn selected_nodes_store_roundtrip_and_work_cache_readability() {
    use cp_types::{ProxyGroupView, ProxyNodeView};

    let dir = TempTestDir::new("selected_nodes_store");
    let data_dir = dir.path();
    dirs::ensure_data_subdirs(data_dir).unwrap();

    // Missing, empty, or malformed `selected-nodes.json` safely fall back to empty map
    assert!(dirs::load_selected_nodes(data_dir).is_empty());
    fs::write(dirs::selected_nodes_path(data_dir), "   \n").unwrap();
    assert!(dirs::load_selected_nodes(data_dir).is_empty());
    fs::write(dirs::selected_nodes_path(data_dir), "{not valid json").unwrap();
    assert!(dirs::load_selected_nodes(data_dir).is_empty());

    // Missing, 0-byte, or non-regular `work/cache.db` triggers replay fallback cleanly
    assert!(manager::is_work_cache_unreadable_or_missing(data_dir));
    assert!(!manager::is_work_cache_unreadable_by_current_user(data_dir));
    let cache_path = dirs::work_dir(data_dir).join("cache.db");
    fs::create_dir(&cache_path).unwrap();
    assert!(manager::is_work_cache_unreadable_or_missing(data_dir));
    assert!(!manager::is_work_cache_unreadable_by_current_user(data_dir));
    fs::remove_dir(&cache_path).unwrap();
    fs::write(&cache_path, b"").unwrap();
    assert!(manager::is_work_cache_unreadable_or_missing(data_dir));
    fs::write(&cache_path, b"non-empty-cache-db").unwrap();
    assert!(!manager::is_work_cache_unreadable_or_missing(data_dir));

    // Clash RS compatibility mode uses a separate cache filename from Mihomo.
    let clash_rs_cache = manager::profile_cache_path(data_dir, cp_types::CoreVariant::ClashRs);
    assert_eq!(
        clash_rs_cache,
        dirs::work_dir(data_dir).join("clash-rs-cache.db")
    );
    assert_eq!(
        manager::profile_cache_path(data_dir, cp_types::CoreVariant::Mihomo),
        cache_path
    );
    assert!(manager::is_profile_cache_unreadable_or_missing(
        data_dir,
        cp_types::CoreVariant::ClashRs
    ));
    assert!(!manager::is_profile_cache_unreadable_or_missing(
        data_dir,
        cp_types::CoreVariant::Mihomo
    ));
    fs::write(&clash_rs_cache, b"selected: {}\n").unwrap();
    assert!(!manager::is_profile_cache_unreadable_or_missing(
        data_dir,
        cp_types::CoreVariant::ClashRs
    ));

    // GUI-owned `selected-nodes.json` persists per-profile selections cleanly
    let mut store = dirs::SelectedNodesStore::new();
    let mut prof_map = BTreeMap::new();
    prof_map.insert("PROXY".to_string(), "HK 01".to_string());
    prof_map.insert("Media".to_string(), "JP 02".to_string());
    prof_map.insert("Auto".to_string(), "US 01".to_string());
    prof_map.insert("Stale".to_string(), "DeletedNode".to_string());
    store.insert("prof_main".to_string(), prof_map.clone());
    dirs::save_selected_nodes(data_dir, &store).expect("save selected-nodes.json");
    let loaded = dirs::load_selected_nodes(data_dir);
    assert_eq!(loaded, store);

    // Replay planner only targets `Selector`/`select` groups whose live `now` differs and node exists
    assert!(crate::controller::is_selector_group_type("Selector"));
    assert!(crate::controller::is_selector_group_type("select"));
    assert!(!crate::controller::is_selector_group_type("URLTest"));
    assert!(!crate::controller::is_selector_group_type("Fallback"));

    let mk_node = |name: &str| ProxyNodeView {
        name: name.to_string(),
        proxy_type: "Shadowsocks".to_string(),
        delay_ms: None,
        alive: true,
        udp: true,
        smart_weight: None,
        provider_name: None,
    };
    let groups = vec![
        ProxyGroupView {
            name: "PROXY".to_string(),
            group_type: "Selector".to_string(),
            now: "US 01".to_string(),
            all: vec![mk_node("US 01"), mk_node("HK 01")],
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        },
        ProxyGroupView {
            name: "Media".to_string(),
            group_type: "select".to_string(),
            now: "JP 02".to_string(), // already matches saved -> skip
            all: vec![mk_node("JP 02"), mk_node("SG 01")],
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        },
        ProxyGroupView {
            name: "Auto".to_string(),
            group_type: "URLTest".to_string(), // non-selector -> skip
            now: "SG 01".to_string(),
            all: vec![mk_node("SG 01"), mk_node("US 01")],
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        },
        ProxyGroupView {
            name: "Stale".to_string(),
            group_type: "Selector".to_string(),
            now: "US 01".to_string(),
            all: vec![mk_node("US 01")], // saved node no longer present -> skip
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        },
    ];
    let planned = crate::controller::plan_selected_node_replays(&groups, &prof_map);
    assert_eq!(planned, vec![("PROXY".to_string(), "HK 01".to_string())]);

    // `seed_missing_selector_entries` must NEVER overwrite an existing saved selection (e.g.
    // a stale core cache before replay or a not-yet-hydrated provider group) and only inserts
    // groups absent from `selected-nodes.json`.
    let mut saved_entries = BTreeMap::from([
        ("PROXY".to_string(), "HK 01".to_string()),
        ("ProviderGroup".to_string(), "JP 01".to_string()),
    ]);
    let seed_groups = vec![
        ProxyGroupView {
            name: "PROXY".to_string(),
            group_type: "Selector".to_string(),
            now: "US 01".to_string(), // stale core cache value
            all: vec![mk_node("US 01"), mk_node("HK 01")],
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        },
        ProxyGroupView {
            name: "ProviderGroup".to_string(),
            group_type: "Selector".to_string(),
            now: "DIRECT".to_string(), // provider not hydrated yet
            all: vec![mk_node("DIRECT")],
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        },
        ProxyGroupView {
            name: "NewGroup".to_string(),
            group_type: "select".to_string(),
            now: "SG 01".to_string(),
            all: vec![mk_node("SG 01")],
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        },
    ];
    assert!(crate::controller::seed_missing_selector_entries(
        &mut saved_entries,
        &seed_groups
    ));
    assert_eq!(
        saved_entries.get("PROXY").map(String::as_str),
        Some("HK 01")
    );
    assert_eq!(
        saved_entries.get("ProviderGroup").map(String::as_str),
        Some("JP 01")
    );
    assert_eq!(
        saved_entries.get("NewGroup").map(String::as_str),
        Some("SG 01")
    );

    // Post-reconcile external dashboard changes update converged groups, while an unreconciled
    // provider group hydrating from placeholder `DIRECT` -> default `US 01` must NOT clobber its
    // saved `JP 01` target before `DelayedInitialRefresh` replays it.
    let mut observed = BTreeMap::new();
    let mut live_after_replay = seed_groups.clone();
    live_after_replay[0].now = "HK 01".to_string();
    crate::controller::record_observed_selector_nows(&mut observed, &live_after_replay);
    assert!(!crate::controller::sync_observed_selector_changes(
        &mut saved_entries,
        &mut observed,
        &live_after_replay
    ));
    live_after_replay[1].all = vec![mk_node("US 01"), mk_node("JP 01")];
    live_after_replay[1].now = "US 01".to_string(); // provider hydrated before delayed replay
    assert!(!crate::controller::sync_observed_selector_changes(
        &mut saved_entries,
        &mut observed,
        &live_after_replay
    ));
    assert_eq!(
        saved_entries.get("ProviderGroup").map(String::as_str),
        Some("JP 01")
    );
    live_after_replay[0].now = "US 01".to_string(); // switched via external dashboard
    assert!(crate::controller::sync_observed_selector_changes(
        &mut saved_entries,
        &mut observed,
        &live_after_replay
    ));
    assert_eq!(
        saved_entries.get("PROXY").map(String::as_str),
        Some("US 01")
    );
    assert_eq!(
        saved_entries.get("ProviderGroup").map(String::as_str),
        Some("JP 01")
    );

    // Stopped manager reports no active managed PID
    assert_eq!(
        manager::CoreProcessManager::new().active_managed_pid(),
        None
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let my_uid = fs::symlink_metadata(data_dir).unwrap().uid();
        let cores_dir = dirs::cores_dir(data_dir);
        fs::write(cores_dir.join("mihomo"), b"bin").unwrap();
        assert!(platform::dir_contains_uid(data_dir, &cores_dir, my_uid, 4));
        assert!(!platform::dir_contains_uid(data_dir, data_dir, my_uid, 4));
        assert!(!platform::dir_contains_uid(
            data_dir,
            &cores_dir,
            u32::MAX - 1,
            4
        ));
    }
}

#[test]
fn load_config_with_backup_distinguishes_permission_denied_from_corruption() {
    let dir = TempTestDir::new("perm_fallback_vs_corrupt");
    let cfg_path = dir.path().join("config.yaml");
    fs::write(&cfg_path, "core: clash-rs\n").unwrap();

    // 1. PermissionDenied (even wrapped with anyhow context) sets `permission_fallback = true`,
    //    preserves original file untouched, and creates zero `.bak` files
    let perm_err = anyhow::Error::new(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "EACCES",
    ))
    .context("failed to read YAML config");
    assert!(crate::controller::err_is_permission_denied(&perm_err));

    let mut warnings = Vec::new();
    let mut perm_fallback = false;
    let cfg: AppConfig = crate::controller::load_config_with_backup(
        || Err(perm_err),
        &cfg_path,
        "应用配置 ",
        &mut warnings,
        &mut perm_fallback,
    );
    assert_eq!(cfg.core, AppConfig::default().core);
    assert!(perm_fallback);
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("权限"));
    assert_eq!(fs::read_to_string(&cfg_path).unwrap(), "core: clash-rs\n");
    let bak_count = fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".bak."))
        .count();
    assert_eq!(bak_count, 0, "PermissionDenied must not create .bak files");

    // 2. Non-permission YAML corruption keeps `permission_fallback = false` and creates `.bak`
    let parse_err = anyhow::anyhow!("invalid YAML syntax");
    assert!(!crate::controller::err_is_permission_denied(&parse_err));
    let mut corrupt_warnings = Vec::new();
    let mut corrupt_perm = false;
    let _: AppConfig = crate::controller::load_config_with_backup(
        || Err(parse_err),
        &cfg_path,
        "应用配置 ",
        &mut corrupt_warnings,
        &mut corrupt_perm,
    );
    assert!(!corrupt_perm);
    let bak_count_after = fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".bak."))
        .count();
    assert_eq!(bak_count_after, 1, "YAML corruption must back up original");
}

#[test]
fn process_private_bytes_samples_live_process_and_handles_invalid_pids() {
    use std::io::Read;
    use std::process::Stdio;

    assert_eq!(platform::process_private_bytes(0), None);
    assert_eq!(platform::process_private_bytes(u32::MAX), None);
    let self_pid = std::process::id();
    let self_mem = platform::process_private_bytes(self_pid)
        .expect("current process private bytes must be readable");
    assert!(self_mem > 0);

    // Spawn a zero-network single-process child that emits one readiness byte to stdout and then
    // blocks on stdin until terminated (no orphaned grandchild processes, no startup race).
    #[cfg(windows)]
    let mut child = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("cmd")
            .args(["/C", "echo r& set /p _="])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .spawn()
            .expect("spawn windows child")
    };
    #[cfg(unix)]
    let mut child = std::process::Command::new("sh")
        .args(["-c", "printf r; exec sleep 30"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn unix child");

    // Wait for readiness byte so loader/working-set initialization has completed
    let mut ready = [0u8; 1];
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.read_exact(&mut ready);
    }

    let child_pid = child.id();
    let mut child_mem = None;
    for _ in 0..10 {
        if let Some(bytes) = platform::process_private_bytes(child_pid).filter(|&b| b > 0) {
            child_mem = Some(bytes);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    drop(child.stdin.take());
    let _ = child.kill();
    let _ = child.wait();
    assert!(
        child_mem.is_some_and(|b| b > 0),
        "live child process private working set must be > 0, got {child_mem:?}"
    );
}

#[tokio::test]
async fn realtime_memory_ws_yields_when_os_mem_active() {
    use crate::ipc::{IpcEndpoint, MihomoClient};
    use futures_util::SinkExt;
    use parking_lot::RwLock;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let frames_sent = Arc::new(AtomicUsize::new(0));
    let frames_sent_srv = Arc::clone(&frames_sent);

    // Deterministic mock WS server: unbounded accept loop, keeps non-`/memory` streams open so
    // they never churn, and streams `/memory` frames continuously while counting delivered frames.
    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let sent = Arc::clone(&frames_sent_srv);
            tokio::spawn(async move {
                let mut is_memory = false;
                let callback =
                    |req: &tokio_tungstenite::tungstenite::handshake::server::Request,
                     resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
                        is_memory = req.uri().path().starts_with("/memory");
                        Ok(resp)
                    };
                let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(stream, callback).await else {
                    return;
                };
                if is_memory {
                    loop {
                        if ws
                            .send(Message::Text(r#"{"inuse":123456,"oslimit":0}"#.into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                        sent.fetch_add(1, Ordering::Release);
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                } else {
                    std::future::pending::<()>().await;
                }
            });
        }
    });

    let endpoint = IpcEndpoint::Http {
        base_url: format!("http://{addr}"),
        secret: None,
    };
    let client = MihomoClient::new(endpoint);
    let snap = Arc::new(RwLock::new(UiSnapshot::default()));
    snap.write().metrics.core_inuse_bytes = 55_000_000;
    let os_mem_active = Arc::new(AtomicBool::new(true));
    let repaints = Arc::new(AtomicUsize::new(0));
    let repaints_cb = Arc::clone(&repaints);
    let guard = ipc::spawn_realtime_streams_with_hibernation_and_os_mem(
        client,
        "info".to_string(),
        Arc::clone(&snap),
        Arc::new(parking_lot::Mutex::new(ipc::ConnectionTracker::default())),
        Arc::new(AtomicBool::new(false)),
        Arc::clone(&os_mem_active),
        Arc::new(move || {
            repaints_cb.fetch_add(1, Ordering::Relaxed);
        }),
    );

    // Phase 1: wait until at least 3 `/memory` frames have genuinely been delivered while
    // `os_mem_active == true`, verifying zero overwrites AND zero spurious repaints.
    for _ in 0..80 {
        if frames_sent.load(Ordering::Acquire) >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        frames_sent.load(Ordering::Acquire) >= 3,
        "mock /memory stream must deliver frames before Phase 1 assertion"
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(snap.read().metrics.core_inuse_bytes, 55_000_000);
    assert_eq!(repaints.load(Ordering::Relaxed), 0);

    // Phase 2: once OS sampler yields (`false`), `/memory` WS resumes updating & repainting
    os_mem_active.store(false, Ordering::Relaxed);
    for _ in 0..80 {
        if snap.read().metrics.core_inuse_bytes == 123_456 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(snap.read().metrics.core_inuse_bytes, 123_456);
    assert!(repaints.load(Ordering::Relaxed) >= 1);

    guard.stop();
    server.abort();
}

#[tokio::test]
async fn realtime_logs_burst_is_coalesced_and_keeps_latest_entry() {
    use crate::ipc::{IpcEndpoint, MihomoClient};
    use futures_util::SinkExt;
    use parking_lot::RwLock;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let logs_sent = Arc::new(AtomicUsize::new(0));
    let logs_sent_srv = Arc::clone(&logs_sent);

    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let sent = Arc::clone(&logs_sent_srv);
            tokio::spawn(async move {
                let mut is_logs = false;
                let callback =
                    |req: &tokio_tungstenite::tungstenite::handshake::server::Request,
                     resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
                        is_logs = req.uri().path().starts_with("/logs");
                        Ok(resp)
                    };
                let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(stream, callback).await else {
                    return;
                };
                if is_logs {
                    for i in 0..20 {
                        let frame = format!(r#"{{"type":"info","payload":"burst-log-{i}"}}"#);
                        if ws.send(Message::Text(frame.into())).await.is_err() {
                            break;
                        }
                        sent.fetch_add(1, Ordering::Release);
                        tokio::time::sleep(Duration::from_millis(2)).await;
                    }
                }
                std::future::pending::<()>().await;
            });
        }
    });

    let endpoint = IpcEndpoint::Http {
        base_url: format!("http://{addr}"),
        secret: None,
    };
    let client = MihomoClient::new(endpoint);
    let snap = Arc::new(RwLock::new(UiSnapshot::default()));
    let repaints = Arc::new(AtomicUsize::new(0));
    let repaints_cb = Arc::clone(&repaints);
    let guard = ipc::spawn_realtime_streams(
        client,
        "info".to_string(),
        Arc::clone(&snap),
        Arc::new(move || {
            repaints_cb.fetch_add(1, Ordering::Relaxed);
        }),
    );

    for _ in 0..150 {
        if logs_sent.load(Ordering::Acquire) >= 20
            && snap
                .read()
                .logs
                .back()
                .is_some_and(|entry| entry.payload == "burst-log-19")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        logs_sent.load(Ordering::Acquire),
        20,
        "mock /logs burst must deliver all 20 frames"
    );
    assert_eq!(
        snap.read().logs.back().map(|entry| entry.payload.as_str()),
        Some("burst-log-19"),
        "snapshot must retain the latest log entry after the burst"
    );

    // Let the coalesced trailing notification (200ms interval) fire.
    tokio::time::sleep(Duration::from_millis(260)).await;
    let repaint_count = repaints.load(Ordering::Relaxed);
    assert!(
        repaint_count >= 1,
        "log bursts must trigger at least one repaint notification"
    );
    assert!(
        repaint_count < 10,
        "20 rapid /logs updates must be coalesced, got {repaint_count} repaints"
    );

    guard.stop();
    server.abort();
}

#[test]
fn additive_intranet_dns_bypass_and_policy_merge_when_control_dns_false() {
    let tmp = TempTestDir::new("additive-dns-merge");
    let data_dir = tmp.path();
    dirs::ensure_data_subdirs(data_dir).expect("ensure subdirs");

    let profile_yaml = r#"
proxies:
  - { name: "NodeA", type: ss, server: "192.0.2.1", port: 443, cipher: aes-128-gcm, password: "p" }
proxy-groups:
  - { name: "Proxy", type: select, proxies: ["NodeA", "DIRECT"] }
dns:
  enable: true
  enhanced-mode: fake-ip
  default-nameserver:
    - 192.0.2.1
  nameserver:
    - 8.8.8.8
  fake-ip-filter:
    - "*.lan"
    - "+.corp.local"
  nameserver-policy:
    "+.ts.net": "100.100.100.100"
    "+.corp.local": "192.0.2.53"
rules:
  - MATCH,Proxy
"#;
    fs::write(data_dir.join("profiles").join("sub1.yaml"), profile_yaml).expect("write profile");

    let profile_cfg = ProfileConfig {
        current: Some("sub1".to_string()),
        ..Default::default()
    };
    let override_cfg = OverrideConfig::default();

    let app_cfg = AppConfig {
        control_dns: false,
        use_nameserver_policy: true,
        dns_fake_ip_bypass: vec![
            " +.CORP.LOCAL ".to_string(),
            "+.intranet.example".to_string(),
            "+.INTRANET.EXAMPLE".to_string(),
            "*".to_string(),
            "   ".to_string(),
        ],
        ..Default::default()
    };

    let mut mihomo_cfg = ControledMihomoConfig::default();
    let mut controlled_dns = cp_types::MihomoDnsConfig {
        nameserver: vec!["172.16.0.9".to_string()],
        ..Default::default()
    };
    controlled_dns
        .nameserver_policy
        .insert("+.corp.local".to_string(), vec!["172.16.0.1".to_string()]);
    controlled_dns.nameserver_policy.insert(
        "+.intranet.example".to_string(),
        vec!["172.16.0.1".to_string(), "system".to_string()],
    );
    mihomo_cfg.dns = Some(controlled_dns);

    let out_path = factory::compile_runtime_config(
        data_dir,
        &app_cfg,
        &mihomo_cfg,
        &profile_cfg,
        &override_cfg,
    )
    .expect("compile runtime config");
    let doc: Value = serde_yaml_ng::from_str(&fs::read_to_string(&out_path).unwrap()).unwrap();

    // Subscription main DNS & default-nameserver remain untouched
    assert_eq!(doc["dns"]["nameserver"][0], Value::from("8.8.8.8"));
    assert_eq!(
        doc["dns"]["default-nameserver"][0],
        Value::from("192.0.2.1")
    );

    // `dns_fake_ip_bypass` appends deduplicated entries and skips wildcard-all `*`
    let filter: Vec<&str> = doc["dns"]["fake-ip-filter"]
        .as_sequence()
        .expect("fake-ip-filter sequence")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(filter, vec!["*.lan", "+.corp.local", "+.intranet.example"]);

    // `nameserver-policy` preserves subscription entries, lets user keys win, and formats 1 vs N servers
    assert_eq!(
        doc["dns"]["nameserver-policy"]["+.ts.net"],
        Value::from("100.100.100.100")
    );
    assert_eq!(
        doc["dns"]["nameserver-policy"]["+.corp.local"],
        Value::from("172.16.0.1")
    );
    let intranet_seq: Vec<&str> = doc["dns"]["nameserver-policy"]["+.intranet.example"]
        .as_sequence()
        .expect("multi-server sequence")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(intranet_seq, vec!["172.16.0.1", "system"]);

    // Legacy `extra` fallbacks (`app_cfg.extra["dnsFakeIpBypass"]` & `mihomo_cfg.extra["dns"]["nameserver-policy"]`)
    let mut legacy_app = AppConfig {
        control_dns: false,
        use_nameserver_policy: true,
        ..Default::default()
    };
    legacy_app.extra.insert(
        "dnsFakeIpBypass".to_string(),
        Value::Sequence(vec![
            Value::String("+.legacy.example".to_string()),
            Value::String("*".to_string()),
        ]),
    );
    let mut legacy_mihomo = ControledMihomoConfig::default();
    legacy_mihomo.extra.insert(
        "dns".to_string(),
        serde_yaml_ng::from_str("nameserver-policy:\n  '+.legacy.example': '172.16.0.1'\n")
            .unwrap(),
    );
    let out_legacy = factory::compile_runtime_config(
        data_dir,
        &legacy_app,
        &legacy_mihomo,
        &profile_cfg,
        &override_cfg,
    )
    .expect("compile legacy fallback");
    let doc_legacy: Value =
        serde_yaml_ng::from_str(&fs::read_to_string(&out_legacy).unwrap()).unwrap();
    let legacy_filter: Vec<&str> = doc_legacy["dns"]["fake-ip-filter"]
        .as_sequence()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(
        legacy_filter,
        vec!["*.lan", "+.corp.local", "+.legacy.example"]
    );
    assert_eq!(
        doc_legacy["dns"]["nameserver-policy"]["+.legacy.example"],
        Value::from("172.16.0.1")
    );
    assert_eq!(
        doc_legacy["dns"]["nameserver-policy"]["+.ts.net"],
        Value::from("100.100.100.100")
    );
}

#[test]
fn additive_dns_merge_respects_whitelist_mode_disabled_dns_and_control_dns_true() {
    let tmp = TempTestDir::new("additive-dns-guards");
    let data_dir = tmp.path();
    dirs::ensure_data_subdirs(data_dir).expect("ensure subdirs");

    let whitelist_profile = r#"
proxies:
  - { name: "NodeA", type: ss, server: "192.0.2.1", port: 443, cipher: aes-128-gcm, password: "p" }
proxy-groups:
  - { name: "Proxy", type: select, proxies: ["NodeA", "DIRECT"] }
dns:
  enable: true
  enhanced-mode: fake-ip
  fake-ip-filter-mode: whitelist
  fake-ip-filter:
    - "+.allowed.example"
  nameserver:
    - 8.8.8.8
rules:
  - MATCH,Proxy
"#;
    let disabled_dns_profile = r#"
proxies:
  - { name: "NodeA", type: ss, server: "192.0.2.1", port: 443, cipher: aes-128-gcm, password: "p" }
proxy-groups:
  - { name: "Proxy", type: select, proxies: ["NodeA", "DIRECT"] }
dns:
  enable: false
  nameserver:
    - 8.8.8.8
rules:
  - MATCH,Proxy
"#;
    fs::write(data_dir.join("profiles").join("wl.yaml"), whitelist_profile).unwrap();
    fs::write(
        data_dir.join("profiles").join("nodns.yaml"),
        disabled_dns_profile,
    )
    .unwrap();

    let override_cfg = OverrideConfig::default();
    let mut mihomo_cfg = ControledMihomoConfig::default();
    mihomo_cfg.tun.enable = true;
    mihomo_cfg.tun.dns_hijack = vec!["any:53".to_string()];
    let mut controlled_dns = cp_types::MihomoDnsConfig::default();
    controlled_dns
        .fake_ip_filter
        .push("+.CORP.LOCAL".to_string());
    controlled_dns
        .nameserver_policy
        .insert("+.corp.local".to_string(), vec!["172.16.0.1".to_string()]);
    mihomo_cfg.dns = Some(controlled_dns);

    // 1. `fake-ip-filter-mode: whitelist` must NOT receive additive bypass entries
    let app_wl = AppConfig {
        control_dns: false,
        use_nameserver_policy: true,
        dns_fake_ip_bypass: vec!["+.corp.local".to_string(), "+.intranet.example".to_string()],
        ..Default::default()
    };
    let out_wl = factory::compile_runtime_config(
        data_dir,
        &app_wl,
        &mihomo_cfg,
        &ProfileConfig {
            current: Some("wl".to_string()),
            ..Default::default()
        },
        &override_cfg,
    )
    .unwrap();
    let doc_wl: Value = serde_yaml_ng::from_str(&fs::read_to_string(&out_wl).unwrap()).unwrap();
    let wl_filter: Vec<&str> = doc_wl["dns"]["fake-ip-filter"]
        .as_sequence()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(wl_filter, vec!["+.allowed.example"]);

    // 2. Disabled profile DNS with `control_dns == false` must NOT enable DNS or keep dns-hijack
    let out_nodns = factory::compile_runtime_config(
        data_dir,
        &app_wl,
        &mihomo_cfg,
        &ProfileConfig {
            current: Some("nodns".to_string()),
            ..Default::default()
        },
        &override_cfg,
    )
    .unwrap();
    let doc_nodns: Value =
        serde_yaml_ng::from_str(&fs::read_to_string(&out_nodns).unwrap()).unwrap();
    assert_eq!(doc_nodns["dns"]["enable"], Value::Bool(false));
    assert!(doc_nodns["dns"]
        .as_mapping()
        .unwrap()
        .get("fake-ip-filter")
        .is_none());
    assert!(doc_nodns["dns"]
        .as_mapping()
        .unwrap()
        .get("nameserver-policy")
        .is_none());
    assert_eq!(doc_nodns["tun"]["dns-hijack"], Value::Sequence(Vec::new()));

    // 3. `control_dns == true` ALSO merges `dns_fake_ip_bypass` into controlled `fake-ip-filter`
    let app_ctrl = AppConfig {
        control_dns: true,
        use_nameserver_policy: false,
        dns_fake_ip_bypass: vec![
            "+.corp.local".to_string(),
            "+.intranet.example".to_string(),
            "*".to_string(),
        ],
        ..Default::default()
    };
    let out_ctrl = factory::compile_runtime_config(
        data_dir,
        &app_ctrl,
        &mihomo_cfg,
        &ProfileConfig {
            current: Some("nodns".to_string()),
            ..Default::default()
        },
        &override_cfg,
    )
    .unwrap();
    let doc_ctrl: Value = serde_yaml_ng::from_str(&fs::read_to_string(&out_ctrl).unwrap()).unwrap();
    let ctrl_filter: Vec<&str> = doc_ctrl["dns"]["fake-ip-filter"]
        .as_sequence()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(ctrl_filter.contains(&"+.CORP.LOCAL"));
    assert_eq!(
        ctrl_filter
            .iter()
            .filter(|s| s.eq_ignore_ascii_case("+.corp.local"))
            .count(),
        1,
        "case-insensitive dedup must avoid duplicate +.corp.local"
    );
    assert!(ctrl_filter.contains(&"+.intranet.example"));
    assert!(!ctrl_filter.contains(&"*"));
}

#[tokio::test]
async fn controller_set_tcp_concurrent_and_additive_dns_disabled_profile_warning() {
    use cp_types::{CoreCommand, MihomoDnsConfig, MihomoSnifferConfig, ToastLevel};
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use std::time::Duration;

    let tmp = TempTestDir::new("ctrl-tcp-concurrent-dns-warn");
    let data_dir = tmp.path();
    dirs::ensure_data_subdirs(data_dir).expect("ensure subdirs");

    let mut seed_app = AppConfig {
        core: CoreVariant::Mihomo,
        ..AppConfig::default()
    };
    seed_app.extra.insert(
        "dnsFakeIpBypass".to_string(),
        Value::Sequence(vec![Value::String("+.stale.example".to_string())]),
    );
    dirs::save_app_config(data_dir, &seed_app).expect("save seed app");

    let mut seed_mihomo = ControledMihomoConfig {
        tcp_concurrent: true,
        ..Default::default()
    };
    seed_mihomo
        .extra
        .insert("tcp-concurrent".to_string(), Value::Bool(true));
    dirs::save_mihomo_config(data_dir, &seed_mihomo).expect("save seed mihomo");

    let handle = crate::start_core_runtime(
        crate::CoreInitOptions {
            display_version: "2.0.5.12".to_string(),
            upstream_version: "2.0.5".to_string(),
            release_repo: "nix18/clash-macaron".to_string(),
            force_portable: false,
            startup_instant: std::time::Instant::now(),
            data_dir_override: Some(data_dir.to_path_buf()),
            allow_external_attach: false,
            ui_hibernating: Arc::new(AtomicBool::new(false)),
        },
        Arc::new(|| {}),
    )
    .await
    .expect("start core runtime");

    // 1. Toggle `tcp-concurrent` to false -> persists to mihomo.yaml and compiles into work/config.yaml
    handle
        .cmd_tx
        .send(CoreCommand::SetTcpConcurrent(false))
        .unwrap();
    for _ in 0..80 {
        if !handle.snapshot.read().mihomo_config.tcp_concurrent {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let persisted_mihomo = dirs::load_or_init_mihomo_config(data_dir).unwrap();
    assert!(!persisted_mihomo.tcp_concurrent);
    assert!(!persisted_mihomo.extra.contains_key("tcp-concurrent"));
    let compiled_false: Value =
        serde_yaml_ng::from_str(&fs::read_to_string(dirs::work_config_path(data_dir)).unwrap())
            .unwrap();
    assert_eq!(compiled_false["tcp-concurrent"], Value::Bool(false));

    // Toggle back to true
    handle
        .cmd_tx
        .send(CoreCommand::SetTcpConcurrent(true))
        .unwrap();
    for _ in 0..80 {
        if handle.snapshot.read().mihomo_config.tcp_concurrent {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let compiled_true: Value =
        serde_yaml_ng::from_str(&fs::read_to_string(dirs::work_config_path(data_dir)).unwrap())
            .unwrap();
    assert_eq!(compiled_true["tcp-concurrent"], Value::Bool(true));

    // 2. Clash RS compile strips `tcp-concurrent` and rewrites `enhanced-mode: redir-host` -> `normal`
    let clash_rs_app = AppConfig {
        core: CoreVariant::ClashRs,
        control_dns: true,
        ..Default::default()
    };
    let mut clash_rs_mihomo = ControledMihomoConfig {
        tcp_concurrent: true,
        dns: Some(MihomoDnsConfig {
            enable: true,
            enhanced_mode: "redir-host".to_string(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let rs_out = factory::compile_runtime_config(
        data_dir,
        &clash_rs_app,
        &clash_rs_mihomo,
        &ProfileConfig::default(),
        &OverrideConfig::default(),
    )
    .unwrap();
    let rs_doc: Value = serde_yaml_ng::from_str(&fs::read_to_string(&rs_out).unwrap()).unwrap();
    assert!(rs_doc.as_mapping().unwrap().get("tcp-concurrent").is_none());
    assert_eq!(rs_doc["dns"]["enhanced-mode"], Value::from("normal"));

    clash_rs_mihomo.dns = Some(MihomoDnsConfig {
        enable: true,
        enhanced_mode: "fake-ip".to_string(),
        ..Default::default()
    });
    let rs_out2 = factory::compile_runtime_config(
        data_dir,
        &clash_rs_app,
        &clash_rs_mihomo,
        &ProfileConfig::default(),
        &OverrideConfig::default(),
    )
    .unwrap();
    let rs_doc2: Value = serde_yaml_ng::from_str(&fs::read_to_string(&rs_out2).unwrap()).unwrap();
    assert_eq!(rs_doc2["dns"]["enhanced-mode"], Value::from("fake-ip"));

    // 3. `UpdateDnsSnifferSettings` with `!control_dns` + additive bypass on a profile with DNS disabled
    //    must clean & persist `dns_fake_ip_bypass` and emit an accurate Warning toast.
    handle
        .cmd_tx
        .send(CoreCommand::UpdateDnsSnifferSettings {
            control_dns: false,
            use_nameserver_policy: true,
            dns_fake_ip_bypass: vec![
                " +.corp.local ".to_string(),
                "+.CORP.LOCAL".to_string(),
                " '*' ".to_string(),
                "  ".to_string(),
                "+.intranet.example".to_string(),
            ],
            dns: Box::new(MihomoDnsConfig::default()),
            control_sniff: true,
            sniffer: MihomoSnifferConfig::default(),
        })
        .unwrap();

    for _ in 0..80 {
        if handle
            .snapshot
            .read()
            .toasts
            .iter()
            .any(|t| t.level == ToastLevel::Warning && t.text.contains("覆写订阅主 DNS (高级)"))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(handle.snapshot.read().toasts.iter().any(|t| {
        t.level == ToastLevel::Warning && t.text.contains("覆写订阅主 DNS (高级)")
    }));
    let persisted_app = dirs::load_or_init_app_config(data_dir).unwrap();
    assert_eq!(
        persisted_app.dns_fake_ip_bypass,
        vec!["+.corp.local".to_string(), "+.intranet.example".to_string()]
    );
    assert!(!persisted_app.extra.contains_key("dnsFakeIpBypass"));

    // 4. `fake-ip-filter-mode: rule` must NOT receive raw domain entries, and case-insensitive
    //    `nameserver-policy` keys must replace subscription collisions cleanly without duplicates.
    let rule_mode_profile = r#"
dns:
  enable: true
  enhanced-mode: fake-ip
  fake-ip-filter-mode: rule
  fake-ip-filter:
    - DOMAIN-SUFFIX,lan,real-ip
    - MATCH,fake-ip
  nameserver:
    - https://dns.alidns.com/dns-query
  nameserver-policy:
    "+.Corp.Local": "192.0.2.53"
proxies: []
proxy-groups:
  - name: PROXY
    type: select
    proxies: [DIRECT]
rules:
  - MATCH,DIRECT
"#;
    fs::write(
        dirs::profile_file_path(data_dir, "rule_mode"),
        rule_mode_profile,
    )
    .unwrap();
    let rule_profile_cfg = ProfileConfig {
        current: Some("rule_mode".to_string()),
        ..Default::default()
    };
    let mut rule_mihomo = ControledMihomoConfig::default();
    let mut rule_dns = MihomoDnsConfig::default();
    rule_dns
        .nameserver_policy
        .insert("+.corp.local".to_string(), vec!["172.16.0.1".to_string()]);
    rule_mihomo.dns = Some(rule_dns);
    let rule_app = AppConfig {
        control_dns: false,
        use_nameserver_policy: true,
        dns_fake_ip_bypass: vec!["+.corp.local".to_string(), "'*'".to_string()],
        ..Default::default()
    };
    let rule_out = factory::compile_runtime_config(
        data_dir,
        &rule_app,
        &rule_mihomo,
        &rule_profile_cfg,
        &OverrideConfig::default(),
    )
    .unwrap();
    let rule_doc: Value = serde_yaml_ng::from_str(&fs::read_to_string(&rule_out).unwrap()).unwrap();
    let rule_filters: Vec<&str> = rule_doc["dns"]["fake-ip-filter"]
        .as_sequence()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(
        rule_filters,
        vec!["DOMAIN-SUFFIX,lan,real-ip", "MATCH,fake-ip"]
    );
    let rule_policy_map = rule_doc["dns"]["nameserver-policy"].as_mapping().unwrap();
    assert_eq!(rule_policy_map.len(), 1);
    assert_eq!(rule_policy_map["+.corp.local"], Value::from("172.16.0.1"));

    // 5. `use_nameserver_policy == false` with `control_dns == false` skips policy merge while still merging bypass
    let bypass_only_app = AppConfig {
        control_dns: false,
        use_nameserver_policy: false,
        dns_fake_ip_bypass: vec!["+.intranet.example".to_string()],
        ..Default::default()
    };
    let mut bl_profile_path_doc = rule_mode_profile.replace(
        "fake-ip-filter-mode: rule",
        "fake-ip-filter-mode: blacklist",
    );
    bl_profile_path_doc = bl_profile_path_doc.replace("DOMAIN-SUFFIX,lan,real-ip", "'*.lan'");
    fs::write(
        dirs::profile_file_path(data_dir, "bl_mode"),
        &bl_profile_path_doc,
    )
    .unwrap();
    let bl_profile_cfg = ProfileConfig {
        current: Some("bl_mode".to_string()),
        ..Default::default()
    };
    let bl_out = factory::compile_runtime_config(
        data_dir,
        &bypass_only_app,
        &rule_mihomo,
        &bl_profile_cfg,
        &OverrideConfig::default(),
    )
    .unwrap();
    let bl_doc: Value = serde_yaml_ng::from_str(&fs::read_to_string(&bl_out).unwrap()).unwrap();
    let bl_filters: Vec<&str> = bl_doc["dns"]["fake-ip-filter"]
        .as_sequence()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(bl_filters.contains(&"+.intranet.example"));
    assert_eq!(
        bl_doc["dns"]["nameserver-policy"]["+.Corp.Local"],
        Value::from("192.0.2.53")
    );
    assert!(bl_doc["dns"]["nameserver-policy"]
        .as_mapping()
        .unwrap()
        .get("+.corp.local")
        .is_none());

    let _ = handle.cmd_tx.send(CoreCommand::Shutdown);
    let mut done_rx = handle.shutdown_done_rx.clone();
    let _ = tokio::time::timeout(Duration::from_secs(3), done_rx.wait_for(|d| *d)).await;
}

#[tokio::test]
async fn controller_scoped_version_check_and_clash_rs_source_clears_tags_and_status() {
    use cp_types::{ClashRsRepoSource, CoreCommand};
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use std::time::Duration;

    let tmp = TempTestDir::new("ctrl-scoped-check-clash-rs-src");
    let data_dir = tmp.path();
    dirs::ensure_data_subdirs(data_dir).expect("ensure subdirs");

    let clash_rs_bin = dirs::cores_dir(data_dir).join(if cfg!(windows) {
        "clash-rs.exe"
    } else {
        "clash-rs"
    });
    fs::write(&clash_rs_bin, b"dummy-clash-rs").unwrap();

    let seed_app = AppConfig {
        core: CoreVariant::Mihomo,
        clash_rs_source: ClashRsRepoSource::Fork,
        clash_rs_pinned_version: Some("v0.13.0.3".to_string()),
        last_launched_app_version: None,
        ..Default::default()
    };
    dirs::save_app_config(data_dir, &seed_app).expect("save seed app config");

    let handle = crate::start_core_runtime(
        crate::CoreInitOptions {
            display_version: "2.0.6.4".to_string(),
            upstream_version: "2.0.6".to_string(),
            release_repo: "nix18/clash-macaron".to_string(),
            force_portable: false,
            startup_instant: std::time::Instant::now(),
            data_dir_override: Some(data_dir.to_path_buf()),
            allow_external_attach: false,
            ui_hibernating: Arc::new(AtomicBool::new(false)),
        },
        Arc::new(|| {}),
    )
    .await
    .expect("start core runtime");

    // 1. Initial snapshot exposes persisted `clash_rs_pinned_version` when Clash RS is installed,
    //    and startup persists `last_launched_app_version`.
    {
        let snap = handle.snapshot.read();
        assert!(snap.core_update.clash_rs_installed);
        assert_eq!(
            snap.core_update.clash_rs_pinned_version.as_deref(),
            Some("v0.13.0.3")
        );
    }
    for _ in 0..100 {
        if handle
            .snapshot
            .read()
            .app_config
            .last_launched_app_version
            .as_deref()
            == Some("2.0.6.4")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        handle
            .snapshot
            .read()
            .app_config
            .last_launched_app_version
            .as_deref(),
        Some("2.0.6.4")
    );
    assert_eq!(
        dirs::load_or_init_app_config(data_dir)
            .expect("reload app config")
            .last_launched_app_version
            .as_deref(),
        Some("2.0.6.4")
    );

    // 2. Switching Clash RS source must clear cached tags, tags_source, loading flag, and status_channel
    {
        let mut snap = handle.snapshot.write();
        snap.core_update.clash_rs_available_tags =
            vec!["v0.13.0.4".to_string(), "v0.13.0.3".to_string()];
        snap.core_update.clash_rs_tags_source = Some(ClashRsRepoSource::Fork);
        snap.core_update.clash_rs_tags_loading = true;
        snap.core_update.latest_clash_rs = Some("v0.13.0.4".to_string());
        snap.core_update.status_channel = Some(CoreVariant::ClashRs);
        snap.core_update.status_message = Some("stale clash-rs status".to_string());
        snap.core_update.last_error = Some("stale clash-rs error".to_string());
    }
    handle
        .cmd_tx
        .send(CoreCommand::SetClashRsSource(ClashRsRepoSource::Official))
        .unwrap();
    for _ in 0..200 {
        if handle.snapshot.read().app_config.clash_rs_source == ClashRsRepoSource::Official {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    {
        let snap = handle.snapshot.read();
        assert_eq!(snap.app_config.clash_rs_source, ClashRsRepoSource::Official);
        assert!(snap.core_update.clash_rs_available_tags.is_empty());
        assert_eq!(snap.core_update.clash_rs_tags_source, None);
        assert!(!snap.core_update.clash_rs_tags_loading);
        assert_eq!(snap.core_update.status_channel, None);
        assert_eq!(snap.core_update.status_message, None);
        assert_eq!(snap.core_update.last_error, None);
    }

    // 2b. Mismatched `FetchClashRsTags { source: Fork }` while Official is active must be ignored
    //     without wedging `clash_rs_tags_loading = true`.
    handle
        .cmd_tx
        .send(CoreCommand::FetchClashRsTags {
            source: ClashRsRepoSource::Fork,
        })
        .unwrap();
    // 3. `CheckCoreVersionFor(MihomoSpecific)` scopes `status_channel` to `CoreVariant::Mihomo`
    handle
        .cmd_tx
        .send(CoreCommand::CheckCoreVersionFor(
            CoreVariant::MihomoSpecific,
        ))
        .unwrap();
    for _ in 0..150 {
        if handle.snapshot.read().core_update.status_channel == Some(CoreVariant::Mihomo) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    {
        let snap = handle.snapshot.read();
        assert!(!snap.core_update.clash_rs_tags_loading);
        assert_eq!(snap.core_update.status_channel, Some(CoreVariant::Mihomo));
        if let Some(msg) = snap.core_update.status_message.as_deref() {
            assert!(
                msg.contains("Mihomo Stable"),
                "expected channel-scoped Mihomo Stable status message, got: {msg}"
            );
        }
    }

    let _ = handle.cmd_tx.send(CoreCommand::Shutdown);
    let mut done_rx = handle.shutdown_done_rx.clone();
    let _ = tokio::time::timeout(Duration::from_secs(3), done_rx.wait_for(|d| *d)).await;
}

#[tokio::test]
async fn unified_proxy_and_provider_fetch_skips_or_deduplicates_providers_endpoint() {
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;

    let proxies_hits = Arc::new(AtomicUsize::new(0));
    let providers_hits = Arc::new(AtomicUsize::new(0));
    let p_hits = Arc::clone(&proxies_hits);
    let prov_hits = Arc::clone(&providers_hits);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let p_hits = Arc::clone(&p_hits);
            let prov_hits = Arc::clone(&prov_hits);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                let body = if first.starts_with("GET /providers/proxies ") {
                    prov_hits.fetch_add(1, Ordering::SeqCst);
                    r#"{"providers":{
                        "default":{"name":"default","vehicleType":"Compatible","proxies":[{"name":"HK-1","type":"AnyTLS","alive":true,"udp":true}]},
                        "Proxy":{"name":"Proxy","vehicleType":"Compatible","proxies":[{"name":"HK-1","type":"AnyTLS","alive":true,"udp":true}]},
                        "AirportA":{"name":"AirportA","vehicleType":"HTTP","updatedAt":"2026-12-23T08:00:00Z","subscriptionInfo":{"Upload":10,"Download":20,"Total":100,"Expire":1900000000},"proxies":[{"name":"HK-1","type":"AnyTLS","alive":true,"udp":true},{"name":"SG-Backfill","type":"AnyTLS","alive":true,"udp":true}]}
                    }}"#
                } else if first.starts_with("GET /proxies ") {
                    p_hits.fetch_add(1, Ordering::SeqCst);
                    r#"{"proxies":{
                        "Proxy":{"name":"Proxy","type":"Selector","now":"HK-1","all":["HK-1","SG-Backfill"],"alive":true},
                        "HK-1":{"name":"HK-1","type":"AnyTLS","alive":true,"udp":true,"history":[{"delay":48}]}
                    }}"#
                } else {
                    "{}"
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let client = ipc::MihomoClient::new(ipc::IpcEndpoint::Http {
        base_url: format!("http://{addr}"),
        secret: None,
    });

    // 1. `fetch_providers = false` must NOT touch `/providers/proxies` at all
    let (groups_res, provs_res) = client
        .get_proxies_and_providers_with_context(OutboundMode::Rule, &["Proxy".to_string()], false)
        .await;
    let groups = groups_res.unwrap();
    let provs = provs_res.unwrap();
    assert_eq!(proxies_hits.load(Ordering::SeqCst), 1);
    assert_eq!(providers_hits.load(Ordering::SeqCst), 0);
    assert!(provs.is_empty());
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].all[0].name, "HK-1");
    assert_eq!(groups[0].all[0].delay_ms, Some(48));

    // 2. `fetch_providers = true` hits `/providers/proxies` ONCE and hydrates both groups and providers
    let (groups_res, provs_res) = client
        .get_proxies_and_providers_with_context(OutboundMode::Rule, &["Proxy".to_string()], true)
        .await;
    let groups = groups_res.unwrap();
    let provs = provs_res.unwrap();
    assert_eq!(proxies_hits.load(Ordering::SeqCst), 2);
    assert_eq!(providers_hits.load(Ordering::SeqCst), 1);
    assert_eq!(provs.len(), 1);
    assert_eq!(provs[0].name, "AirportA");
    assert_eq!(provs[0].node_count, 2);
    assert_eq!(provs[0].sub_info.as_ref().unwrap().total, 100);
    assert_eq!(groups[0].all[0].provider_name.as_deref(), Some("AirportA"));
    assert_eq!(groups[0].all[1].name, "SG-Backfill");
    assert_eq!(groups[0].all[1].provider_name.as_deref(), Some("AirportA"));

    // 3. Direct mode + `fetch_providers = true` fetches `/providers/proxies` once and skips `/proxies`
    let (groups_res, provs_res) = client
        .get_proxies_and_providers_with_context(OutboundMode::Direct, &["Proxy".to_string()], true)
        .await;
    assert!(groups_res.unwrap().is_empty());
    assert_eq!(provs_res.unwrap().len(), 1);
    assert_eq!(proxies_hits.load(Ordering::SeqCst), 2);
    assert_eq!(providers_hits.load(Ordering::SeqCst), 2);

    // 4. `get_proxies_with_context` in Direct mode short-circuits with zero network calls
    let direct_groups = client
        .get_proxies_with_context(OutboundMode::Direct, &["Proxy".to_string()])
        .await
        .unwrap();
    assert!(direct_groups.is_empty());
    assert_eq!(proxies_hits.load(Ordering::SeqCst), 2);
    assert_eq!(providers_hits.load(Ordering::SeqCst), 2);

    server.abort();
}

#[tokio::test]
async fn proxy_providers_parser_and_unified_fetch_tolerate_nulls_and_provider_errors() {
    // 1. Go/Mihomo nil slices & maps (`null`) and lossy primitive types
    assert!(ipc::parse_proxy_providers_bytes(b"null")
        .unwrap()
        .is_empty());
    assert!(ipc::parse_proxy_providers_bytes(br#"{"providers":null}"#)
        .unwrap()
        .is_empty());
    assert!(ipc::parse_proxy_providers_bytes(br#"{"providers":[]}"#)
        .unwrap()
        .is_empty());

    let quirky = br#"{"providers":{
        "default":{"name":"default","vehicleType":"Compatible","proxies":null},
        "EmptyNull":null,
        "AirportNull":{"name":42,"vehicleType":"HTTP","updatedAt":12345,"proxies":null,"subscriptionInfo":"not-an-object"}
    }}"#;
    let parsed = ipc::parse_proxy_providers_bytes(quirky).unwrap();
    assert_eq!(parsed.len(), 2);
    let airport = parsed.iter().find(|p| p.name == "42").unwrap();
    assert_eq!(airport.node_count, 0);
    assert_eq!(airport.updated_at, "12345");
    assert!(airport.sub_info.is_none());

    // 2. `/providers/proxies` HTTP 500 still allows `/proxies` groups to hydrate
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        for _ in 0..4 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                let resp = if first.starts_with("GET /providers/proxies ") {
                    "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 4\r\nConnection: close\r\n\r\nfail"
                        .to_string()
                } else {
                    let body = r#"{"proxies":{"Proxy":{"name":"Proxy","type":"Selector","now":"HK-1","all":["HK-1"],"alive":true},"HK-1":{"name":"HK-1","type":"AnyTLS","alive":true,"udp":true,"history":null}}}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                };
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });
    let client = ipc::MihomoClient::new(ipc::IpcEndpoint::Http {
        base_url: format!("http://{addr}"),
        secret: None,
    });
    let (groups_res, provs_res) = client
        .get_proxies_and_providers_with_context(OutboundMode::Rule, &["Proxy".to_string()], true)
        .await;
    assert!(provs_res.is_err());
    let groups = groups_res.unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].all[0].name, "HK-1");
    srv.abort();
}

#[test]
fn work_config_proxy_context_detects_external_proxy_providers_and_fails_safe() {
    let tmp = TempTestDir::new("work_cfg_proxy_ctx");
    dirs::ensure_data_subdirs(tmp.path()).unwrap();

    // Missing file fails safe to `has_external_proxy_providers = true`
    let (groups, has_provs) = controller::configured_work_config_proxy_context(tmp.path());
    assert!(groups.is_empty());
    assert!(has_provs);

    let work_cfg = dirs::work_config_path(tmp.path());

    // Corrupt YAML fails safe to `true`
    fs::write(&work_cfg, "proxy-groups: [unclosed").unwrap();
    assert!(controller::configured_work_config_proxy_context(tmp.path()).1);

    // Non-mapping root (empty or sequence) fails safe to `true`
    fs::write(&work_cfg, "- not-a-mapping\n").unwrap();
    assert!(controller::configured_work_config_proxy_context(tmp.path()).1);

    // No `proxy-providers` section -> `false`
    fs::write(
        &work_cfg,
        "proxy-groups:\n  - name: MESL\n    type: select\n    proxies: [DIRECT]\n",
    )
    .unwrap();
    let (groups, has_provs) = controller::configured_work_config_proxy_context(tmp.path());
    assert_eq!(groups, vec!["MESL".to_string()]);
    assert!(!has_provs);

    // `proxy-providers: null` -> `false`
    fs::write(
        &work_cfg,
        "proxy-providers: null\nproxy-groups:\n  - name: MESL\n    type: select\n    proxies: [DIRECT]\n",
    )
    .unwrap();
    assert!(!controller::configured_work_config_proxy_context(tmp.path()).1);

    // Empty `proxy-providers: {}` -> `false`
    fs::write(
        &work_cfg,
        "proxy-providers: {}\nproxy-groups:\n  - name: MESL\n    type: select\n    proxies: [DIRECT]\n",
    )
    .unwrap();
    let (_, has_provs) = controller::configured_work_config_proxy_context(tmp.path());
    assert!(!has_provs);

    // Non-empty `proxy-providers` -> `true`
    fs::write(
        &work_cfg,
        "proxy-providers:\n  AirportA:\n    type: http\n    url: https://example.com/sub\nproxy-groups:\n  - name: MESL\n    type: select\n    proxies: [DIRECT]\n",
    )
    .unwrap();
    let (groups, has_provs) = controller::configured_work_config_proxy_context(tmp.path());
    assert_eq!(groups, vec!["MESL".to_string()]);
    assert!(has_provs);
}

#[test]
fn darwin_primary_default_route_parser_handles_v4_v6_scoped_and_split_routes() {
    const RTM_VERSION: u8 = 5;
    const RTM_GET: u8 = 4;
    const RTF_UP: i32 = 0x1;
    const RTF_GATEWAY: i32 = 0x2;
    const RTF_HOST: i32 = 0x4;
    const RTF_REJECT: i32 = 0x8;
    const RTF_BLACKHOLE: i32 = 0x1000;
    const RTF_IFSCOPE: i32 = 0x100_0000;
    const RTF_CONDEMNED: i32 = 0x200_0000;
    const RTF_DEAD: i32 = 0x2000_0000;

    fn make_rt_msg(index: u16, flags: i32, dst: &[u8], mask: &[u8]) -> Vec<u8> {
        let mut msg = vec![0u8; 92];
        msg[2] = RTM_VERSION;
        msg[3] = RTM_GET;
        msg[4..6].copy_from_slice(&index.to_ne_bytes());
        msg[8..12].copy_from_slice(&flags.to_ne_bytes());
        msg[12..16].copy_from_slice(&0x7i32.to_ne_bytes()); // DST | GATEWAY | NETMASK
        msg.extend_from_slice(dst);
        msg.resize(msg.len().next_multiple_of(4), 0);
        // Gateway sockaddr (192.168.1.1)
        let gw: [u8; 16] = [16, 2, 0, 0, 192, 168, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0];
        msg.extend_from_slice(&gw);
        msg.extend_from_slice(mask);
        msg.resize(msg.len().next_multiple_of(4), 0);
        let len = msg.len() as u16;
        msg[..2].copy_from_slice(&len.to_ne_bytes());
        msg
    }

    let default_v4: [u8; 16] = [16, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let shortened_v4: [u8; 4] = [4, 2, 0, 0];
    let host_v4: [u8; 16] = [16, 2, 0, 0, 192, 168, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0];
    let shortened_v6: [u8; 8] = [8, 30, 0, 0, 0, 0, 0, 0]; // Darwin shortened AF_INET6
    let zero_mask: [u8; 4] = [0, 0, 0, 0];
    let half_v4_mask: [u8; 8] = [5, 2, 0, 0, 0x80, 0, 0, 0]; // 0.0.0.0/1 installed by utun

    let mut dump = Vec::new();
    // 1. Scoped, non-up, reject, blackhole, condemned, dead, split /1, and host routes -> ignored
    dump.extend_from_slice(&make_rt_msg(
        4,
        RTF_UP | RTF_GATEWAY | RTF_IFSCOPE,
        &default_v4,
        &zero_mask,
    ));
    dump.extend_from_slice(&make_rt_msg(5, RTF_GATEWAY, &default_v4, &zero_mask));
    dump.extend_from_slice(&make_rt_msg(
        11,
        RTF_UP | RTF_REJECT,
        &default_v4,
        &zero_mask,
    ));
    dump.extend_from_slice(&make_rt_msg(
        12,
        RTF_UP | RTF_BLACKHOLE,
        &default_v4,
        &zero_mask,
    ));
    dump.extend_from_slice(&make_rt_msg(
        13,
        RTF_UP | RTF_CONDEMNED,
        &default_v4,
        &zero_mask,
    ));
    dump.extend_from_slice(&make_rt_msg(14, RTF_UP | RTF_DEAD, &default_v4, &zero_mask));
    dump.extend_from_slice(&make_rt_msg(
        9,
        RTF_UP | RTF_GATEWAY,
        &default_v4,
        &half_v4_mask,
    ));
    dump.extend_from_slice(&make_rt_msg(6, RTF_UP | RTF_HOST, &host_v4, &zero_mask));
    // 2. Truncated sockaddr (`sa_len = 16` with only 2 bytes left) -> must be rejected
    let mut truncated_dst = vec![0u8; 92];
    truncated_dst[2] = RTM_VERSION;
    truncated_dst[3] = RTM_GET;
    truncated_dst[4..6].copy_from_slice(&15u16.to_ne_bytes());
    truncated_dst[8..12].copy_from_slice(&(RTF_UP | RTF_GATEWAY).to_ne_bytes());
    truncated_dst[12..16].copy_from_slice(&0x5i32.to_ne_bytes()); // DST | NETMASK
    truncated_dst.extend_from_slice(&[16, 2]);
    let tlen = truncated_dst.len() as u16;
    truncated_dst[..2].copy_from_slice(&tlen.to_ne_bytes());
    dump.extend_from_slice(&truncated_dst);
    // 3. Truncated `RTA_NETMASK` (`sa_len = 8` with only 2 bytes left) -> must be rejected
    let mut truncated_mask = vec![0u8; 92];
    truncated_mask[2] = RTM_VERSION;
    truncated_mask[3] = RTM_GET;
    truncated_mask[4..6].copy_from_slice(&16u16.to_ne_bytes());
    truncated_mask[8..12].copy_from_slice(&(RTF_UP | RTF_GATEWAY).to_ne_bytes());
    truncated_mask[12..16].copy_from_slice(&0x5i32.to_ne_bytes()); // DST | NETMASK
    truncated_mask.extend_from_slice(&shortened_v4);
    truncated_mask.extend_from_slice(&[8, 2]);
    let mlen = truncated_mask.len() as u16;
    truncated_mask[..2].copy_from_slice(&mlen.to_ne_bytes());
    dump.extend_from_slice(&truncated_mask);
    // 4. Active unscoped IPv4 default route (shortened dst) on en0 (index 4) -> accepted
    dump.extend_from_slice(&make_rt_msg(
        4,
        RTF_UP | RTF_GATEWAY,
        &shortened_v4,
        &zero_mask,
    ));
    // 5. Active unscoped IPv6 default route (shortened dst) on en7 (index 7) -> accepted
    dump.extend_from_slice(&make_rt_msg(
        7,
        RTF_UP | RTF_GATEWAY,
        &shortened_v6,
        &zero_mask,
    ));

    let indices = platform::darwin_primary_default_route_indices(&dump);
    assert_eq!(indices, vec![4, 7]);

    assert!(platform::is_macos_physical_interface_name("en0"));
    assert!(platform::is_macos_physical_interface_name("en7"));
    assert!(!platform::is_macos_physical_interface_name("utun1989"));
    assert!(!platform::is_macos_physical_interface_name("lo0"));
    assert!(!platform::is_macos_physical_interface_name(""));
}

#[tokio::test]
async fn macos_boot_route_wait_handles_immediate_delayed_timeout_fail_open_and_shutdown() {
    use std::time::Duration;
    use tokio::sync::watch;

    // 1. Immediate ready -> returns true on first probe without sleeping
    let (tx, mut rx) = watch::channel(false);
    let mut calls = 0usize;
    let ready = controller::ControllerState::wait_for_macos_boot_default_route_with(
        || {
            calls += 1;
            Some(true)
        },
        Duration::from_millis(50),
        Duration::from_millis(200),
        Duration::from_millis(50),
        &mut rx,
    )
    .await;
    assert!(ready);
    assert_eq!(calls, 1);
    drop(tx);

    // 2. Fail-open (`None` from sysctl error) -> returns true immediately
    let (_tx, mut rx) = watch::channel(false);
    let mut calls = 0usize;
    let ready = controller::ControllerState::wait_for_macos_boot_default_route_with(
        || {
            calls += 1;
            None
        },
        Duration::from_millis(50),
        Duration::from_millis(200),
        Duration::from_millis(50),
        &mut rx,
    )
    .await;
    assert!(ready);
    assert_eq!(calls, 1);

    // 3. Delayed appearance -> waits until `Some(true)` then settles and returns true
    let (_tx, mut rx) = watch::channel(false);
    let mut calls = 0usize;
    let ready = controller::ControllerState::wait_for_macos_boot_default_route_with(
        || {
            calls += 1;
            Some(calls >= 3)
        },
        Duration::from_millis(10),
        Duration::from_millis(200),
        Duration::from_millis(10),
        &mut rx,
    )
    .await;
    assert!(ready);
    assert_eq!(calls, 3);

    // 4. Stays offline past max_wait -> returns false (caller starts core + arms recovery)
    let (_tx, mut rx) = watch::channel(false);
    let ready = controller::ControllerState::wait_for_macos_boot_default_route_with(
        || Some(false),
        Duration::from_millis(10),
        Duration::from_millis(35),
        Duration::from_millis(10),
        &mut rx,
    )
    .await;
    assert!(!ready);

    // 5. Cancelled by shutdown while waiting -> returns false immediately
    let (tx, mut rx) = watch::channel(false);
    let cancel_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(15)).await;
        tx.send_replace(true);
    });
    let ready = controller::ControllerState::wait_for_macos_boot_default_route_with(
        || Some(false),
        Duration::from_millis(100),
        Duration::from_secs(5),
        Duration::from_millis(10),
        &mut rx,
    )
    .await;
    assert!(!ready);
    cancel_task.await.unwrap();
}

#[test]
fn widget_snapshot_masks_tun_enabled_when_pending_authorization() {
    let mut snap = UiSnapshot {
        core_running: true,
        ..UiSnapshot::default()
    };
    snap.app_config.sys_proxy.enable = false;
    snap.mihomo_config.tun.enable = true;
    snap.metrics.is_elevated = false;
    snap.metrics.attached_external = false;

    let unauth_payload = crate::widget_bridge::build_widget_snapshot(&snap, 1_734_440_000_000);
    if cfg!(any(target_os = "macos", windows)) {
        assert!(!snap.effective_tun_active());
        assert!(!unauth_payload.tun_enabled);
        assert!(!unauth_payload.proxy_active);
    }

    snap.metrics.is_elevated = true;
    let auth_payload = crate::widget_bridge::build_widget_snapshot(&snap, 1_734_440_000_000);
    assert!(snap.effective_tun_active());
    assert!(auth_payload.tun_enabled);
    assert!(auth_payload.proxy_active);
}
