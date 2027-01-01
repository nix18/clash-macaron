use crate::dirs;
use crate::factory;
use crate::geoip;
use crate::ipc::{
    apply_connection_snapshot_with_tracker, push_log_entry_bounded,
    spawn_realtime_streams_with_hibernation_and_os_mem, ConnectionTracker, CoreUpgradeOutcome,
    MihomoClient, RealtimeStreamsGuard,
};
use crate::manager::CoreProcessManager;
use crate::platform;
use crate::profile;
use crate::updater;
use crate::widget_bridge;
use anyhow::{Context, Result};
pub use cp_types::{clash_rs_supports_custom_doh_path, clash_rs_supports_win_ipv4_only_tun_udp};
use cp_types::{
    AppConfig, AppLanguage, AppUpdateStatus, ClashRsRepoSource, ControledMihomoConfig, CoreCommand,
    CoreVariant, IpGeoInfo, IpProviderKind, LogEntry, LogLevel, MihomoDnsAnswer,
    NetworkLatencyTarget, OpenDirTarget, OutboundMode, OverrideConfig, OverrideItem, ProfileConfig,
    ProfileCustomRules, ProxyGroupView, ResourceMetrics, RoutePreviewOutcome, RoutePreviewQuery,
    RuleExtraInfo, RuleItem, SysProxyConfig, ToastLevel, ToastMessage, UiSnapshot,
    UpdateCheckInterval, WidgetAction,
};
use parking_lot::{Mutex, RwLock};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};

static NEXT_TOAST_ID: AtomicU64 = AtomicU64::new(1);
const MAX_ACTIVE_TOASTS: usize = 6;
const TOAST_TTL_MS: u64 = 6_000;
const DELAY_BATCH_MAX_ITEMS: usize = 6;
const DELAY_BATCH_FLUSH_MS: u64 = 40;
const WIDGET_SNAPSHOT_THROTTLE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
struct WidgetCriticalState {
    core_running: bool,
    proxy_active: bool,
    mode: String,
    active_proxy: Option<String>,
}

impl WidgetCriticalState {
    fn from_payload(payload: &widget_bridge::WidgetSnapshotPayload) -> Self {
        Self {
            core_running: payload.core_running,
            proxy_active: payload.proxy_active,
            mode: payload.mode.clone(),
            active_proxy: payload.active_proxy.clone(),
        }
    }
}

struct WidgetPublisherInner {
    data_dir: PathBuf,
    snapshot: Arc<RwLock<UiSnapshot>>,
    immediate_pending: AtomicBool,
    throttled_pending: AtomicBool,
    wakeup: tokio::sync::Notify,
    write_gate: tokio::sync::Mutex<()>,
}

/// Non-blocking, single-writer, throttled publisher for `<data_dir>/widget-snapshot.json`.
/// Critical state transitions flush immediately; 1Hz traffic/connection telemetry is throttled
/// to at least [`WIDGET_SNAPSHOT_THROTTLE`] (2s) intervals off the Tokio event loop.
#[derive(Clone)]
struct WidgetSnapshotPublisher {
    inner: Arc<WidgetPublisherInner>,
}

impl WidgetSnapshotPublisher {
    fn spawn(
        data_dir: PathBuf,
        snapshot: Arc<RwLock<UiSnapshot>>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> Self {
        let inner = Arc::new(WidgetPublisherInner {
            data_dir,
            snapshot,
            immediate_pending: AtomicBool::new(false),
            throttled_pending: AtomicBool::new(false),
            wakeup: tokio::sync::Notify::new(),
            write_gate: tokio::sync::Mutex::new(()),
        });

        let worker = Arc::clone(&inner);
        tokio::spawn(async move {
            let mut last_written_at: Option<Instant> = None;
            let mut last_critical: Option<WidgetCriticalState> = None;

            loop {
                let immediate = worker.immediate_pending.swap(false, Ordering::AcqRel);
                let throttled = worker.throttled_pending.swap(false, Ordering::AcqRel);

                if immediate || throttled {
                    let payload = {
                        let snap = worker.snapshot.read();
                        let now_ms = chrono::Utc::now().timestamp_millis();
                        widget_bridge::build_widget_snapshot(&snap, now_ms)
                    };
                    let critical = WidgetCriticalState::from_payload(&payload);
                    let critical_changed = last_critical.as_ref() != Some(&critical);
                    let throttle_elapsed =
                        last_written_at.is_none_or(|t| t.elapsed() >= WIDGET_SNAPSHOT_THROTTLE);

                    if immediate || critical_changed || throttle_elapsed {
                        let _write_guard = worker.write_gate.lock().await;
                        let dir = worker.data_dir.clone();
                        let res = tokio::task::spawn_blocking(move || {
                            widget_bridge::write_widget_snapshot(&dir, &payload)
                        })
                        .await;
                        match res {
                            Ok(Ok(())) => {
                                last_written_at = Some(Instant::now());
                                last_critical = Some(critical);
                            }
                            Ok(Err(err)) => {
                                tracing::debug!(
                                    error = %err,
                                    "failed to persist widget-snapshot.json"
                                );
                            }
                            Err(join_err) => {
                                tracing::debug!(
                                    error = %join_err,
                                    "widget-snapshot.json writer task aborted"
                                );
                            }
                        }
                        continue;
                    } else if let Some(last_at) = last_written_at {
                        let remaining = WIDGET_SNAPSHOT_THROTTLE.saturating_sub(last_at.elapsed());
                        tokio::select! {
                            biased;
                            changed = shutdown_rx.changed() => {
                                if changed.is_err() || *shutdown_rx.borrow() {
                                    break;
                                }
                            }
                            _ = worker.wakeup.notified() => {}
                            _ = tokio::time::sleep(remaining) => {
                                worker.throttled_pending.store(true, Ordering::Release);
                            }
                        }
                        continue;
                    }
                }

                if *shutdown_rx.borrow() {
                    break;
                }

                tokio::select! {
                    biased;
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    _ = worker.wakeup.notified() => {}
                }
            }
        });

        Self { inner }
    }

    fn notify_immediate(&self) {
        self.inner.immediate_pending.store(true, Ordering::Release);
        self.inner.wakeup.notify_one();
    }

    fn notify_throttled(&self) {
        self.inner.throttled_pending.store(true, Ordering::Release);
        self.inner.wakeup.notify_one();
    }

    async fn flush_final(&self) {
        let _write_guard = self.inner.write_gate.lock().await;
        let payload = {
            let snap = self.inner.snapshot.read();
            let now_ms = chrono::Utc::now().timestamp_millis();
            widget_bridge::build_widget_snapshot(&snap, now_ms)
        };
        let dir = self.inner.data_dir.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let _ = widget_bridge::write_widget_snapshot(&dir, &payload);
        })
        .await;
    }
}

macro_rules! abort_on_shutdown {
    ($rx:expr, $fut:expr) => {{
        let mut rx = $rx.clone();
        if *rx.borrow() {
            Err(anyhow::anyhow!("应用正在退出，已中止后台内核操作"))
        } else {
            tokio::select! {
                biased;
                _ = rx.wait_for(|&requested| requested) => {
                    Err(anyhow::anyhow!("应用正在退出，已中止后台内核操作"))
                }
                res = $fut => res,
            }
        }
    }};
}

/// Options passed by `cp-app` at process entry to initialize `cp-core`.
#[derive(Debug, Clone)]
pub struct CoreInitOptions {
    /// Four-part display version (e.g. `"2.0.5.4"`).
    pub display_version: String,
    /// Upstream three-part base version (e.g. `"2.0.5"`).
    pub upstream_version: String,
    /// GitHub `owner/repo` slug used for application self-updates (default `"nix18/clash-macaron"`).
    pub release_repo: String,
    /// Force portable data directory (`<exe_dir>/data`) regardless of sibling `PORTABLE` file.
    pub force_portable: bool,
    /// Process entry instant used to compute cold startup latency metrics.
    pub startup_instant: Instant,
    /// Optional explicit data directory override (preserved across elevated restarts).
    pub data_dir_override: Option<PathBuf>,
    /// Allow attaching to an already-running external Mihomo instance on startup.
    pub allow_external_attach: bool,
    /// Shared flag set `true` while the main UI window is hidden/hibernating in the system tray.
    pub ui_hibernating: Arc<AtomicBool>,
}

impl Default for CoreInitOptions {
    fn default() -> Self {
        Self {
            display_version: "2.0.5.4".to_string(),
            upstream_version: "2.0.5".to_string(),
            release_repo: updater::DEFAULT_RELEASE_REPO.to_string(),
            force_portable: false,
            startup_instant: Instant::now(),
            data_dir_override: None,
            allow_external_attach: true,
            ui_hibernating: Arc::new(AtomicBool::new(false)),
        }
    }
}

#[derive(Debug, Clone)]
struct ProxyCleanupState {
    needs_disable_on_exit: bool,
    attached_external: bool,
    elevated_handoff_exit: bool,
    cleaned_up: bool,
    active_port: Option<u16>,
    sys_cfg: SysProxyConfig,
}

/// Synchronous last-resort OS system-proxy cleanup guard invoked by `cp-app` if awaiting
/// `shutdown_done_rx` ever times out before the Tokio runtime is dropped.
#[derive(Debug, Clone)]
pub struct EmergencyExitCleanup {
    inner: Arc<Mutex<ProxyCleanupState>>,
}

impl EmergencyExitCleanup {
    fn new(needs_disable_on_exit: bool, active_port: Option<u16>, sys_cfg: SysProxyConfig) -> Self {
        Self {
            inner: Arc::new(Mutex::new(ProxyCleanupState {
                needs_disable_on_exit,
                attached_external: false,
                elevated_handoff_exit: false,
                cleaned_up: false,
                active_port,
                sys_cfg,
            })),
        }
    }

    pub fn run_if_needed(&self) {
        let action = {
            let mut guard = self.inner.lock();
            if guard.cleaned_up || guard.elevated_handoff_exit {
                return;
            }
            if guard.attached_external {
                if !platform::has_owned_pac_server() {
                    guard.cleaned_up = true;
                    return;
                }
                guard.cleaned_up = true;
                (true, guard.active_port, guard.sys_cfg.clone())
            } else {
                if !guard.needs_disable_on_exit {
                    guard.cleaned_up = true;
                    return;
                }
                guard.cleaned_up = true;
                (false, guard.active_port, guard.sys_cfg.clone())
            }
        };

        let (is_attached, active_port, sys_cfg) = action;
        if is_attached {
            let _ = platform::cleanup_owned_pac_on_attached_exit(active_port, &sys_cfg);
        } else {
            let _ = platform::apply_system_proxy(false, active_port.unwrap_or(7890), &sys_cfg);
        }
    }
}

/// Asynchronous command channel and zero-lock-contention UI state handle returned to `cp-app`.
pub struct CoreHandle {
    pub cmd_tx: mpsc::UnboundedSender<CoreCommand>,
    pub snapshot: Arc<RwLock<UiSnapshot>>,
    pub shutdown_done_rx: tokio::sync::watch::Receiver<bool>,
    pub emergency_cleanup: EmergencyExitCleanup,
}

enum InternalEvent {
    RemoteAdd {
        name: String,
        url: String,
        result: Result<profile::FetchedSubscription>,
    },
    SingleUpdate {
        id: String,
        result: Result<profile::FetchedSubscription>,
        silent: bool,
    },
    BulkUpdate {
        outcomes: Vec<(String, Result<profile::FetchedSubscription>)>,
    },
    ScheduledTick {
        id: String,
    },
    RemoteOverrideAdd {
        name: String,
        url: String,
        result: Result<(String, String, bool)>,
    },
    RemoteOverrideUpdate {
        id: String,
        result: Result<(String, String, bool)>,
    },
    CoreUpgradeFinished(Result<CoreUpgradeOutcome>),
    SpecificCoreStaged {
        tag: String,
        result: Result<updater::StagedSpecificCore>,
    },
    ClashRsCoreStaged {
        source: ClashRsRepoSource,
        source_gen: u64,
        pinned_tag: Option<String>,
        result: Result<updater::ClashRsStageOutcome>,
    },
    AppUpdateChecked {
        manual: bool,
        result: Result<updater::CheckedAppUpdate>,
    },
    AppUpdateTimerTick,
    AppUpdateDownloaded {
        path: PathBuf,
        is_windows_nsis: bool,
    },
    AppUpdateDownloadFailed(String),
    PersistSelectedNode {
        group: String,
        proxy: String,
        profile_key: String,
        generation: u64,
    },
    DelayedInitialRefresh,
    MacosBootNetworkReady(u64),
}

/// Pure Rust IPv4/IPv6 CIDR containment test (`"192.168.0.0/16"`, `"1.1.1.1/32,no-resolve"`, `"2001:db8::/32"`).
pub fn ip_cidr_contains(cidr_payload: &str, candidate: IpAddr) -> bool {
    let cidr_token = cidr_payload.split(',').next().unwrap_or("").trim();
    if cidr_token.is_empty() {
        return false;
    }

    let (net_ip, prefix_opt): (IpAddr, Option<u8>) = match cidr_token.split_once('/') {
        Some((ip_part, prefix_part)) => {
            let Ok(ip) = ip_part.trim().parse::<IpAddr>() else {
                return false;
            };
            let Ok(p) = prefix_part.trim().parse::<u8>() else {
                return false;
            };
            (ip, Some(p))
        }
        None => {
            let Ok(ip) = cidr_token.parse::<IpAddr>() else {
                return false;
            };
            (ip, None)
        }
    };

    match net_ip {
        IpAddr::V4(net_v4) => {
            let prefix = prefix_opt.unwrap_or(32);
            if prefix > 32 {
                return false;
            }
            let cand_v4 = match candidate {
                IpAddr::V4(v4) => v4,
                IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                    Some(mapped) => mapped,
                    None => return false,
                },
            };
            let mask = if prefix == 0 {
                0u32
            } else {
                u32::MAX << (32 - prefix)
            };
            (u32::from(net_v4) & mask) == (u32::from(cand_v4) & mask)
        }
        IpAddr::V6(net_v6) => {
            let prefix = prefix_opt.unwrap_or(128);
            if prefix > 128 {
                return false;
            }
            let IpAddr::V6(cand_v6) = candidate else {
                return false;
            };
            let mask = if prefix == 0 {
                0u128
            } else {
                u128::MAX << (128 - prefix)
            };
            (u128::from(net_v6) & mask) == (u128::from(cand_v6) & mask)
        }
    }
}

/// Checks whether `domain` matches a `DOMAIN-SUFFIX` rule payload (exact match or `.{suffix}` boundary).
pub fn domain_suffix_matches(domain: &str, suffix_payload: &str) -> bool {
    let clean_dom = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    let clean_suf = suffix_payload
        .trim()
        .trim_start_matches("+.")
        .trim_start_matches('.')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if clean_dom.is_empty() || clean_suf.is_empty() {
        return false;
    }
    clean_dom == clean_suf
        || (clean_dom.len() > clean_suf.len()
            && clean_dom.ends_with(&clean_suf)
            && clean_dom.as_bytes()[clean_dom.len() - clean_suf.len() - 1] == b'.')
}

fn port_rule_matches(payload: &str, dst_port: u16) -> bool {
    if dst_port == 0 {
        return false;
    }
    for token in payload.split([',', '/']) {
        let trimmed = token.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("no-resolve") {
            continue;
        }
        if let Some((start_s, end_s)) = trimmed.split_once('-') {
            if let (Ok(a), Ok(b)) = (start_s.trim().parse::<u16>(), end_s.trim().parse::<u16>()) {
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                if (lo..=hi).contains(&dst_port) {
                    return true;
                }
            }
        } else if trimmed.parse::<u16>() == Ok(dst_port) {
            return true;
        }
    }
    false
}

fn process_name_matches(query_proc: &str, rule_payload: &str) -> bool {
    let q = query_proc.trim();
    let r = rule_payload.trim();
    if q.is_empty() || r.is_empty() {
        return false;
    }
    let q_base = q
        .rsplit(['/', '\\'])
        .find(|seg| !seg.is_empty())
        .unwrap_or(q);
    let r_base = r
        .rsplit(['/', '\\'])
        .find(|seg| !seg.is_empty())
        .unwrap_or(r);
    q_base.eq_ignore_ascii_case(r_base)
}

fn process_path_matches(query_proc: &str, rule_payload: &str) -> bool {
    let q = query_proc.trim().replace('\\', "/").to_ascii_lowercase();
    let r = rule_payload.trim().replace('\\', "/").to_ascii_lowercase();
    if q.is_empty() || r.is_empty() {
        return false;
    }
    q == r || (q.len() > r.len() && q.ends_with(&r) && q.as_bytes()[q.len() - r.len() - 1] == b'/')
}

/// Recursively follows `group.now` across `groups` (bounded to 16 hops with cycle detection)
/// to produce `(outbound_chain, final_exit_node)`.
pub fn resolve_outbound_chain(
    start_proxy: &str,
    groups: &[ProxyGroupView],
) -> (Vec<String>, String) {
    let mut chain = Vec::new();
    let mut visited = HashSet::new();
    let mut current = start_proxy.trim().to_string();
    if current.is_empty() {
        current = "DIRECT".to_string();
    }

    for _ in 0..16 {
        chain.push(current.clone());
        if !visited.insert(current.clone()) {
            break;
        }
        if let Some(group) = groups.iter().find(|g| g.name == current) {
            let next = group.now.trim();
            if !next.is_empty() && next != current {
                current = next.to_string();
                continue;
            }
        }
        break;
    }

    let final_exit = chain
        .last()
        .cloned()
        .unwrap_or_else(|| "DIRECT".to_string());
    (chain, final_exit)
}

/// Normalizes a user-provided host/IP/URL target into `(clean_host_or_ip, effective_port)`.
pub fn normalize_route_preview_target(
    raw_target: &str,
    default_port: u16,
) -> Option<(String, u16)> {
    let trimmed = raw_target.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains("://") {
        let parsed = url::Url::parse(trimmed).ok()?;
        let host = parsed.host_str()?.trim_matches(['[', ']']).to_string();
        if host.is_empty() {
            return None;
        }
        let port = parsed
            .port()
            .or_else(|| {
                if default_port > 0 {
                    Some(default_port)
                } else {
                    parsed.port_or_known_default()
                }
            })
            .unwrap_or(443);
        return Some((host, port));
    }

    let unbracketed = trimmed.trim_matches(['[', ']']);
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        return Some((ip.to_string(), default_port));
    }

    // Handle `[2001:db8::1]:8443` or `example.com:8443`
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((v6_str, port_part)) = rest.split_once("]:") {
            if let (Ok(ip), Ok(p)) = (v6_str.parse::<IpAddr>(), port_part.parse::<u16>()) {
                return Some((ip.to_string(), p));
            }
        }
    } else if let Some((host_part, port_part)) = trimmed.rsplit_once(':') {
        if !host_part.contains(':') && !host_part.trim().is_empty() {
            if let Ok(p) = port_part.trim().parse::<u16>() {
                return Some((host_part.trim().to_string(), p));
            }
        }
    }

    Some((unbracketed.to_string(), default_port))
}

/// Normalizes Mihomo rule type names across YAML (`DOMAIN-SUFFIX`, `IP-CIDR`, `RULE-SET`)
/// and `/rules` API CamelCase (`DomainSuffix`, `IPCIDR`, `RuleSet`) into a canonical uppercase key.
pub fn normalize_rule_type(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_ascii_whitespace() && *c != '-' && *c != '_')
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn wildcard_pattern_matches(text: &str, pattern: &str) -> bool {
    let t = text.as_bytes();
    let p = pattern.as_bytes();
    let n = t.len();
    let m = p.len();
    let mut dp = vec![false; n + 1];
    dp[0] = true;

    for i in 0..m {
        let mut next = vec![false; n + 1];
        match p[i] {
            b'*' => {
                let standalone_label =
                    (i == 0 || p[i - 1] == b'.') && (i + 1 == m || p[i + 1] == b'.');
                if standalone_label {
                    for j in 0..n {
                        if t[j] != b'.' {
                            next[j + 1] = dp[j] || next[j];
                        }
                    }
                } else {
                    next[0] = dp[0];
                    for j in 0..n {
                        next[j + 1] = dp[j + 1] || (t[j] != b'.' && next[j]);
                    }
                }
            }
            b'+' => {
                for j in 0..n {
                    next[j + 1] = dp[j] || next[j];
                }
            }
            b'?' => {
                for j in 0..n {
                    if dp[j] && t[j] != b'.' {
                        next[j + 1] = true;
                    }
                }
            }
            lit => {
                for j in 0..n {
                    if dp[j] && t[j] == lit {
                        next[j + 1] = true;
                    }
                }
            }
        }
        dp = next;
    }

    dp[n]
}

/// Checks whether `domain` matches a Clash / Mihomo `DOMAIN-WILDCARD` pattern:
/// - `*` matches within a single domain label (does not cross `.`)
/// - `+` matches one or more labels (may cross `.`)
/// - `+.example.com` matches both `example.com` and any subdomain
/// - `.example.com` matches subdomains of `example.com` only
/// - `?` matches a single non-`.` character
pub fn domain_wildcard_matches(domain: &str, pattern: &str) -> bool {
    let dom = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    let pat = pattern.trim().trim_end_matches('.').to_ascii_lowercase();
    if dom.is_empty() || pat.is_empty() {
        return false;
    }
    if let Some(rest) = pat.strip_prefix("+.") {
        if rest.is_empty() {
            return false;
        }
        if wildcard_pattern_matches(&dom, rest) {
            return true;
        }
        for (idx, b) in dom.bytes().enumerate() {
            if b == b'.'
                && idx > 0
                && idx + 1 < dom.len()
                && wildcard_pattern_matches(&dom[idx + 1..], rest)
            {
                return true;
            }
        }
        return false;
    }
    if let Some(rest) = pat.strip_prefix('.') {
        if rest.is_empty() {
            return false;
        }
        for (idx, b) in dom.bytes().enumerate() {
            if b == b'.'
                && idx > 0
                && idx + 1 < dom.len()
                && wildcard_pattern_matches(&dom[idx + 1..], rest)
            {
                return true;
            }
        }
        return false;
    }
    wildcard_pattern_matches(&dom, &pat)
}

#[derive(Debug, Clone)]
enum MiniClassAtom {
    Range(char, char),
    Digit,
    NonDigit,
    Word,
    NonWord,
    Space,
    NonSpace,
}

impl MiniClassAtom {
    fn matches(&self, ch: char, case_insensitive: bool) -> bool {
        match *self {
            Self::Range(lo, hi) => {
                if (lo..=hi).contains(&ch) {
                    return true;
                }
                if case_insensitive {
                    (lo..=hi).contains(&ch.to_ascii_lowercase())
                        || (lo..=hi).contains(&ch.to_ascii_uppercase())
                } else {
                    false
                }
            }
            Self::Digit => ch.is_ascii_digit(),
            Self::NonDigit => !ch.is_ascii_digit(),
            Self::Word => ch.is_ascii_alphanumeric() || ch == '_',
            Self::NonWord => !(ch.is_ascii_alphanumeric() || ch == '_'),
            Self::Space => ch.is_ascii_whitespace(),
            Self::NonSpace => !ch.is_ascii_whitespace(),
        }
    }
}

#[derive(Debug, Clone)]
enum MiniRegexNode {
    Empty,
    AnchorStart,
    AnchorEnd,
    Any,
    Char(char),
    Class {
        negated: bool,
        atoms: Vec<MiniClassAtom>,
    },
    Seq(Vec<MiniRegexNode>),
    Alt(Vec<MiniRegexNode>),
    ZeroOrOne(Box<MiniRegexNode>),
    ZeroOrMore(Box<MiniRegexNode>),
    OneOrMore(Box<MiniRegexNode>),
}

#[derive(Debug, Clone)]
enum MiniRegexInst {
    Match,
    AnchorStart,
    AnchorEnd,
    Any,
    Char(char),
    Class {
        negated: bool,
        atoms: Vec<MiniClassAtom>,
    },
    Split(usize, usize),
    Jmp(usize),
}

struct MiniRegexParser<'a> {
    chars: &'a [char],
    pos: usize,
    depth: u8,
}

impl<'a> MiniRegexParser<'a> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.chars.get(self.pos).copied()?;
        self.pos += 1;
        Some(ch)
    }

    fn parse_expr(&mut self) -> Option<MiniRegexNode> {
        if self.depth > 32 {
            return None;
        }
        let mut branches = vec![self.parse_branch()?];
        while self.peek() == Some('|') {
            self.next();
            branches.push(self.parse_branch()?);
        }
        if branches.len() == 1 {
            branches.pop()
        } else {
            Some(MiniRegexNode::Alt(branches))
        }
    }

    fn parse_branch(&mut self) -> Option<MiniRegexNode> {
        let mut pieces = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == ')' || ch == '|' {
                break;
            }
            pieces.push(self.parse_piece()?);
        }
        if pieces.is_empty() {
            Some(MiniRegexNode::Empty)
        } else if pieces.len() == 1 {
            pieces.pop()
        } else {
            Some(MiniRegexNode::Seq(pieces))
        }
    }

    fn parse_piece(&mut self) -> Option<MiniRegexNode> {
        let atom = self.parse_atom()?;
        let node = match self.peek() {
            Some('*') => {
                self.next();
                MiniRegexNode::ZeroOrMore(Box::new(atom))
            }
            Some('+') => {
                self.next();
                MiniRegexNode::OneOrMore(Box::new(atom))
            }
            Some('?') => {
                self.next();
                MiniRegexNode::ZeroOrOne(Box::new(atom))
            }
            Some('{') => self.parse_repeat_brace(atom)?,
            _ => return Some(atom),
        };
        // Ignore optional lazy quantifier suffix (`*?`, `+?`, `??`, `{n,m}?`).
        if self.peek() == Some('?') {
            self.next();
        }
        Some(node)
    }

    fn parse_repeat_brace(&mut self, atom: MiniRegexNode) -> Option<MiniRegexNode> {
        self.next(); // consume '{'
        let min = self.parse_small_usize()?;
        let max_opt = match self.peek() {
            Some('}') => {
                self.next();
                Some(min)
            }
            Some(',') => {
                self.next();
                if self.peek() == Some('}') {
                    self.next();
                    None
                } else {
                    let max = self.parse_small_usize()?;
                    if self.next() != Some('}') || max < min {
                        return None;
                    }
                    Some(max)
                }
            }
            _ => return None,
        };

        const MAX_REPEAT_EXPANSION: usize = 32;
        if min > MAX_REPEAT_EXPANSION || max_opt.is_some_and(|m| m > MAX_REPEAT_EXPANSION) {
            return None;
        }
        let mut seq = Vec::new();
        for _ in 0..min {
            seq.push(atom.clone());
        }
        match max_opt {
            Some(max) => {
                for _ in min..max {
                    seq.push(MiniRegexNode::ZeroOrOne(Box::new(atom.clone())));
                }
            }
            None => {
                seq.push(MiniRegexNode::ZeroOrMore(Box::new(atom)));
            }
        }
        if seq.is_empty() {
            Some(MiniRegexNode::Empty)
        } else {
            Some(MiniRegexNode::Seq(seq))
        }
    }

    fn parse_small_usize(&mut self) -> Option<usize> {
        let start = self.pos;
        let mut val = 0usize;
        while let Some(c) = self.peek().filter(|c| c.is_ascii_digit()) {
            self.next();
            val = val
                .checked_mul(10)?
                .checked_add((c as u8 - b'0') as usize)?;
        }
        if self.pos == start {
            None
        } else {
            Some(val)
        }
    }

    fn parse_atom(&mut self) -> Option<MiniRegexNode> {
        let ch = self.next()?;
        match ch {
            '^' => Some(MiniRegexNode::AnchorStart),
            '$' => Some(MiniRegexNode::AnchorEnd),
            '.' => Some(MiniRegexNode::Any),
            '(' => {
                self.depth += 1;
                if self.peek() == Some('?') {
                    self.next();
                    match self.peek() {
                        Some(':') => {
                            self.next();
                        }
                        Some('i') => {
                            self.next();
                            if self.peek() == Some(':') {
                                self.next();
                            } else if self.peek() == Some(')') {
                                self.next();
                                self.depth -= 1;
                                return Some(MiniRegexNode::Empty);
                            } else {
                                return None;
                            }
                        }
                        // Reject lookarounds / unsupported group constructs safely.
                        _ => return None,
                    }
                }
                let inner = self.parse_expr()?;
                if self.next() != Some(')') {
                    return None;
                }
                self.depth -= 1;
                Some(inner)
            }
            '[' => self.parse_char_class(),
            '\\' => self.parse_escape_atom(),
            '*' | '+' | '?' | ')' | '|' => None,
            lit => Some(MiniRegexNode::Char(lit)),
        }
    }

    fn parse_escape_atom(&mut self) -> Option<MiniRegexNode> {
        let esc = self.next()?;
        match esc {
            'd' => Some(MiniRegexNode::Class {
                negated: false,
                atoms: vec![MiniClassAtom::Digit],
            }),
            'D' => Some(MiniRegexNode::Class {
                negated: false,
                atoms: vec![MiniClassAtom::NonDigit],
            }),
            'w' => Some(MiniRegexNode::Class {
                negated: false,
                atoms: vec![MiniClassAtom::Word],
            }),
            'W' => Some(MiniRegexNode::Class {
                negated: false,
                atoms: vec![MiniClassAtom::NonWord],
            }),
            's' => Some(MiniRegexNode::Class {
                negated: false,
                atoms: vec![MiniClassAtom::Space],
            }),
            'S' => Some(MiniRegexNode::Class {
                negated: false,
                atoms: vec![MiniClassAtom::NonSpace],
            }),
            '0'..='9' => None, // Reject backreferences safely.
            other => Some(MiniRegexNode::Char(other)),
        }
    }

    fn parse_char_class(&mut self) -> Option<MiniRegexNode> {
        let negated = if self.peek() == Some('^') {
            self.next();
            true
        } else {
            false
        };
        let mut atoms = Vec::new();
        let mut first = true;
        while let Some(ch) = self.next() {
            if ch == ']' && !first {
                return Some(MiniRegexNode::Class { negated, atoms });
            }
            first = false;
            if ch == '\\' {
                let esc = self.next()?;
                let atom = match esc {
                    'd' => MiniClassAtom::Digit,
                    'D' => MiniClassAtom::NonDigit,
                    'w' => MiniClassAtom::Word,
                    'W' => MiniClassAtom::NonWord,
                    's' => MiniClassAtom::Space,
                    'S' => MiniClassAtom::NonSpace,
                    other => MiniClassAtom::Range(other, other),
                };
                atoms.push(atom);
                continue;
            }
            if self.peek() == Some('-') && self.chars.get(self.pos + 1).copied() != Some(']') {
                self.next(); // consume '-'
                let end_raw = self.next()?;
                let end_ch = if end_raw == '\\' {
                    self.next()?
                } else {
                    end_raw
                };
                if end_ch < ch {
                    return None;
                }
                atoms.push(MiniClassAtom::Range(ch, end_ch));
            } else {
                atoms.push(MiniClassAtom::Range(ch, ch));
            }
        }
        None
    }
}

fn emit_mini_regex(node: &MiniRegexNode, insts: &mut Vec<MiniRegexInst>) -> Option<()> {
    const MAX_NFA_INSTS: usize = 1024;
    if insts.len() >= MAX_NFA_INSTS {
        return None;
    }
    match node {
        MiniRegexNode::Empty => {}
        MiniRegexNode::AnchorStart => insts.push(MiniRegexInst::AnchorStart),
        MiniRegexNode::AnchorEnd => insts.push(MiniRegexInst::AnchorEnd),
        MiniRegexNode::Any => insts.push(MiniRegexInst::Any),
        MiniRegexNode::Char(c) => insts.push(MiniRegexInst::Char(*c)),
        MiniRegexNode::Class { negated, atoms } => insts.push(MiniRegexInst::Class {
            negated: *negated,
            atoms: atoms.clone(),
        }),
        MiniRegexNode::Seq(items) => {
            for item in items {
                emit_mini_regex(item, insts)?;
            }
        }
        MiniRegexNode::Alt(branches) => {
            if branches.is_empty() {
                return Some(());
            }
            let mut jmps = Vec::with_capacity(branches.len().saturating_sub(1));
            for (idx, branch) in branches.iter().enumerate() {
                if idx + 1 < branches.len() {
                    let split_idx = insts.len();
                    insts.push(MiniRegexInst::Split(0, 0));
                    let b_start = insts.len();
                    emit_mini_regex(branch, insts)?;
                    let jmp_idx = insts.len();
                    insts.push(MiniRegexInst::Jmp(0));
                    let next_start = insts.len();
                    insts[split_idx] = MiniRegexInst::Split(b_start, next_start);
                    jmps.push(jmp_idx);
                } else {
                    emit_mini_regex(branch, insts)?;
                }
            }
            let end = insts.len();
            for j in jmps {
                insts[j] = MiniRegexInst::Jmp(end);
            }
        }
        MiniRegexNode::ZeroOrOne(sub) => {
            let split_idx = insts.len();
            insts.push(MiniRegexInst::Split(0, 0));
            let sub_start = insts.len();
            emit_mini_regex(sub, insts)?;
            let end = insts.len();
            insts[split_idx] = MiniRegexInst::Split(sub_start, end);
        }
        MiniRegexNode::ZeroOrMore(sub) => {
            let split_idx = insts.len();
            insts.push(MiniRegexInst::Split(0, 0));
            let sub_start = insts.len();
            emit_mini_regex(sub, insts)?;
            insts.push(MiniRegexInst::Jmp(split_idx));
            let end = insts.len();
            insts[split_idx] = MiniRegexInst::Split(sub_start, end);
        }
        MiniRegexNode::OneOrMore(sub) => {
            let sub_start = insts.len();
            emit_mini_regex(sub, insts)?;
            let end = insts.len() + 1;
            insts.push(MiniRegexInst::Split(sub_start, end));
        }
    }
    if insts.len() > MAX_NFA_INSTS {
        None
    } else {
        Some(())
    }
}

fn add_nfa_closure(
    insts: &[MiniRegexInst],
    start_pc: usize,
    pos: usize,
    text_len: usize,
    out: &mut Vec<usize>,
    visited: &mut [bool],
) {
    let mut stack = vec![start_pc];
    while let Some(pc) = stack.pop() {
        if pc >= insts.len() || visited[pc] {
            continue;
        }
        visited[pc] = true;
        match insts[pc] {
            MiniRegexInst::Jmp(target) => stack.push(target),
            MiniRegexInst::Split(a, b) => {
                stack.push(b);
                stack.push(a);
            }
            MiniRegexInst::AnchorStart => {
                if pos == 0 {
                    stack.push(pc + 1);
                }
            }
            MiniRegexInst::AnchorEnd => {
                if pos == text_len {
                    stack.push(pc + 1);
                }
            }
            _ => out.push(pc),
        }
    }
}

/// Pure-Rust, polynomial-time NFA matcher for `DOMAIN-REGEX` rules (supports anchors `^`/`$`,
/// character classes `[...]`, escapes `\d`/`\w`/`\.`, grouping `(...)`/`(?:...)`, alternation `|`,
/// and quantifiers `*`/`+`/`?`/`{n,m}` without external crates or ReDoS risk).
pub fn domain_regex_matches(domain: &str, pattern: &str) -> bool {
    let dom = domain.trim().trim_end_matches('.');
    let pat = pattern.trim();
    if dom.is_empty() || pat.is_empty() {
        return false;
    }

    let chars: Vec<char> = pat.chars().collect();
    let mut parser = MiniRegexParser {
        chars: &chars,
        pos: 0,
        depth: 0,
    };
    let Some(ast) = parser.parse_expr() else {
        return false;
    };
    if parser.pos != chars.len() {
        return false;
    }
    let mut insts = Vec::new();
    if emit_mini_regex(&ast, &mut insts).is_none() {
        return false;
    }
    insts.push(MiniRegexInst::Match);

    let dom_chars: Vec<char> = dom.chars().collect();
    let text_len = dom_chars.len();
    let mut curr = Vec::new();
    let mut next = Vec::new();
    let mut visited = vec![false; insts.len()];

    for pos in 0..=text_len {
        visited.fill(false);
        for &pc in &curr {
            visited[pc] = true;
        }
        add_nfa_closure(&insts, 0, pos, text_len, &mut curr, &mut visited);

        if curr
            .iter()
            .any(|&pc| matches!(insts[pc], MiniRegexInst::Match))
        {
            return true;
        }
        let Some(&ch) = dom_chars.get(pos) else {
            break;
        };
        next.clear();
        visited.fill(false);
        for &pc in &curr {
            let matched = match &insts[pc] {
                MiniRegexInst::Any => true,
                MiniRegexInst::Char(c) => ch.eq_ignore_ascii_case(c),
                MiniRegexInst::Class { negated, atoms } => {
                    let any = atoms.iter().any(|a| a.matches(ch, true));
                    if *negated {
                        !any
                    } else {
                        any
                    }
                }
                _ => false,
            };
            if matched {
                add_nfa_closure(&insts, pc + 1, pos + 1, text_len, &mut next, &mut visited);
            }
        }
        std::mem::swap(&mut curr, &mut next);
    }

    false
}

fn split_payload_no_resolve(payload: &str) -> (&str, bool) {
    let trimmed = payload.trim();
    let Some((first, rest)) = trimmed.split_once(',') else {
        return (trimmed, false);
    };
    let no_resolve = rest
        .split(',')
        .any(|opt| opt.trim().eq_ignore_ascii_case("no-resolve"));
    (first.trim(), no_resolve)
}

fn is_wrapped_in_matching_parens(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'(' || bytes[bytes.len() - 1] != b')' {
        return false;
    }
    let mut depth = 0usize;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth = depth.saturating_sub(1);
            if depth == 0 && idx + 1 < bytes.len() {
                return false;
            }
        }
    }
    depth == 0
}

fn split_rule_expr(expr: &str) -> Option<(String, String)> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (rtype, payload) = trimmed
        .split_once(',')
        .map(|(t, p)| (t.trim().to_string(), p.trim().to_string()))
        .unwrap_or_else(|| (trimmed.to_string(), String::new()));
    if rtype.is_empty() {
        None
    } else {
        Some((rtype, payload))
    }
}

fn parse_logic_subrules(payload: &str) -> Option<Vec<(String, String)>> {
    let trimmed = payload.trim();
    if trimmed.is_empty() {
        return None;
    }
    let inner = if is_wrapped_in_matching_parens(trimmed) {
        trimmed[1..trimmed.len() - 1].trim()
    } else {
        trimmed
    };
    if inner.is_empty() {
        return None;
    }

    if !inner.starts_with('(') {
        return split_rule_expr(inner).map(|pair| vec![pair]);
    }

    let mut subrules = Vec::new();
    let mut depth = 0usize;
    let mut part_start = 0usize;
    for (idx, ch) in inner.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
            }
            ',' if depth == 0 => {
                let segment = inner[part_start..idx].trim();
                let unwrapped = if is_wrapped_in_matching_parens(segment) {
                    &segment[1..segment.len() - 1]
                } else {
                    segment
                };
                subrules.push(split_rule_expr(unwrapped)?);
                part_start = idx + 1;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    let tail = inner[part_start..].trim();
    if !tail.is_empty() {
        let unwrapped = if is_wrapped_in_matching_parens(tail) {
            &tail[1..tail.len() - 1]
        } else {
            tail
        };
        subrules.push(split_rule_expr(unwrapped)?);
    }

    if subrules.is_empty() {
        None
    } else {
        Some(subrules)
    }
}

/// Optional filesystem / metadata context used by [`evaluate_route_preview_with_context`]
/// to evaluate `GEOIP` (via MMDB/MetaDB), cached `RULE-SET` providers, and `SRC-PORT`.
#[derive(Debug, Clone, Default)]
pub struct RouteMatchContext {
    pub data_dir: Option<PathBuf>,
    pub mmdb_override: Option<Arc<geoip::MmdbReader>>,
    pub rule_provider_behaviors: HashMap<String, String>,
    pub src_port: Option<u16>,
}

impl RouteMatchContext {
    pub fn for_data_dir(data_dir: PathBuf) -> Self {
        Self {
            data_dir: Some(data_dir),
            ..Self::default()
        }
    }

    fn ip_matches_geoip_code(&self, ip: IpAddr, code: &str) -> bool {
        let upper = code.trim().to_ascii_uppercase();
        if upper.is_empty() {
            return false;
        }
        if (upper == "LAN" || upper == "PRIVATE") && geoip::is_lan_or_private_ip(ip) {
            return true;
        }
        if let Some(ref reader) = self.mmdb_override {
            return reader.lookup_country_codes(ip).iter().any(|c| c == &upper);
        }
        if let Some(ref dir) = self.data_dir {
            return geoip::lookup_ip_matches_geoip_code(dir, ip, &upper);
        }
        false
    }
}

struct RuleEvalInput<'a> {
    domain_opt: Option<&'a str>,
    domain_lower: Option<String>,
    parsed_ips: &'a [IpAddr],
    effective_port: u16,
    effective_network: &'a str,
    process_name: &'a str,
    ctx: &'a RouteMatchContext,
}

const MAX_RULE_EVAL_DEPTH: u8 = 8;

fn eval_single_rule(
    raw_type: &str,
    raw_payload: &str,
    input: &RuleEvalInput<'_>,
    resolved_so_far: &mut bool,
    force_no_resolve: bool,
    depth: u8,
) -> bool {
    if depth >= MAX_RULE_EVAL_DEPTH {
        return false;
    }

    let rtype = normalize_rule_type(raw_type);
    let payload = raw_payload.trim();

    match rtype.as_str() {
        "DOMAIN" => input.domain_opt.is_some_and(|dom| {
            dom.trim()
                .trim_end_matches('.')
                .eq_ignore_ascii_case(payload.trim_end_matches('.'))
        }),
        "DOMAINSUFFIX" => input
            .domain_opt
            .is_some_and(|dom| domain_suffix_matches(dom, payload)),
        "DOMAINKEYWORD" => input.domain_lower.as_deref().is_some_and(|dom_lower| {
            let kw = payload.to_ascii_lowercase();
            !kw.is_empty() && dom_lower.contains(&kw)
        }),
        "DOMAINWILDCARD" => input
            .domain_opt
            .is_some_and(|dom| domain_wildcard_matches(dom, payload)),
        "DOMAINREGEX" => input
            .domain_opt
            .is_some_and(|dom| domain_regex_matches(dom, payload)),
        "IPCIDR" | "IPCIDR6" => {
            let (cidr_part, rule_no_resolve) = split_payload_no_resolve(payload);
            let effective_no_resolve = force_no_resolve || rule_no_resolve;
            if effective_no_resolve && !*resolved_so_far {
                return false;
            }
            if !effective_no_resolve {
                *resolved_so_far = true;
            }
            input
                .parsed_ips
                .iter()
                .any(|&cand_ip| ip_cidr_contains(cidr_part, cand_ip))
        }
        "GEOIP" => {
            let (code_part, rule_no_resolve) = split_payload_no_resolve(payload);
            let effective_no_resolve = force_no_resolve || rule_no_resolve;
            if effective_no_resolve && !*resolved_so_far {
                return false;
            }
            if !effective_no_resolve {
                *resolved_so_far = true;
            }
            if code_part.is_empty() || input.parsed_ips.is_empty() {
                return false;
            }
            input
                .parsed_ips
                .iter()
                .any(|&ip| input.ctx.ip_matches_geoip_code(ip, code_part))
        }
        "RULESET" => {
            let (provider_name, rule_no_resolve) = split_payload_no_resolve(payload);
            let effective_no_resolve = force_no_resolve || rule_no_resolve;
            let Some(ref data_dir) = input.ctx.data_dir else {
                return false;
            };
            let behavior_hint = input
                .ctx
                .rule_provider_behaviors
                .get(provider_name)
                .map(String::as_str);
            let Some(provider) =
                geoip::load_cached_rule_provider(data_dir, provider_name, behavior_hint)
            else {
                return false;
            };

            if let Some(dom_lower) = input.domain_lower.as_deref() {
                if provider.matches_domain_indexed(dom_lower) {
                    return true;
                }
                if provider
                    .wildcard_domains
                    .iter()
                    .any(|pat| domain_wildcard_matches(dom_lower, pat))
                {
                    return true;
                }
            }

            if !provider.ip_cidrs.is_empty() && (!effective_no_resolve || *resolved_so_far) {
                if !effective_no_resolve {
                    *resolved_so_far = true;
                }
                if provider.ip_cidrs.iter().any(|cidr| {
                    input
                        .parsed_ips
                        .iter()
                        .any(|&cand_ip| ip_cidr_contains(cidr, cand_ip))
                }) {
                    return true;
                }
            }

            for (sub_type, sub_payload) in &provider.classical {
                if eval_single_rule(
                    sub_type,
                    sub_payload,
                    input,
                    resolved_so_far,
                    effective_no_resolve,
                    depth + 1,
                ) {
                    return true;
                }
            }

            false
        }
        "DSTPORT" => port_rule_matches(payload, input.effective_port),
        "SRCPORT" => input
            .ctx
            .src_port
            .is_some_and(|sp| port_rule_matches(payload, sp)),
        "PROCESSNAME" => process_name_matches(input.process_name, payload),
        "PROCESSPATH" => process_path_matches(input.process_name, payload),
        "NETWORK" => input.effective_network.eq_ignore_ascii_case(payload),
        "AND" => {
            let Some(subrules) = parse_logic_subrules(payload) else {
                return false;
            };
            subrules.iter().all(|(st, sp)| {
                eval_single_rule(st, sp, input, resolved_so_far, force_no_resolve, depth + 1)
            })
        }
        "OR" => {
            let Some(subrules) = parse_logic_subrules(payload) else {
                return false;
            };
            subrules.iter().any(|(st, sp)| {
                eval_single_rule(st, sp, input, resolved_so_far, force_no_resolve, depth + 1)
            })
        }
        "NOT" => {
            let Some(subrules) = parse_logic_subrules(payload) else {
                return false;
            };
            !subrules.iter().any(|(st, sp)| {
                eval_single_rule(st, sp, input, resolved_so_far, force_no_resolve, depth + 1)
            })
        }
        "MATCH" | "FINAL" => true,
        _ => false,
    }
}

/// Pure deterministic route-matching simulation engine over `OutboundMode`, `rules`, and `groups`.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_route_preview(
    query: &RoutePreviewQuery,
    clean_target: &str,
    effective_port: u16,
    outbound_mode: OutboundMode,
    rules: &[RuleItem],
    groups: &[ProxyGroupView],
    dns_answers: Vec<MihomoDnsAnswer>,
    resolved_ips: Vec<String>,
    dns_error: Option<String>,
) -> RoutePreviewOutcome {
    evaluate_route_preview_with_context(
        query,
        clean_target,
        effective_port,
        outbound_mode,
        rules,
        groups,
        dns_answers,
        resolved_ips,
        dns_error,
        &RouteMatchContext::default(),
    )
}

/// Context-aware route-matching simulation engine supporting GeoIP MMDB/MetaDB lookup,
/// cached `RULE-SET` evaluation, composite `AND`/`OR`/`NOT` rules, wildcards, and regexes.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_route_preview_with_context(
    query: &RoutePreviewQuery,
    clean_target: &str,
    effective_port: u16,
    outbound_mode: OutboundMode,
    rules: &[RuleItem],
    groups: &[ProxyGroupView],
    dns_answers: Vec<MihomoDnsAnswer>,
    resolved_ips: Vec<String>,
    dns_error: Option<String>,
    ctx: &RouteMatchContext,
) -> RoutePreviewOutcome {
    let effective_network = if query.network.trim().is_empty() {
        "tcp".to_string()
    } else {
        query.network.trim().to_ascii_lowercase()
    };

    match outbound_mode {
        OutboundMode::Direct => {
            return RoutePreviewOutcome {
                query_target: clean_target.to_string(),
                dst_port: effective_port,
                network: effective_network,
                outbound_mode,
                dns_answers,
                resolved_ips,
                dns_error,
                matched_rule_index: None,
                matched_rule_type: "DIRECT".to_string(),
                matched_rule_payload: String::new(),
                outbound_chain: vec!["DIRECT".to_string()],
                final_exit_node: "DIRECT".to_string(),
            };
        }
        OutboundMode::Global => {
            let (chain, final_exit) = resolve_outbound_chain("GLOBAL", groups);
            return RoutePreviewOutcome {
                query_target: clean_target.to_string(),
                dst_port: effective_port,
                network: effective_network,
                outbound_mode,
                dns_answers,
                resolved_ips,
                dns_error,
                matched_rule_index: None,
                matched_rule_type: "GLOBAL".to_string(),
                matched_rule_payload: String::new(),
                outbound_chain: chain,
                final_exit_node: final_exit,
            };
        }
        OutboundMode::Rule => {}
    }

    let parsed_literal_ip = clean_target.parse::<IpAddr>().ok();
    let is_ip_literal = parsed_literal_ip.is_some();
    let domain_opt = (!is_ip_literal).then_some(clean_target);
    let domain_lower = domain_opt.map(|d| d.trim().trim_end_matches('.').to_ascii_lowercase());
    let mut parsed_ips: Vec<IpAddr> = resolved_ips
        .iter()
        .filter_map(|s| s.trim().parse::<IpAddr>().ok())
        .collect();
    if let Some(lit_ip) = parsed_literal_ip {
        if !parsed_ips.contains(&lit_ip) {
            parsed_ips.insert(0, lit_ip);
        }
    }

    let eval_input = RuleEvalInput {
        domain_opt,
        domain_lower,
        parsed_ips: &parsed_ips,
        effective_port,
        effective_network: &effective_network,
        process_name: &query.process_name,
        ctx,
    };
    let mut resolved_so_far = is_ip_literal;

    for rule in rules {
        if rule.extra.as_ref().is_some_and(|e| e.disabled) {
            continue;
        }

        if eval_single_rule(
            &rule.rule_type,
            &rule.payload,
            &eval_input,
            &mut resolved_so_far,
            false,
            0,
        ) {
            let (chain, final_exit) = resolve_outbound_chain(&rule.proxy, groups);
            return RoutePreviewOutcome {
                query_target: clean_target.to_string(),
                dst_port: effective_port,
                network: effective_network,
                outbound_mode,
                dns_answers,
                resolved_ips,
                dns_error,
                matched_rule_index: Some(rule.index),
                matched_rule_type: rule.rule_type.clone(),
                matched_rule_payload: rule.payload.clone(),
                outbound_chain: chain,
                final_exit_node: final_exit,
            };
        }
    }

    RoutePreviewOutcome {
        query_target: clean_target.to_string(),
        dst_port: effective_port,
        network: effective_network,
        outbound_mode,
        dns_answers,
        resolved_ips,
        dns_error,
        matched_rule_index: None,
        matched_rule_type: "UNMATCHED".to_string(),
        matched_rule_payload: String::new(),
        outbound_chain: vec!["DIRECT".to_string()],
        final_exit_node: "DIRECT".to_string(),
    }
}

/// Validates and normalizes a custom website latency target URL (prepending `https://` if scheme is omitted).
pub fn normalize_latency_target_url(raw_url: &str) -> Result<url::Url> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        anyhow::bail!("测速目标 URL 不能为空");
    }
    let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if trimmed.contains("://") {
        anyhow::bail!("测速目标仅支持 http:// 或 https:// 协议");
    } else {
        format!("https://{trimmed}")
    };
    let parsed = url::Url::parse(&with_scheme).context("测速目标 URL 格式无效")?;
    if parsed.host_str().is_none_or(|h| h.trim().is_empty()) {
        anyhow::bail!("测速目标 URL 缺少有效主机名");
    }
    Ok(parsed)
}

fn pick_non_empty_str(candidates: &[Option<&serde_json::Value>]) -> Option<String> {
    for opt in candidates {
        if let Some(s) = opt.and_then(serde_json::Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn pick_f64(candidates: &[Option<&serde_json::Value>]) -> Option<f64> {
    for opt in candidates {
        let Some(val) = *opt else {
            continue;
        };
        match val {
            serde_json::Value::Number(n) => {
                if let Some(f) = n.as_f64().filter(|v| v.is_finite()) {
                    return Some(f);
                }
            }
            serde_json::Value::String(s) => {
                if let Ok(f) = s.trim().parse::<f64>() {
                    if f.is_finite() {
                        return Some(f);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn pick_bool(candidates: &[Option<&serde_json::Value>]) -> Option<bool> {
    for opt in candidates {
        let Some(val) = *opt else {
            continue;
        };
        match val {
            serde_json::Value::Bool(b) => return Some(*b),
            serde_json::Value::String(s) => {
                let lower = s.trim().to_ascii_lowercase();
                if lower == "true" {
                    return Some(true);
                }
                if lower == "false" {
                    return Some(false);
                }
            }
            _ => {}
        }
    }
    None
}

fn extract_timezone_value(val: Option<&serde_json::Value>) -> Option<String> {
    match val? {
        serde_json::Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        serde_json::Value::Object(map) => pick_non_empty_str(&[
            map.get("id"),
            map.get("name"),
            map.get("tz"),
            map.get("utc"),
        ]),
        _ => None,
    }
}

fn extract_asn_number(val: Option<&serde_json::Value>) -> Option<u64> {
    match val? {
        serde_json::Value::Number(n) => n.as_u64().filter(|&v| v > 0),
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            let without_prefix = if trimmed.len() >= 2 && trimmed[..2].eq_ignore_ascii_case("as") {
                trimmed[2..].trim_start()
            } else {
                trimmed
            };
            let digits: String = without_prefix
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            digits.parse::<u64>().ok().filter(|&v| v > 0)
        }
        serde_json::Value::Object(map) => {
            extract_asn_number(map.get("asn").or_else(|| map.get("number")))
        }
        _ => None,
    }
}

fn extract_as_org_text(raw_as: &str) -> Option<String> {
    let trimmed = raw_as.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() >= 2 && trimmed[..2].eq_ignore_ascii_case("as") {
        let after_as = trimmed[2..].trim_start();
        let rest = after_as.trim_start_matches(|c: char| c.is_ascii_digit());
        let cleaned = rest.trim_start_matches([' ', '-', ':']).trim();
        if !cleaned.is_empty() {
            return Some(cleaned.to_string());
        }
        return None;
    }
    if trimmed.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(trimmed.to_string())
}

/// Parses JSON responses from all 5 supported exit-IP GeoIP providers (`ip.sb`, `ipwho.is`,
/// `ipapi.is`, `internetdata.io`, `ip2location.io`) into a unified [`IpGeoInfo`].
pub fn parse_exit_ip_geo_json(provider: IpProviderKind, raw_json: &str) -> Result<IpGeoInfo> {
    let root: serde_json::Value =
        serde_json::from_str(raw_json.trim()).context("解析出口 IP 检测 JSON 失败")?;
    let Some(obj) = root.as_object() else {
        anyhow::bail!("出口 IP 检测响应根节点不是 JSON 对象");
    };

    if obj.get("success") == Some(&serde_json::Value::Bool(false)) {
        let msg = pick_non_empty_str(&[obj.get("message"), obj.get("error")])
            .unwrap_or_else(|| "上游 IP 接口返回失败状态".to_string());
        anyhow::bail!("出口 IP 检测失败: {msg}");
    }

    let loc = obj.get("location");
    let conn = obj.get("connection");
    let asn_obj = obj.get("asn").filter(|v| v.is_object());
    let company = obj.get("company");
    let security = obj.get("security");

    let ip = pick_non_empty_str(&[
        obj.get("ip"),
        obj.get("query"),
        obj.get("ipAddress"),
        obj.get("ip_address"),
    ])
    .ok_or_else(|| {
        let err_hint = pick_non_empty_str(&[obj.get("message"), obj.get("error")])
            .unwrap_or_else(|| "响应缺少 ip/query 字段".to_string());
        anyhow::anyhow!("解析出口 IP 失败: {err_hint}")
    })?;

    let mut country_code = pick_non_empty_str(&[
        obj.get("country_code"),
        obj.get("countryCode"),
        loc.and_then(|l| l.get("country_code")),
        loc.and_then(|l| l.get("countryCode")),
    ])
    .map(|c| c.to_ascii_uppercase());

    let explicit_country_name = pick_non_empty_str(&[
        obj.get("country_name"),
        obj.get("countryName"),
        loc.and_then(|l| l.get("country_name")),
        loc.and_then(|l| l.get("countryName")),
    ]);
    let raw_country = pick_non_empty_str(&[obj.get("country"), loc.and_then(|l| l.get("country"))]);
    if country_code.is_none() {
        if let Some(ref rc) = raw_country {
            if rc.len() == 2 && rc.chars().all(|c| c.is_ascii_alphabetic()) {
                country_code = Some(rc.to_ascii_uppercase());
            }
        }
    }
    let country = explicit_country_name.or(raw_country);

    let region = pick_non_empty_str(&[
        obj.get("region_name"),
        obj.get("regionName"),
        obj.get("region"),
        obj.get("state"),
        loc.and_then(|l| l.get("state")),
        loc.and_then(|l| l.get("region_name")),
        loc.and_then(|l| l.get("region")),
    ]);

    let city = pick_non_empty_str(&[
        obj.get("city"),
        obj.get("city_name"),
        obj.get("cityName"),
        loc.and_then(|l| l.get("city")),
        loc.and_then(|l| l.get("city_name")),
    ]);

    let timezone = [
        obj.get("timezone"),
        obj.get("time_zone"),
        obj.get("timeZone"),
        loc.and_then(|l| l.get("timezone")),
        loc.and_then(|l| l.get("time_zone")),
    ]
    .into_iter()
    .find_map(extract_timezone_value);

    let latitude = pick_f64(&[
        obj.get("latitude"),
        obj.get("lat"),
        loc.and_then(|l| l.get("latitude")),
        loc.and_then(|l| l.get("lat")),
    ]);
    let longitude = pick_f64(&[
        obj.get("longitude"),
        obj.get("lon"),
        obj.get("lng"),
        loc.and_then(|l| l.get("longitude")),
        loc.and_then(|l| l.get("lon")),
    ]);

    let asn = [
        obj.get("asn"),
        conn.and_then(|c| c.get("asn")),
        obj.get("as"),
        obj.get("asn_number"),
    ]
    .into_iter()
    .find_map(extract_asn_number);

    let org = pick_non_empty_str(&[
        obj.get("org"),
        obj.get("organization"),
        obj.get("asn_organization"),
        obj.get("as_org"),
        obj.get("asOrg"),
        obj.get("as_name"),
        obj.get("asname"),
        asn_obj.and_then(|a| a.get("org")),
        asn_obj.and_then(|a| a.get("name")),
        conn.and_then(|c| c.get("org")),
        company.and_then(|c| c.get("name")),
    ])
    .or_else(|| {
        obj.get("as")
            .and_then(serde_json::Value::as_str)
            .and_then(extract_as_org_text)
    });

    let isp = pick_non_empty_str(&[
        obj.get("isp"),
        conn.and_then(|c| c.get("isp")),
        asn_obj.and_then(|a| a.get("isp")),
        company.and_then(|c| c.get("name")),
    ]);

    let is_proxy = pick_bool(&[
        obj.get("is_proxy"),
        obj.get("isProxy"),
        obj.get("proxy"),
        security.and_then(|s| s.get("proxy")),
        security.and_then(|s| s.get("is_proxy")),
    ]);
    let is_vpn = pick_bool(&[
        obj.get("is_vpn"),
        obj.get("isVpn"),
        obj.get("vpn"),
        security.and_then(|s| s.get("vpn")),
        security.and_then(|s| s.get("is_vpn")),
    ]);

    Ok(IpGeoInfo {
        provider,
        ip,
        country,
        country_code,
        region,
        city,
        timezone,
        latitude,
        longitude,
        asn,
        org,
        isp,
        is_proxy,
        is_vpn,
    })
}

pub(crate) fn err_is_permission_denied(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io_err| io_err.kind() == std::io::ErrorKind::PermissionDenied)
    })
}

pub(crate) fn is_selector_group_type(group_type: &str) -> bool {
    let t = group_type.trim();
    t.eq_ignore_ascii_case("selector") || t.eq_ignore_ascii_case("select")
}

/// Computes the ordered `(group_name, target_proxy)` pairs to replay onto a managed core from
/// GUI-owned `selected-nodes.json`, filtering strictly to `Selector`/`select` groups whose live
/// `now` differs from `saved` and whose candidate list still contains the saved node.
pub(crate) fn plan_selected_node_replays(
    groups: &[ProxyGroupView],
    saved: &BTreeMap<String, String>,
) -> Vec<(String, String)> {
    groups
        .iter()
        .filter(|g| is_selector_group_type(&g.group_type))
        .filter_map(|g| {
            let target = saved.get(&g.name)?;
            if target == &g.now {
                return None;
            }
            if g.all.iter().any(|n| n.name == *target) {
                Some((g.name.clone(), target.clone()))
            } else {
                None
            }
        })
        .collect()
}

/// Inserts live `Selector`/`select` group selections into `saved` ONLY for groups that are not yet
/// present in `saved`. Existing saved entries are preserved untouched so stale core caches or
/// not-yet-hydrated provider groups can never clobber a user's previously saved selection.
pub(crate) fn seed_missing_selector_entries(
    saved: &mut BTreeMap<String, String>,
    groups: &[ProxyGroupView],
) -> bool {
    let mut dirty = false;
    for group in groups {
        if !is_selector_group_type(&group.group_type) {
            continue;
        }
        let now = group.now.trim();
        if now.is_empty() || saved.contains_key(&group.name) {
            continue;
        }
        saved.insert(group.name.clone(), now.to_string());
        dirty = true;
    }
    dirty
}

/// Snapshots current live `Selector`/`select` `now` values for runtime external-change tracking.
pub(crate) fn record_observed_selector_nows(
    observed: &mut BTreeMap<String, String>,
    groups: &[ProxyGroupView],
) {
    observed.clear();
    for group in groups {
        if !is_selector_group_type(&group.group_type) {
            continue;
        }
        let now = group.now.trim();
        if !now.is_empty() {
            observed.insert(group.name.clone(), now.to_string());
        }
    }
}

/// Detects runtime `Selector`/`select` changes made outside the GUI (e.g. an external dashboard)
/// by comparing each live `now` against `observed`. Updates `saved` only when a group's live `now`
/// genuinely transitioned from its previously observed value, or when a brand-new group is absent
/// from `saved`.
pub(crate) fn sync_observed_selector_changes(
    saved: &mut BTreeMap<String, String>,
    observed: &mut BTreeMap<String, String>,
    groups: &[ProxyGroupView],
) -> bool {
    let mut dirty = false;
    for group in groups {
        if !is_selector_group_type(&group.group_type) {
            continue;
        }
        let now = group.now.trim();
        if now.is_empty() {
            continue;
        }
        match observed.get(&group.name).map(String::as_str) {
            Some(prev) if prev == now => {}
            Some(prev) => {
                // Only treat a live change as an external dashboard switch if this group had
                // already converged to its saved selection (or has no saved entry yet). An
                // unreconciled group (e.g. a proxy-provider hydrating from placeholder `DIRECT`
                // to its default first node before DelayedInitialRefresh replays) must never
                // overwrite the user's saved selection.
                let prev_matched_saved = saved.get(&group.name).is_none_or(|target| target == prev);
                observed.insert(group.name.clone(), now.to_string());
                if prev_matched_saved && saved.get(&group.name).map(String::as_str) != Some(now) {
                    saved.insert(group.name.clone(), now.to_string());
                    dirty = true;
                }
            }
            None => {
                observed.insert(group.name.clone(), now.to_string());
                if !saved.contains_key(&group.name) {
                    saved.insert(group.name.clone(), now.to_string());
                    dirty = true;
                }
            }
        }
    }
    dirty
}

fn work_config_disables_store_selected(data_dir: &Path) -> bool {
    let path = dirs::work_config_path(data_dir);
    let Ok(raw) = fs::read_to_string(&path) else {
        return false;
    };
    let Ok(doc) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&raw) else {
        return false;
    };
    doc.as_mapping()
        .and_then(|m| m.get("profile"))
        .and_then(serde_yaml_ng::Value::as_mapping)
        .and_then(|p| p.get("store-selected"))
        .and_then(serde_yaml_ng::Value::as_bool)
        == Some(false)
}

pub(crate) fn load_config_with_backup<T, F>(
    loader: F,
    path: &Path,
    label: &str,
    warnings: &mut Vec<String>,
    permission_fallback: &mut bool,
) -> T
where
    T: Default,
    F: FnOnce() -> Result<T>,
{
    match loader() {
        Ok(cfg) => cfg,
        Err(err) => {
            if err_is_permission_denied(&err) {
                *permission_fallback = true;
                tracing::warn!(
                    path = %path.display(),
                    config = label,
                    error = %err,
                    "permission denied reading YAML config; preserving original file on disk and using in-memory defaults until authorized"
                );
                warnings.push(format!(
                    "{label}暂无读取权限（可能是历史权限遗留），请点击授权修复后自动恢复，暂用默认配置 ({err})"
                ));
                return T::default();
            }
            tracing::error!(
                path = %path.display(),
                config = label,
                error = %err,
                "failed to deserialize YAML config, attempting backup before fallback"
            );
            match dirs::backup_corrupted_yaml(path) {
                Ok(Some(bak_path)) => {
                    let bak_name = bak_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("backup.bak");
                    warnings.push(format!(
                        "{label}格式异常，已自动备份至 {bak_name} 并使用默认配置 ({err})"
                    ));
                }
                Ok(None) => {
                    warnings.push(format!("{label}读取异常，已回退至默认配置 ({err})"));
                }
                Err(bak_err) => {
                    tracing::error!(
                        path = %path.display(),
                        error = %bak_err,
                        "failed to backup corrupted YAML configuration file"
                    );
                    warnings.push(format!(
                        "{label}格式异常且备份失败 ({bak_err})，暂用内存默认配置"
                    ));
                }
            }
            T::default()
        }
    }
}

fn make_toast(level: ToastLevel, text: impl Into<String>) -> ToastMessage {
    ToastMessage {
        id: NEXT_TOAST_ID.fetch_add(1, Ordering::Relaxed),
        level,
        text: text.into(),
        created_unix_ms: profile::now_unix_ms(),
    }
}

fn push_toast_and_notify(
    snapshot: &Arc<RwLock<UiSnapshot>>,
    repaint_notify: &Arc<dyn Fn() + Send + Sync>,
    level: ToastLevel,
    text: impl Into<String>,
) {
    let msg = text.into();
    let log_level = match level {
        ToastLevel::Info | ToastLevel::Success => LogLevel::Info,
        ToastLevel::Warning => LogLevel::Warning,
        ToastLevel::Error => LogLevel::Error,
    };
    {
        let mut snap = snapshot.write();
        while snap.toasts.len() >= MAX_ACTIVE_TOASTS {
            snap.toasts.remove(0);
        }
        snap.toasts.push(make_toast(level, msg.clone()));
        push_log_entry_bounded(
            &mut snap,
            LogEntry {
                time: chrono::Local::now().format("%H:%M:%S").to_string(),
                level: log_level,
                payload: format!("[Clash Macaron] {msg}"),
            },
        );
    }
    repaint_notify();
}

pub(crate) fn configured_work_config_proxy_context(data_dir: &Path) -> (Vec<String>, bool) {
    let path = dirs::work_config_path(data_dir);
    let Ok(raw) = fs::read_to_string(&path) else {
        // Fail-safe: when compiled work config cannot be inspected, still query `/providers/proxies` once.
        return (Vec::new(), true);
    };
    let Ok(doc) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&raw) else {
        return (Vec::new(), true);
    };
    let Some(root) = doc.as_mapping() else {
        return (Vec::new(), true);
    };
    let group_order = root
        .get("proxy-groups")
        .and_then(serde_yaml_ng::Value::as_sequence)
        .map(|seq| {
            seq.iter()
                .filter_map(|item| {
                    item.as_mapping()
                        .and_then(|g| g.get("name"))
                        .and_then(serde_yaml_ng::Value::as_str)
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default();
    let has_external_proxy_providers = root
        .get("proxy-providers")
        .and_then(serde_yaml_ng::Value::as_mapping)
        .is_some_and(|m| !m.is_empty());
    (group_order, has_external_proxy_providers)
}

fn configured_group_order_from_work_config(data_dir: &Path) -> Vec<String> {
    configured_work_config_proxy_context(data_dir).0
}

pub(crate) struct ControllerState {
    data_dir: PathBuf,
    display_version: String,
    upstream_version: String,
    release_repo: String,
    allow_external_attach: bool,
    ui_hibernating: Arc<AtomicBool>,
    app_cfg: AppConfig,
    mihomo_cfg: ControledMihomoConfig,
    live_listener_ports: Option<(u16, u16, u16)>,
    live_tun_enabled: Option<bool>,
    clash_rs_tun_suppressed: bool,
    clash_rs_source_gen: Arc<AtomicU64>,
    live_outbound_mode: Option<OutboundMode>,
    profile_cfg: ProfileConfig,
    override_cfg: OverrideConfig,
    config_permission_fallback: bool,
    selected_nodes: dirs::SelectedNodesStore,
    /// Set once `reconcile_managed_selected_nodes` has replayed saved selections onto the active
    /// managed core; cleared across restarts/reloads so stale core state is never seeded back over
    /// `selected-nodes.json` before replay runs.
    managed_selections_reconciled: bool,
    /// Last live `Selector`/`select` `now` observed per group after reconciliation, used to detect
    /// runtime node switches performed via external dashboards without clobbering saved entries.
    last_observed_selector_nows: BTreeMap<String, String>,
    /// Monotonic counter bumped on every manual selection, profile switch, or core reload so
    /// delayed async `PersistSelectedNode` events from `AutoSelectFastest` cannot overwrite newer
    /// user choices or a different profile.
    selection_generation: u64,
    process_mgr: CoreProcessManager,
    active_core_pid: Arc<AtomicU32>,
    core_os_mem_active: Arc<AtomicBool>,
    streams_guard: Option<RealtimeStreamsGuard>,
    conn_tracker: Arc<Mutex<ConnectionTracker>>,
    snapshot: Arc<RwLock<UiSnapshot>>,
    repaint_notify: Arc<dyn Fn() + Send + Sync>,
    internal_tx: mpsc::UnboundedSender<InternalEvent>,
    shutdown_req_rx: watch::Receiver<bool>,
    shutdown_done_tx: watch::Sender<bool>,
    inflight_sys_proxy_task: Option<tokio::task::JoinHandle<Result<()>>>,
    sys_proxy_touched_enable: bool,
    elevated_handoff_exit: bool,
    relaunch_after_shutdown: bool,
    exit_cleanup: EmergencyExitCleanup,
    profile_updaters: HashMap<String, (String, tokio::task::JoinHandle<()>)>,
    app_update_scheduler: Option<(UpdateCheckInterval, tokio::task::JoinHandle<()>)>,
    macos_boot_route_watcher: Option<(u64, tokio::task::JoinHandle<()>)>,
    macos_boot_route_watcher_gen: u64,
    inflight_scheduled_updates: Arc<Mutex<HashSet<String>>>,
    route_preview_seq: Arc<AtomicU64>,
    exit_ip_probe_seq: Arc<AtomicU64>,
    latency_probe_seq: Arc<AtomicU64>,
    pending_app_update: Option<updater::CheckedAppUpdate>,
    installer_open_inflight: Arc<AtomicBool>,
    widget_publisher: WidgetSnapshotPublisher,
}

/// Returns `true` when the refreshed proxy group list's visible structure `(group.name, group.hidden)`
/// differs from the previous list (ignoring per-node selection or delay updates).
pub(crate) fn groups_visible_structure_changed(
    prev: &[ProxyGroupView],
    next: &[ProxyGroupView],
) -> bool {
    if prev.len() != next.len() {
        return true;
    }
    prev.iter()
        .zip(next.iter())
        .any(|(a, b)| a.name != b.name || a.hidden != b.hidden)
}

/// Replaces `snap.groups` and bumps `snap.groups_structure_epoch` ONLY when `force_epoch_bump` is
/// set or when the group list's visible structure `(name, hidden)` changed.
pub(crate) fn apply_refreshed_groups(
    snap: &mut UiSnapshot,
    new_groups: Vec<ProxyGroupView>,
    force_epoch_bump: bool,
) {
    let structure_changed =
        force_epoch_bump || groups_visible_structure_changed(&snap.groups, &new_groups);
    snap.groups = Arc::new(new_groups);
    if structure_changed {
        snap.groups_structure_epoch = snap.groups_structure_epoch.wrapping_add(1);
    }
}

pub(crate) fn try_commit_latency_probe_result(
    snap: &mut UiSnapshot,
    seq_counter: &AtomicU64,
    my_seq: u64,
    results: BTreeMap<String, Option<u32>>,
) -> bool {
    if seq_counter.load(Ordering::Acquire) != my_seq {
        return false;
    }
    snap.network_probe.latency_results = results;
    snap.network_probe.latency_testing = false;
    true
}

pub(crate) fn try_commit_single_latency_probe_result(
    snap: &mut UiSnapshot,
    seq_counter: &AtomicU64,
    my_seq: u64,
    url: String,
    ms_opt: Option<u32>,
) -> bool {
    if seq_counter.load(Ordering::Acquire) != my_seq {
        return false;
    }
    snap.network_probe.latency_results.insert(url, ms_opt);
    true
}

pub(crate) fn try_finish_latency_probe(
    snap: &mut UiSnapshot,
    seq_counter: &AtomicU64,
    my_seq: u64,
) -> bool {
    if seq_counter.load(Ordering::Acquire) != my_seq {
        return false;
    }
    snap.network_probe.latency_testing = false;
    true
}

/// Consumes a streaming delay-test `mpsc` receiver using a 40ms / 6-item micro-batch coalescer,
/// updating matching `ProxyNodeView.delay_ms`/`alive`, `group.tested_count`, and `snap.delay_update_seq`.
/// Never modifies `snap.groups_structure_epoch`.
async fn consume_streaming_group_delays(
    group: &str,
    mut rx: mpsc::UnboundedReceiver<(String, Option<u32>)>,
    snapshot: &Arc<RwLock<UiSnapshot>>,
    repaint_notify: &Arc<dyn Fn() + Send + Sync>,
) -> (usize, usize, Option<(String, u32)>) {
    let mut total_done = 0usize;
    let mut ok_count = 0usize;
    let mut best: Option<(String, u32)> = None;
    let mut pending: Vec<(String, Option<u32>)> = Vec::with_capacity(DELAY_BATCH_MAX_ITEMS);
    let mut flush_deadline: Option<tokio::time::Instant> = None;

    let flush_batch = |batch: &mut Vec<(String, Option<u32>)>, finish: bool| {
        if batch.is_empty() && !finish {
            return;
        }
        let batch_len = batch.len();
        {
            let mut snap = snapshot.write();
            if batch_len > 0 {
                snap.delay_update_seq = snap.delay_update_seq.wrapping_add(1);
            }
            for g in Arc::make_mut(&mut snap.groups).iter_mut() {
                if g.name == group {
                    g.tested_count = g.tested_count.saturating_add(batch_len);
                    if finish {
                        g.testing = false;
                    }
                }
                if batch_len > 0 {
                    for (node_name, delay_opt) in batch.iter() {
                        for node in &mut g.all {
                            if node.name == *node_name {
                                node.delay_ms = *delay_opt;
                                node.alive = delay_opt.is_some();
                            }
                        }
                    }
                }
            }
        }
        batch.clear();
        repaint_notify();
    };

    loop {
        let next_item = if let Some(deadline) = flush_deadline {
            tokio::select! {
                biased;
                item = rx.recv() => Some(item),
                _ = tokio::time::sleep_until(deadline) => {
                    flush_batch(&mut pending, false);
                    flush_deadline = None;
                    None
                }
            }
        } else {
            Some(rx.recv().await)
        };

        let Some(maybe_item) = next_item else {
            continue;
        };

        match maybe_item {
            Some((name, delay_opt)) => {
                total_done += 1;
                if let Some(d) = delay_opt.filter(|&ms| ms > 0) {
                    ok_count += 1;
                    if best.as_ref().is_none_or(|(_, b)| d < *b) {
                        best = Some((name.clone(), d));
                    }
                }
                pending.push((name, delay_opt));
                if pending.len() >= DELAY_BATCH_MAX_ITEMS {
                    flush_batch(&mut pending, false);
                    flush_deadline = None;
                } else if flush_deadline.is_none() {
                    flush_deadline = Some(
                        tokio::time::Instant::now() + Duration::from_millis(DELAY_BATCH_FLUSH_MS),
                    );
                }
            }
            None => {
                flush_batch(&mut pending, true);
                break;
            }
        }
    }

    (total_done, ok_count, best)
}

#[allow(clippy::too_many_arguments)]
async fn stream_group_delay_results(
    client: MihomoClient,
    group: &str,
    nodes: Vec<(String, Option<String>)>,
    test_url: String,
    timeout_ms: u32,
    concurrency: usize,
    snapshot: &Arc<RwLock<UiSnapshot>>,
    repaint_notify: &Arc<dyn Fn() + Send + Sync>,
) -> (usize, usize, Option<(String, u32)>) {
    let (tx, rx) = mpsc::unbounded_channel::<(String, Option<u32>)>();
    let producer = tokio::spawn(async move {
        client
            .test_group_nodes_with_providers_stream(nodes, test_url, timeout_ms, concurrency, tx)
            .await;
    });

    let outcome = consume_streaming_group_delays(group, rx, snapshot, repaint_notify).await;
    let _ = producer.await;
    outcome
}

pub(crate) fn try_commit_exit_ip_probe_result(
    snap: &mut UiSnapshot,
    seq_counter: &AtomicU64,
    my_seq: u64,
    probe_res: Result<IpGeoInfo>,
) -> bool {
    if seq_counter.load(Ordering::Acquire) != my_seq {
        return false;
    }
    snap.network_probe.ip_loading = false;
    match probe_res {
        Ok(info) => {
            snap.network_probe.ip_info = Some(info);
            snap.network_probe.ip_error = None;
        }
        Err(err) => {
            snap.network_probe.ip_error = Some(format!("{err:#}"));
        }
    }
    true
}

pub(crate) fn try_commit_route_preview_result(
    snap: &mut UiSnapshot,
    seq_counter: &AtomicU64,
    my_seq: u64,
    outcome: RoutePreviewOutcome,
) -> bool {
    if seq_counter.load(Ordering::Acquire) != my_seq {
        return false;
    }
    snap.network_probe.route_preview_loading = false;
    snap.network_probe.route_preview_error = None;
    snap.network_probe.route_preview = Some(outcome);
    true
}

pub(crate) const fn should_suppress_clash_rs_tun_for_os(
    is_clash_rs: bool,
    tun_enabled: bool,
    attached_external: bool,
    tun_authorized: bool,
    enforces_tun_auth: bool,
) -> bool {
    enforces_tun_auth && is_clash_rs && tun_enabled && !attached_external && !tun_authorized
}

/// Returns `true` if the compiled config enables DNS and contains any `https://` DoH upstream URL
/// whose path is neither empty/`/` nor `/dns-query`, or carries a query string (which
/// `clash-rs v0.13.0` silently ignores by sending all DoH requests to `/dns-query`).
pub(crate) fn has_clash_rs_custom_doh_path_in_root(root: &serde_yaml_ng::Mapping) -> bool {
    let Some(dns) = root.get("dns").and_then(serde_yaml_ng::Value::as_mapping) else {
        return false;
    };
    if dns.get("enable").and_then(serde_yaml_ng::Value::as_bool) != Some(true) {
        return false;
    }

    let is_custom_doh = |raw: &str| -> bool {
        let trimmed = raw.trim();
        let before_frag = trimmed.split('#').next().unwrap_or(trimmed).trim();
        let Ok(parsed) = url::Url::parse(before_frag) else {
            return false;
        };
        if !parsed.scheme().eq_ignore_ascii_case("https") {
            return false;
        }
        let path = parsed.path().trim_end_matches('/');
        (!path.is_empty() && !path.eq_ignore_ascii_case("/dns-query")) || parsed.query().is_some()
    };

    for key in [
        "nameserver",
        "fallback",
        "proxy-server-nameserver",
        "default-nameserver",
    ] {
        if let Some(seq) = dns.get(key).and_then(serde_yaml_ng::Value::as_sequence) {
            if seq
                .iter()
                .filter_map(serde_yaml_ng::Value::as_str)
                .any(is_custom_doh)
            {
                return true;
            }
        }
    }

    if let Some(policy) = dns
        .get("nameserver-policy")
        .and_then(serde_yaml_ng::Value::as_mapping)
    {
        for (_, val) in policy {
            match val {
                serde_yaml_ng::Value::String(s) if is_custom_doh(s) => return true,
                serde_yaml_ng::Value::Sequence(seq)
                    if seq
                        .iter()
                        .filter_map(serde_yaml_ng::Value::as_str)
                        .any(is_custom_doh) =>
                {
                    return true;
                }
                _ => {}
            }
        }
    }

    false
}

/// Returns `true` on Windows when compiled TUN is enabled with automatic interface detection
/// (defaulting to enabled when omitted) and the running Clash RS version is known to predate
/// the Windows IPv4-only NIC dual-stack UDP binding fix (`v0.13.0.4+` / upstream `0.13.1+`).
pub(crate) fn should_warn_clash_rs_win_ipv4_only_tun(
    root: &serde_yaml_ng::Mapping,
    running_ver: &str,
    is_windows: bool,
) -> bool {
    if !is_windows {
        return false;
    }
    let ver = running_ver.trim();
    if ver.is_empty() || ver.eq_ignore_ascii_case("unknown") {
        return false;
    }
    let Some(tun) = root.get("tun").and_then(serde_yaml_ng::Value::as_mapping) else {
        return false;
    };
    if tun.get("enable").and_then(serde_yaml_ng::Value::as_bool) != Some(true) {
        return false;
    }
    if tun
        .get("auto-detect-interface")
        .and_then(serde_yaml_ng::Value::as_bool)
        == Some(false)
    {
        return false;
    }
    !clash_rs_supports_win_ipv4_only_tun_udp(ver)
}

fn compiled_work_config_dns_enabled(data_dir: &Path) -> bool {
    let compiled_path = dirs::work_config_path(data_dir);
    let Ok(raw_yaml) = fs::read_to_string(&compiled_path) else {
        return false;
    };
    let Ok(serde_yaml_ng::Value::Mapping(root)) = serde_yaml_ng::from_str(&raw_yaml) else {
        return false;
    };
    root.get("dns")
        .and_then(serde_yaml_ng::Value::as_mapping)
        .and_then(|d| d.get("enable"))
        .and_then(serde_yaml_ng::Value::as_bool)
        == Some(true)
}

pub(crate) fn parse_live_outbound_mode(remote_cfg: &serde_json::Value) -> Option<OutboundMode> {
    match remote_cfg
        .get("mode")
        .and_then(serde_json::Value::as_str)?
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "global" => Some(OutboundMode::Global),
        "direct" => Some(OutboundMode::Direct),
        "rule" => Some(OutboundMode::Rule),
        _ => None,
    }
}

impl ControllerState {
    pub(crate) fn resolve_active_sys_proxy_port(
        live_ports: Option<(u16, u16, u16)>,
        mihomo_cfg: &ControledMihomoConfig,
    ) -> Option<u16> {
        if let Some((live_mixed, live_http, _live_socks)) = live_ports {
            if live_mixed > 0 {
                return Some(live_mixed);
            }
            if live_http > 0 {
                return Some(live_http);
            }
            return None;
        }
        platform::effective_system_proxy_port(mihomo_cfg)
    }

    fn active_system_proxy_port(&self) -> Option<u16> {
        Self::resolve_active_sys_proxy_port(self.live_listener_ports, &self.mihomo_cfg)
    }

    fn effective_tun_enabled(&self) -> bool {
        if self.process_mgr.is_attached_external() {
            self.live_tun_enabled.unwrap_or(self.mihomo_cfg.tun.enable)
        } else {
            let pending_auth = cfg!(any(target_os = "macos", windows))
                && self.mihomo_cfg.tun.enable
                && !self.effective_is_elevated();
            self.mihomo_cfg.tun.enable && !pending_auth
        }
    }

    fn cancel_macos_boot_route_watcher(&mut self) {
        self.macos_boot_route_watcher_gen = self.macos_boot_route_watcher_gen.wrapping_add(1);
        if let Some((_, handle)) = self.macos_boot_route_watcher.take() {
            handle.abort();
        }
    }

    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub(crate) async fn wait_for_macos_boot_default_route_with<F>(
        mut probe: F,
        poll_interval: Duration,
        max_wait: Duration,
        settle_delay: Duration,
        shutdown_req_rx: &mut watch::Receiver<bool>,
    ) -> bool
    where
        F: FnMut() -> Option<bool>,
    {
        if *shutdown_req_rx.borrow() {
            return false;
        }
        match probe() {
            Some(true) | None => return true,
            Some(false) => {}
        }

        tracing::info!(
            max_wait_ms = max_wait.as_millis() as u64,
            "macOS physical default route not ready at startup; waiting briefly before starting TUN core"
        );
        let deadline = tokio::time::Instant::now() + max_wait;
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                tracing::warn!(
                    "macOS physical default route still unavailable after startup wait; starting core and arming one-shot recovery"
                );
                return false;
            }
            let wait = (deadline - now).min(poll_interval);
            let _ = abort_on_shutdown!(shutdown_req_rx, async {
                tokio::time::sleep(wait).await;
                Ok::<(), anyhow::Error>(())
            });
            if *shutdown_req_rx.borrow() {
                return false;
            }
            match probe() {
                Some(true) => {
                    tracing::info!(
                        "macOS physical default route became ready; settling briefly before starting TUN core"
                    );
                    if !settle_delay.is_zero() {
                        let _ = abort_on_shutdown!(shutdown_req_rx, async {
                            tokio::time::sleep(settle_delay).await;
                            Ok::<(), anyhow::Error>(())
                        });
                    }
                    return !*shutdown_req_rx.borrow();
                }
                None => return true,
                Some(false) => {}
            }
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn arm_macos_boot_route_recovery(&mut self) {
        self.cancel_macos_boot_route_watcher();
        if self.is_shutdown_requested() {
            return;
        }
        let gen_id = self.macos_boot_route_watcher_gen;
        let tx = self.internal_tx.clone();
        let mut shutdown_rx = self.shutdown_req_rx.clone();
        let handle = tokio::spawn(async move {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
            let mut interval = Duration::from_secs(2);
            let max_interval = Duration::from_secs(5);
            loop {
                let now = tokio::time::Instant::now();
                if now >= deadline || *shutdown_rx.borrow() {
                    return;
                }
                let sleep_dur = (deadline - now).min(interval);
                tokio::select! {
                    _ = tokio::time::sleep(sleep_dur) => {}
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            return;
                        }
                    }
                }
                if *shutdown_rx.borrow() {
                    return;
                }
                let probe_res =
                    tokio::task::spawn_blocking(platform::probe_macos_physical_default_route)
                        .await
                        .ok()
                        .flatten();
                match probe_res {
                    Some(true) => {
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                            changed = shutdown_rx.changed() => {
                                if changed.is_err() || *shutdown_rx.borrow() {
                                    return;
                                }
                            }
                        }
                        if !*shutdown_rx.borrow() {
                            let _ = tx.send(InternalEvent::MacosBootNetworkReady(gen_id));
                        }
                        return;
                    }
                    None => return,
                    Some(false) => {
                        interval = (interval + Duration::from_secs(1)).min(max_interval);
                    }
                }
            }
        });
        self.macos_boot_route_watcher = Some((gen_id, handle));
    }

    fn is_shutdown_requested(&self) -> bool {
        *self.shutdown_req_rx.borrow()
    }

    fn sync_exit_cleanup_state(&self) {
        let mut guard = self.exit_cleanup.inner.lock();
        guard.needs_disable_on_exit =
            self.app_cfg.sys_proxy.enable || self.sys_proxy_touched_enable;
        guard.attached_external = self.process_mgr.is_attached_external();
        guard.elevated_handoff_exit = self.elevated_handoff_exit;
        guard.active_port = self.active_system_proxy_port();
        guard.sys_cfg = self.app_cfg.sys_proxy.clone();
    }

    async fn run_system_proxy_op(
        &mut self,
        enable: bool,
        port: u16,
        sys_cfg: SysProxyConfig,
    ) -> std::result::Result<Result<()>, tokio::task::JoinError> {
        if let Some(prev) = self.inflight_sys_proxy_task.take() {
            let _ = prev.await;
        }
        if enable {
            self.sys_proxy_touched_enable = true;
        }
        self.sync_exit_cleanup_state();
        let handle = tokio::task::spawn_blocking(move || {
            platform::apply_system_proxy(enable, port, &sys_cfg)
        });
        self.inflight_sys_proxy_task = Some(handle);
        let res = self
            .inflight_sys_proxy_task
            .as_mut()
            .expect("just inserted sys_proxy JoinHandle")
            .await;
        self.inflight_sys_proxy_task = None;
        if !enable && matches!(res, Ok(Ok(()))) {
            self.sys_proxy_touched_enable = false;
        }
        self.sync_exit_cleanup_state();
        res
    }

    /// Reconciles the OS-level system proxy setting whenever the effective HTTP/Mixed listener port
    /// may have changed (e.g. after `UpdatePorts`, `apply_compiled_config`, or `RefreshAll`).
    /// Returns `true` if system proxy was automatically disabled because both Mixed and HTTP ports
    /// resolved to `0`.
    async fn reconcile_enabled_system_proxy(
        &mut self,
        prev_sys_port: Option<u16>,
        force_apply: bool,
    ) -> bool {
        if !self.app_cfg.sys_proxy.enable {
            return false;
        }
        let sys_cfg = self.app_cfg.sys_proxy.clone();
        match self.active_system_proxy_port() {
            Some(new_port) => {
                if force_apply || Some(new_port) != prev_sys_port {
                    if let Ok(Err(err)) = self.run_system_proxy_op(true, new_port, sys_cfg).await {
                        self.toast(
                            ToastLevel::Warning,
                            format!("同步系统代理端口 ({new_port}) 失败: {err:#}"),
                        );
                    }
                }
                false
            }
            None => {
                let fallback_port = prev_sys_port.unwrap_or(7890);
                let _ = self
                    .run_system_proxy_op(false, fallback_port, sys_cfg)
                    .await;
                self.app_cfg.sys_proxy.enable = false;
                if !self.config_permission_fallback {
                    let _ = dirs::save_app_config(&self.data_dir, &self.app_cfg);
                }
                self.sync_configs_to_snapshot();
                self.toast(
                    ToastLevel::Warning,
                    "因 Mixed 与 HTTP 端口均已关闭，已自动关闭系统代理以避免系统断网",
                );
                true
            }
        }
    }

    fn effective_is_elevated(&self) -> bool {
        platform::is_core_tun_authorized(&self.data_dir, self.app_cfg.core)
            && !self.config_permission_fallback
    }

    fn sync_active_core_path_to_snapshot(&self) {
        let active_path = crate::manager::locate_core_binary(&self.data_dir, self.app_cfg.core);
        let is_elevated = self.effective_is_elevated();
        let attached_external = self.process_mgr.is_attached_external();
        let clash_rs_installed = crate::manager::has_installed_clash_rs_core(&self.data_dir);
        let mut snap = self.snapshot.write();
        snap.active_core_path = active_path;
        snap.metrics.is_elevated = is_elevated;
        snap.metrics.attached_external = attached_external;
        snap.core_update.clash_rs_installed = clash_rs_installed;
        snap.core_update.clash_rs_pinned_version = if clash_rs_installed {
            self.app_cfg.clash_rs_pinned_version.clone()
        } else {
            None
        };
    }

    fn sync_configs_to_snapshot(&self) {
        self.sync_exit_cleanup_state();
        let attached_external = self.process_mgr.is_attached_external();
        {
            let mut snap = self.snapshot.write();
            snap.app_config = self.app_cfg.clone();
            snap.metrics.attached_external = attached_external;
            let mut view_mihomo = self.mihomo_cfg.clone();
            if attached_external {
                if let Some((live_mixed, live_http, live_socks)) = self.live_listener_ports {
                    view_mihomo.mixed_port = live_mixed;
                    view_mihomo.port = live_http;
                    view_mihomo.socks_port = live_socks;
                }
                if let Some(live_tun) = self.live_tun_enabled {
                    view_mihomo.tun.enable = live_tun;
                }
                if let Some(live_mode) = self.live_outbound_mode {
                    view_mihomo.mode = live_mode;
                }
            }
            snap.mihomo_config = view_mihomo;
            snap.profiles = self.profile_cfg.clone();
            snap.overrides = self.override_cfg.clone();
        }
        (self.repaint_notify)();
        self.widget_publisher.notify_immediate();
    }

    fn toast(&self, level: ToastLevel, text: impl Into<String>) {
        push_toast_and_notify(&self.snapshot, &self.repaint_notify, level, text);
    }

    fn reconcile_app_update_scheduler(&mut self, run_startup_check: bool) {
        if self.is_shutdown_requested() {
            return;
        }
        let effective_interval = if self.app_cfg.auto_check_update {
            self.app_cfg.update_check_interval
        } else {
            UpdateCheckInterval::Never
        };
        let Some(period) = effective_interval.as_duration() else {
            if let Some((_, handle)) = self.app_update_scheduler.take() {
                handle.abort();
            }
            return;
        };
        if !run_startup_check {
            if let Some((cur_interval, _)) = self.app_update_scheduler.as_ref() {
                if *cur_interval == effective_interval {
                    return;
                }
            }
        }
        if let Some((_, handle)) = self.app_update_scheduler.take() {
            handle.abort();
        }
        let tx = self.internal_tx.clone();
        let handle = tokio::spawn(async move {
            if run_startup_check {
                tokio::time::sleep(Duration::from_secs(8)).await;
                if tx.send(InternalEvent::AppUpdateTimerTick).is_err() {
                    return;
                }
            }
            loop {
                tokio::time::sleep(period).await;
                if tx.send(InternalEvent::AppUpdateTimerTick).is_err() {
                    break;
                }
            }
        });
        self.app_update_scheduler = Some((effective_interval, handle));
    }

    fn trigger_app_update_check(&mut self, manual: bool) {
        {
            let mut snap = self.snapshot.write();
            if matches!(
                snap.app_update.status,
                AppUpdateStatus::Checking
                    | AppUpdateStatus::Downloading
                    | AppUpdateStatus::Verifying
                    | AppUpdateStatus::Installing
            ) {
                return;
            }
            snap.app_update.status = AppUpdateStatus::Checking;
            snap.app_update.last_error = None;
            snap.app_update.last_check_was_manual = manual;
            if manual {
                snap.app_update.status_message = Some(
                    if self.app_cfg.language == AppLanguage::EnUs {
                        "Checking for updates..."
                    } else {
                        "正在检查应用更新..."
                    }
                    .to_string(),
                );
            }
        }
        (self.repaint_notify)();

        let release_repo = self.release_repo.clone();
        let display_ver = self.display_version.clone();
        let is_portable = self.snapshot.read().metrics.is_portable;
        let net = self.updater_network_config();
        let tx = self.internal_tx.clone();
        tokio::spawn(async move {
            let result =
                updater::check_app_update(&release_repo, &display_ver, is_portable, &net).await;
            let _ = tx.send(InternalEvent::AppUpdateChecked { manual, result });
        });
    }

    /// Synchronizes background subscription auto-update timers (`autoUpdate: true` + numeric minutes
    /// or 5-field Cron expression) with `self.profile_cfg`, matching Electron's `profileUpdater.ts`.
    fn reconcile_profile_auto_updaters(&mut self, trigger_startup_refresh: bool) {
        if self.is_shutdown_requested() {
            return;
        }

        let mut desired: HashMap<String, profile::ResolvedProfileSchedule> = HashMap::new();
        for item in &self.profile_cfg.items {
            if let Some((safe_id, sched)) = profile::resolve_profile_update_schedule(item) {
                desired.insert(safe_id, sched);
            }
        }

        self.profile_updaters
            .retain(
                |existing_id, (existing_key, handle)| match desired.get(existing_id) {
                    Some(next_sched) if next_sched.key() == existing_key => true,
                    _ => {
                        handle.abort();
                        false
                    }
                },
            );

        let auto_update_on_start = trigger_startup_refresh
            && self
                .app_cfg
                .extra
                .get("autoUpdateProfileOnStart")
                .and_then(serde_yaml_ng::Value::as_bool)
                .unwrap_or(true);

        for (safe_id, sched) in desired {
            if auto_update_on_start {
                let _ = self.internal_tx.send(InternalEvent::ScheduledTick {
                    id: safe_id.clone(),
                });
            }
            if self.profile_updaters.contains_key(&safe_id) {
                continue;
            }

            let key = sched.key().to_string();
            let tx = self.internal_tx.clone();
            let id_for_task = safe_id.clone();
            let handle = tokio::spawn(async move {
                match sched {
                    profile::ResolvedProfileSchedule::Every { period, .. } => {
                        let start = tokio::time::Instant::now() + period;
                        let mut ticker = tokio::time::interval_at(start, period);
                        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                        loop {
                            ticker.tick().await;
                            if tx
                                .send(InternalEvent::ScheduledTick {
                                    id: id_for_task.clone(),
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                    profile::ResolvedProfileSchedule::Cron { cron, .. } => {
                        let mut cursor = chrono::Local::now();
                        while let Some(next_fire) = cron.next_fire_after(cursor) {
                            loop {
                                let now = chrono::Local::now();
                                if now >= next_fire {
                                    cursor = now.max(next_fire);
                                    break;
                                }
                                let step_ms = (next_fire.timestamp_millis()
                                    - now.timestamp_millis())
                                .clamp(250, 30_000)
                                    as u64;
                                tokio::time::sleep(Duration::from_millis(step_ms)).await;
                            }
                            if tx
                                .send(InternalEvent::ScheduledTick {
                                    id: id_for_task.clone(),
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            });
            self.profile_updaters.insert(safe_id, (key, handle));
        }
    }

    fn will_suppress_clash_rs_tun(&self) -> bool {
        let tun_authorized = platform::is_core_tun_authorized(&self.data_dir, self.app_cfg.core);
        should_suppress_clash_rs_tun_for_os(
            self.app_cfg.core.is_clash_rs(),
            self.mihomo_cfg.tun.enable,
            self.process_mgr.is_attached_external(),
            tun_authorized,
            cfg!(any(target_os = "macos", windows)),
        )
    }

    fn compile_work_config_with_suppression(&self) -> Result<(PathBuf, bool)> {
        let suppressed = self.will_suppress_clash_rs_tun();
        if suppressed {
            // `clash-rs` hard-exits on TUN permission denied (unlike Mihomo which stays up in
            // proxy-only mode). Disable `tun.enable` strictly in the compiled runtime file while
            // keeping saved `mihomo.yaml` intact so the UI/tray can surface "TUN pending auth".
            let mut effective_mihomo = self.mihomo_cfg.clone();
            effective_mihomo.tun.enable = false;
            let path = factory::compile_runtime_config(
                &self.data_dir,
                &self.app_cfg,
                &effective_mihomo,
                &self.profile_cfg,
                &self.override_cfg,
            )?;
            return Ok((path, true));
        }
        let path = factory::compile_runtime_config(
            &self.data_dir,
            &self.app_cfg,
            &self.mihomo_cfg,
            &self.profile_cfg,
            &self.override_cfg,
        )?;
        Ok((path, false))
    }

    fn compile_work_config(&self) -> Result<PathBuf> {
        self.compile_work_config_with_suppression()
            .map(|(path, _)| path)
    }

    /// Synthesizes `candidate_yaml` into an isolated staging file and validates it via `mihomo -t`
    /// (whenever a core binary is available) BEFORE overwriting any working `profiles/{id}.yaml`.
    async fn preflight_candidate_profile_yaml(
        &self,
        safe_id: &str,
        candidate_yaml: &str,
    ) -> Result<()> {
        struct StagedFileGuard(PathBuf);
        impl Drop for StagedFileGuard {
            fn drop(&mut self) {
                let _ = fs::remove_file(&self.0);
            }
        }

        let work_dir = dirs::work_dir(&self.data_dir);
        let _ = fs::create_dir_all(&work_dir);
        let staged_path = work_dir.join(format!(".staged-{safe_id}.yaml"));
        let _staged_guard = StagedFileGuard(staged_path.clone());
        factory::compile_staged_profile_candidate(
            &self.data_dir,
            &self.app_cfg,
            &self.mihomo_cfg,
            &self.profile_cfg,
            &self.override_cfg,
            (safe_id, candidate_yaml),
            &staged_path,
        )?;

        if let Some(core_bin) =
            crate::manager::locate_core_binary(&self.data_dir, self.app_cfg.core)
        {
            abort_on_shutdown!(
                self.shutdown_req_rx,
                crate::manager::validate_config_with_core(&core_bin, &work_dir, &staged_path)
            )?;
        }
        Ok(())
    }

    async fn execute_save_profile_raw_yaml(&mut self, id: String, yaml_content: String) {
        let safe_id = match dirs::validate_safe_id(&id) {
            Ok(s) => s.to_string(),
            Err(err) => {
                self.toast(ToastLevel::Error, format!("非法订阅 ID: {err:#}"));
                return;
            }
        };
        if let Err(err) = profile::validate_profile_yaml(&yaml_content) {
            self.toast(ToastLevel::Error, format!("保存订阅 YAML 失败: {err:#}"));
            return;
        }

        // Stage & preflight-validate candidate BEFORE replacing the working `profiles/{id}.yaml`
        if let Err(err) = self
            .preflight_candidate_profile_yaml(&safe_id, &yaml_content)
            .await
        {
            self.toast(
                ToastLevel::Error,
                format!("Mihomo 配置校验未通过，已保留原订阅文件: {err:#}"),
            );
            return;
        }

        let profile_path = dirs::profile_file_path(&self.data_dir, &safe_id);
        let prev_file_content = fs::read_to_string(&profile_path).ok();
        let prev_updated = self
            .profile_cfg
            .items
            .iter()
            .find(|p| p.id == safe_id)
            .and_then(|p| p.updated);

        match profile::save_profile_raw_yaml(
            &self.data_dir,
            &mut self.profile_cfg,
            &safe_id,
            &yaml_content,
        ) {
            Ok(()) => {
                if self.profile_cfg.current.as_deref() == Some(safe_id.as_str())
                    && self.process_mgr.client().is_some()
                {
                    if let Err(err) = self.apply_compiled_config(false).await {
                        // Roll back working profile file & metadata on live reload rejection
                        match prev_file_content {
                            Some(prev) => {
                                let _ = dirs::atomic_write_str(&profile_path, &prev);
                            }
                            None => {
                                let _ = fs::remove_file(&profile_path);
                            }
                        }
                        if let Some(item) =
                            self.profile_cfg.items.iter_mut().find(|p| p.id == safe_id)
                        {
                            item.updated = prev_updated;
                            let _ = dirs::save_profile_config(&self.data_dir, &self.profile_cfg);
                        }
                        let _ = self.compile_work_config();
                        self.sync_configs_to_snapshot();
                        self.toast(
                            ToastLevel::Error,
                            format!("内核热重载拒绝该配置，已自动恢复原订阅文件: {err:#}"),
                        );
                        return;
                    }
                }

                {
                    let mut snap = self.snapshot.write();
                    snap.editing_profile_id = Some(safe_id);
                    snap.editing_profile_yaml = Arc::new(yaml_content);
                    snap.editing_profile_loading = false;
                    snap.editing_profile_saving = false;
                    snap.editing_profile_revision = snap.editing_profile_revision.wrapping_add(1);
                }
                self.sync_configs_to_snapshot();
                self.toast(ToastLevel::Success, "订阅 YAML 已通过校验并保存生效");
            }
            Err(err) => {
                self.toast(ToastLevel::Error, format!("保存订阅 YAML 失败: {err:#}"));
            }
        }
    }

    fn is_override_active_for_current(&self, ov_id: &str) -> bool {
        if self
            .override_cfg
            .items
            .iter()
            .any(|item| item.id == ov_id && item.global)
        {
            return true;
        }
        if let Some(current_id) = self.profile_cfg.current.as_deref() {
            if let Some(prof) = self.profile_cfg.items.iter().find(|p| p.id == current_id) {
                if prof.overrides.iter().any(|bound| bound == ov_id) {
                    return true;
                }
            }
        }
        false
    }

    fn effective_probe_proxy_port(&self) -> Option<u16> {
        let is_running = self.process_mgr.client().is_some() || self.snapshot.read().core_running;
        if !is_running {
            return None;
        }
        let mixed = self
            .live_listener_ports
            .map(|(m, _, _)| m)
            .filter(|_| self.process_mgr.is_attached_external())
            .unwrap_or(self.mihomo_cfg.mixed_port);
        if mixed > 0 {
            Some(mixed)
        } else {
            self.active_system_proxy_port()
        }
    }

    fn updater_network_config(&self) -> updater::UpdaterNetworkConfig {
        updater::UpdaterNetworkConfig {
            mixed_port: self.effective_probe_proxy_port(),
            github_proxy: self.app_cfg.github_proxy.clone(),
        }
    }

    fn sync_active_core_pid_and_sample_mem(&self) {
        let pid = self.process_mgr.active_managed_pid().unwrap_or(0);
        self.active_core_pid.store(pid, Ordering::Relaxed);
        if pid > 0 {
            if let Some(os_bytes) = platform::process_private_bytes(pid) {
                self.core_os_mem_active.store(true, Ordering::Relaxed);
                self.snapshot.write().metrics.core_inuse_bytes = os_bytes;
                return;
            }
        }
        self.core_os_mem_active.store(false, Ordering::Relaxed);
        if pid == 0 && !self.snapshot.read().core_running {
            self.snapshot.write().metrics.core_inuse_bytes = 0;
        }
    }

    fn restart_realtime_streams(&mut self, client: &MihomoClient) {
        if let Some(old) = self.streams_guard.take() {
            old.stop();
        }
        self.conn_tracker.lock().reset();
        let base_notify = Arc::clone(&self.repaint_notify);
        let widget_pub = self.widget_publisher.clone();
        let stream_notify: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            base_notify();
            widget_pub.notify_throttled();
        });
        let guard = spawn_realtime_streams_with_hibernation_and_os_mem(
            client.clone(),
            self.mihomo_cfg.log_level.clone(),
            Arc::clone(&self.snapshot),
            Arc::clone(&self.conn_tracker),
            Arc::clone(&self.ui_hibernating),
            Arc::clone(&self.core_os_mem_active),
            stream_notify,
        );
        self.streams_guard = Some(guard);
    }

    /// Re-polls `GET /proxies` once (and, on a managed core with compiled `proxy-groups`, issues
    /// `PUT /configs?force=true` once) when initial startup hydration races ahead of Mihomo loading
    /// proxy groups/providers. Returns the hydrated `(groups, did_reload)`.
    pub(crate) async fn recover_empty_initial_proxy_groups(
        client: &MihomoClient,
        data_dir: &Path,
        compiled_path: &Path,
        mode: OutboundMode,
        was_attached: bool,
        retry_wait: Duration,
        shutdown_req_rx: &mut tokio::sync::watch::Receiver<bool>,
    ) -> (Vec<ProxyGroupView>, bool) {
        let (group_order, has_external_proxy_providers) =
            configured_work_config_proxy_context(data_dir);
        let fetch_providers =
            mode != OutboundMode::Direct && (was_attached || has_external_proxy_providers);
        let _ = abort_on_shutdown!(shutdown_req_rx, async {
            tokio::time::sleep(retry_wait).await;
            Ok::<(), anyhow::Error>(())
        });
        if *shutdown_req_rx.borrow() {
            return (Vec::new(), false);
        }

        if let Ok(groups) = client
            .get_proxies_and_providers_with_context(mode, &group_order, fetch_providers)
            .await
            .0
        {
            if !groups.is_empty() {
                return (groups, false);
            }
        }

        if !was_attached && !group_order.is_empty() && !*shutdown_req_rx.borrow() {
            tracing::info!(
                "initial proxy groups empty after startup hydration; forcing PUT /configs reload"
            );
            let _ = abort_on_shutdown!(shutdown_req_rx, client.reload_configs(true, compiled_path));
            if !*shutdown_req_rx.borrow() {
                if let Ok(groups) = client
                    .get_proxies_and_providers_with_context(mode, &group_order, fetch_providers)
                    .await
                    .0
                {
                    return (groups, true);
                }
            }
            return (Vec::new(), true);
        }

        (Vec::new(), false)
    }

    async fn initial_connect_or_start(&mut self) {
        self.cancel_macos_boot_route_watcher();
        if self.is_shutdown_requested() {
            return;
        }

        let prev_app_ver = self
            .app_cfg
            .last_launched_app_version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let curr_app_ver = self.display_version.trim();
        let app_version_changed = prev_app_ver != Some(curr_app_ver);
        let app_upgraded = match prev_app_ver {
            None => true,
            Some(prev) => match (
                prev.parse::<cp_types::FourPartVersion>(),
                curr_app_ver.parse::<cp_types::FourPartVersion>(),
            ) {
                (Ok(p), Ok(c)) => p < c,
                _ => prev != curr_app_ver,
            },
        };

        let has_detached_marker =
            crate::manager::load_detached_core_marker(&self.data_dir).is_some();
        let has_external_core = !has_detached_marker
            && self.allow_external_attach
            && crate::manager::discover_existing_mihomo(&self.mihomo_cfg)
                .await
                .is_some();

        if !has_external_core {
            if let Some(pending) = crate::manager::probe_newer_bundled_sidecar(
                &self.data_dir,
                self.app_cfg.core,
                self.app_cfg.clash_rs_source,
                self.app_cfg.clash_rs_pinned_version.is_some(),
                app_upgraded,
            )
            .await
            {
                // If our own detached core is still alive (e.g. QuitWithoutCore before app update),
                // stop it first so Windows releases the old executable lock and `connect_or_start`
                // launches the newer bundled sidecar instead of reclaiming the old process.
                if has_detached_marker {
                    let _ = self
                        .process_mgr
                        .stop_detached_core_if_alive(&self.data_dir)
                        .await;
                }
                if let Some(reconciled) = crate::manager::commit_sidecar_reconcile(pending) {
                    tracing::info!(
                        variant = self.app_cfg.core.executable_stem(),
                        user_version = %reconciled.user_version,
                        sidecar_version = %reconciled.sidecar_version,
                        sidecar_path = %reconciled.sidecar_path.display(),
                        app_upgraded,
                        "retired older user core binary in favor of newer bundled sidecar"
                    );
                    self.sync_active_core_path_to_snapshot();
                    let is_en = self.app_cfg.language == AppLanguage::EnUs;
                    let msg = match (app_upgraded, is_en) {
                        (true, true) => format!(
                            "Detected newer bundled core ({} > {}) after app update; switched automatically",
                            reconciled.sidecar_version, reconciled.user_version
                        ),
                        (true, false) => format!(
                            "应用更新后检测到更新的内置内核 ({} > {})，已自动切换至内置最新版",
                            reconciled.sidecar_version, reconciled.user_version
                        ),
                        (false, true) => format!(
                            "Detected newer bundled core ({} > {}); switched automatically",
                            reconciled.sidecar_version, reconciled.user_version
                        ),
                        (false, false) => format!(
                            "检测到更新的内置内核 ({} > {})，已自动切换至内置最新版",
                            reconciled.sidecar_version, reconciled.user_version
                        ),
                    };
                    self.toast(ToastLevel::Info, msg);
                }
            }

            // On an app upgrade, also quietly retire stale non-pinned `<data_dir>/cores` copies of
            // inactive bundled variants (without ever changing `self.app_cfg.core`) so hash-versioned
            // Alpha/Smart cores are also up to date if the user switches to them later.
            if app_upgraded && !self.is_shutdown_requested() {
                for other_variant in [
                    CoreVariant::ClashRs,
                    CoreVariant::Mihomo,
                    CoreVariant::MihomoAlpha,
                    CoreVariant::MihomoSmart,
                ] {
                    if other_variant == self.app_cfg.core {
                        continue;
                    }
                    if let Some(reconciled) =
                        crate::manager::reconcile_user_core_with_newer_sidecar(
                            &self.data_dir,
                            other_variant,
                            self.app_cfg.clash_rs_source,
                            self.app_cfg.clash_rs_pinned_version.is_some(),
                            true,
                        )
                        .await
                    {
                        tracing::info!(
                            variant = other_variant.executable_stem(),
                            user_version = %reconciled.user_version,
                            sidecar_version = %reconciled.sidecar_version,
                            "retired stale inactive user core binary after app update"
                        );
                    }
                }
            }
        }

        if app_version_changed {
            self.app_cfg.last_launched_app_version = Some(self.display_version.clone());
            if let Err(err) = dirs::save_app_config(&self.data_dir, &self.app_cfg) {
                tracing::warn!(
                    error = %err,
                    version = %self.display_version,
                    "failed to persist lastLaunchedAppVersion"
                );
            }
            self.sync_configs_to_snapshot();
        }
        if self.is_shutdown_requested() {
            return;
        }
        let macos_boot_route_ready = if cfg!(target_os = "macos")
            && !has_external_core
            && !has_detached_marker
            && self.mihomo_cfg.tun.enable
            && self.effective_is_elevated()
        {
            Self::wait_for_macos_boot_default_route_with(
                platform::probe_macos_physical_default_route,
                Duration::from_millis(400),
                Duration::from_secs(12),
                Duration::from_millis(500),
                &mut self.shutdown_req_rx,
            )
            .await
        } else {
            true
        };
        if self.is_shutdown_requested() {
            return;
        }
        let (compiled_path, initial_suppressed) = match self.compile_work_config_with_suppression()
        {
            Ok(pair) => pair,
            Err(err) => {
                self.toast(
                    ToastLevel::Error,
                    format!("合成初始运行时配置失败: {err:#}"),
                );
                return;
            }
        };

        let has_local_core =
            crate::manager::locate_core_binary(&self.data_dir, self.app_cfg.core).is_some();
        let retry_delays_ms: &[u64] = if has_local_core {
            &[0, 800, 1_500]
        } else {
            &[0]
        };
        let mut connect_res: Result<(MihomoClient, String)> =
            Err(anyhow::anyhow!("未尝试启动 Mihomo 内核"));
        for (attempt_idx, delay_ms) in retry_delays_ms.iter().enumerate() {
            if *delay_ms > 0 {
                let _ = abort_on_shutdown!(self.shutdown_req_rx, async {
                    tokio::time::sleep(Duration::from_millis(*delay_ms)).await;
                    Ok::<(), anyhow::Error>(())
                });
                if self.is_shutdown_requested() {
                    return;
                }
            }

            connect_res = abort_on_shutdown!(
                self.shutdown_req_rx,
                self.process_mgr.connect_or_start(
                    &self.data_dir,
                    &self.app_cfg,
                    &self.mihomo_cfg,
                    &compiled_path,
                    self.allow_external_attach,
                )
            );
            if self.is_shutdown_requested() {
                return;
            }
            if connect_res.is_ok() {
                break;
            }
            if attempt_idx + 1 < retry_delays_ms.len() {
                tracing::warn!(
                    attempt = attempt_idx + 1,
                    error = ?connect_res.as_ref().err(),
                    "initial connect_or_start failed transiently; retrying"
                );
            }
        }

        match connect_res {
            Ok((client, version)) => {
                let ep_name = client.endpoint().display_name();
                let was_attached = self.process_mgr.is_attached_external();
                let active_core_path =
                    crate::manager::locate_core_binary(&self.data_dir, self.app_cfg.core);
                let is_elevated = self.effective_is_elevated();
                {
                    let mut snap = self.snapshot.write();
                    snap.core_running = true;
                    snap.core_version = version.clone();
                    snap.active_core_path = active_core_path;
                    snap.metrics.ipc_endpoint = ep_name.clone();
                    snap.metrics.is_elevated = is_elevated;
                    snap.metrics.attached_external = was_attached;
                }
                let reclaimed_suppressed = self.process_mgr.take_reclaimed_tun_suppressed();
                self.live_listener_ports = None;
                self.live_tun_enabled = None;
                self.clash_rs_tun_suppressed =
                    !was_attached && reclaimed_suppressed.unwrap_or(initial_suppressed);
                self.live_outbound_mode = None;
                self.managed_selections_reconciled = false;
                self.last_observed_selector_nows.clear();
                self.selection_generation = self.selection_generation.wrapping_add(1);
                self.sync_active_core_pid_and_sample_mem();
                self.restart_realtime_streams(&client);
                self.refresh_core_views(&client).await;

                // After a restart/relaunch, Mihomo's `/version` endpoint may respond before proxy
                // groups or providers finish hydrating. Re-poll once and, if a valid compiled
                // profile still yields empty groups on a managed core, issue `PUT /configs` once.
                let has_active_profile =
                    self.profile_cfg.current.is_some() && !self.profile_cfg.items.is_empty();
                if has_active_profile
                    && self.snapshot.read().groups.is_empty()
                    && !self.is_shutdown_requested()
                {
                    let mode = self.snapshot.read().mihomo_config.mode;
                    let (recovered_groups, did_reload) = Self::recover_empty_initial_proxy_groups(
                        &client,
                        &self.data_dir,
                        &compiled_path,
                        mode,
                        was_attached,
                        Duration::from_millis(800),
                        &mut self.shutdown_req_rx,
                    )
                    .await;
                    if (!recovered_groups.is_empty() || did_reload) && !self.is_shutdown_requested()
                    {
                        self.refresh_core_views(&client).await;
                    }
                }

                if !was_attached && !self.is_shutdown_requested() {
                    self.reconcile_managed_selected_nodes(&client).await;
                }

                // Schedule one non-blocking delayed refresh when proxy-providers exist or groups
                // are still warming up asynchronously so provider-backed nodes appear without
                // requiring a manual subscription update.
                let needs_delayed_refresh = {
                    let snap = self.snapshot.read();
                    !snap.proxy_providers.is_empty()
                        || (has_active_profile && snap.groups.is_empty())
                };
                if needs_delayed_refresh && !self.is_shutdown_requested() {
                    let tx = self.internal_tx.clone();
                    let mut shutdown_rx = self.shutdown_req_rx.clone();
                    tokio::spawn(async move {
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_millis(2_500)) => {
                                let _ = tx.send(InternalEvent::DelayedInitialRefresh);
                            }
                            _ = shutdown_rx.changed() => {}
                        }
                    });
                }

                self.sync_exit_cleanup_state();

                if !was_attached {
                    if self.app_cfg.core.is_clash_rs() {
                        self.warn_clash_rs_runtime_compat();
                    }
                    let _ = self.reconcile_enabled_system_proxy(None, true).await;
                    if cfg!(target_os = "macos")
                        && !macos_boot_route_ready
                        && self.mihomo_cfg.tun.enable
                        && is_elevated
                        && !self.is_shutdown_requested()
                    {
                        self.arm_macos_boot_route_recovery();
                    }
                }

                let mode_note = if was_attached {
                    format!("已安全连接运行中的 Mihomo 内核 ({version})")
                } else {
                    format!("Mihomo 内核已就绪 ({version})")
                };
                self.toast(ToastLevel::Success, mode_note);
                if cfg!(any(target_os = "macos", windows))
                    && self.mihomo_cfg.tun.enable
                    && !is_elevated
                    && !was_attached
                {
                    let tun_warn = if self.app_cfg.core.is_clash_rs() {
                        if cfg!(target_os = "macos") {
                            "Clash RS 当前尚未授权 TUN 权限，已暂以纯代理模式启动；请点击顶栏「待授权」或托盘菜单完成授权"
                        } else {
                            "Clash RS 当前缺少管理员权限，已暂以纯代理模式启动（TUN 未启动）；请点击顶栏「待授权」或以管理员身份重启"
                        }
                    } else if cfg!(target_os = "macos") {
                        "TUN 模式配置为开启，但当前内核尚未授权（虚拟网卡未启动）；请点击顶栏「待授权」或托盘菜单「授权内核 TUN 权限」"
                    } else {
                        "TUN 模式配置为开启，但当前缺少管理员权限（虚拟网卡未启动）；请点击顶栏「待授权」或「以管理员身份重启」"
                    };
                    self.toast(ToastLevel::Warning, tun_warn);
                }
            }
            Err(err) => {
                self.live_listener_ports = None;
                self.live_tun_enabled = None;
                self.clash_rs_tun_suppressed = false;
                self.live_outbound_mode = None;
                {
                    let mut snap = self.snapshot.write();
                    snap.core_running = false;
                    snap.metrics.attached_external = false;
                    snap.metrics.ipc_endpoint.clear();
                    snap.metrics.core_inuse_bytes = 0;
                }
                self.sync_active_core_pid_and_sample_mem();
                self.widget_publisher.notify_immediate();
                self.toast(
                    ToastLevel::Warning,
                    format!("暂未连接 Mihomo 内核（离线配置模式可用）: {err}"),
                );
            }
        }
    }

    async fn apply_compiled_config(&mut self, force_process_restart: bool) -> Result<()> {
        let _ = self
            .apply_compiled_config_with_prev_port(force_process_restart, None)
            .await?;
        Ok(())
    }

    async fn apply_compiled_config_with_prev_port(
        &mut self,
        force_process_restart: bool,
        prev_sys_port_override: Option<Option<u16>>,
    ) -> Result<bool> {
        let prev_sys_port =
            prev_sys_port_override.unwrap_or_else(|| self.active_system_proxy_port());
        let was_attached = self.process_mgr.is_attached_external();
        let (compiled_path, mut compiled_suppressed) =
            self.compile_work_config_with_suppression()?;
        let effective_force_restart = force_process_restart
            || (!was_attached
                && self.app_cfg.core.is_clash_rs()
                && self.mihomo_cfg.tun.enable
                && self.clash_rs_tun_suppressed
                && !compiled_suppressed);
        if effective_force_restart {
            self.cancel_macos_boot_route_watcher();
        }
        let reload_res = abort_on_shutdown!(
            self.shutdown_req_rx,
            self.process_mgr.reload_or_restart(
                &self.data_dir,
                &self.app_cfg,
                &self.mihomo_cfg,
                &compiled_path,
                effective_force_restart,
            )
        );
        let (client, version) = match reload_res {
            Ok(pair) => pair,
            Err(err) => {
                let now_attached = self.process_mgr.is_attached_external();
                self.snapshot.write().metrics.attached_external = now_attached;
                if !now_attached && self.process_mgr.client().is_none() {
                    self.clash_rs_tun_suppressed = false;
                }
                if was_attached && !now_attached {
                    self.sync_configs_to_snapshot();
                }
                // If an external core disappeared during reload and we fell back to spawning an
                // unauthorized managed `clash-rs` with `tun.enable: true`, recompile with runtime
                // TUN suppression and retry once so proxy mode stays alive.
                let retry_suppressed = was_attached
                    && !now_attached
                    && !self.is_shutdown_requested()
                    && should_suppress_clash_rs_tun_for_os(
                        self.app_cfg.core.is_clash_rs(),
                        self.mihomo_cfg.tun.enable,
                        false,
                        platform::is_core_tun_authorized(&self.data_dir, self.app_cfg.core),
                        cfg!(any(target_os = "macos", windows)),
                    );
                if !retry_suppressed {
                    self.sync_active_core_pid_and_sample_mem();
                    return Err(err);
                }
                let (suppressed_path, suppressed_flag) =
                    self.compile_work_config_with_suppression()?;
                compiled_suppressed = suppressed_flag;
                match abort_on_shutdown!(
                    self.shutdown_req_rx,
                    self.process_mgr.reload_or_restart(
                        &self.data_dir,
                        &self.app_cfg,
                        &self.mihomo_cfg,
                        &suppressed_path,
                        true,
                    )
                ) {
                    Ok(pair) => pair,
                    Err(retry_err) => {
                        self.sync_active_core_pid_and_sample_mem();
                        return Err(retry_err);
                    }
                }
            }
        };

        let active_core_path =
            crate::manager::locate_core_binary(&self.data_dir, self.app_cfg.core);
        let is_elevated = self.effective_is_elevated();
        let attached_external = self.process_mgr.is_attached_external();
        let _ = self.process_mgr.take_reclaimed_tun_suppressed();
        if was_attached && !attached_external {
            self.sync_configs_to_snapshot();
        }
        {
            let mut snap = self.snapshot.write();
            snap.core_running = true;
            snap.core_version = version;
            snap.active_core_path = active_core_path;
            snap.metrics.is_elevated = is_elevated;
            snap.metrics.attached_external = attached_external;
            snap.metrics.ipc_endpoint = client.endpoint().display_name();
        }
        self.live_listener_ports = None;
        self.live_tun_enabled = None;
        self.clash_rs_tun_suppressed = compiled_suppressed && !attached_external;
        self.live_outbound_mode = None;
        self.managed_selections_reconciled = false;
        self.last_observed_selector_nows.clear();
        self.selection_generation = self.selection_generation.wrapping_add(1);
        self.sync_active_core_pid_and_sample_mem();
        self.restart_realtime_streams(&client);
        self.refresh_core_views(&client).await;
        if !attached_external && !self.is_shutdown_requested() {
            self.reconcile_managed_selected_nodes(&client).await;
        }
        self.sync_exit_cleanup_state();
        let auto_disabled = self
            .reconcile_enabled_system_proxy(prev_sys_port, false)
            .await;
        Ok(auto_disabled)
    }

    fn warn_clash_rs_runtime_compat(&mut self) {
        let compiled_path = dirs::work_config_path(&self.data_dir);
        let Ok(raw_yaml) = std::fs::read_to_string(&compiled_path) else {
            return;
        };
        let Ok(serde_yaml_ng::Value::Mapping(root)) = serde_yaml_ng::from_str(&raw_yaml) else {
            return;
        };
        self.warn_clash_rs_non_loopback_controller_in_root(&root);
        let running_ver = self.snapshot.read().core_version.clone();
        let is_en = self.app_cfg.language == AppLanguage::EnUs;
        let ver_display = running_ver.trim();
        if has_clash_rs_custom_doh_path_in_root(&root)
            && !clash_rs_supports_custom_doh_path(&running_ver)
        {
            let has_ver = !ver_display.is_empty() && !ver_display.eq_ignore_ascii_case("unknown");
            let msg = if is_en {
                if !has_ver {
                    "This Clash RS build only supports standard /dns-query DoH paths. Switch to Fork (nix18) and update the core, or use standard DoH/UDP if DNS times out.".to_string()
                } else {
                    format!("This Clash RS build ({ver_display}) only supports standard /dns-query DoH paths. Switch to Fork (nix18) and update the core, or use standard DoH/UDP if DNS times out.")
                }
            } else if !has_ver {
                "当前 Clash RS 版本仅支持标准 /dns-query 路径，若解析超时请切换至 Fork (nix18) 源并更新内核，或在 DNS 设置中改用标准 DoH/UDP".to_string()
            } else {
                format!("当前 Clash RS（{ver_display}）仅支持标准 /dns-query 路径，若解析超时请切换至 Fork (nix18) 源并更新内核，或在 DNS 设置中改用标准 DoH/UDP")
            };
            self.toast(ToastLevel::Warning, msg);
        }
        if should_warn_clash_rs_win_ipv4_only_tun(&root, &running_ver, cfg!(windows)) {
            let msg = if is_en {
                format!("This Clash RS build ({ver_display}) may fail UDP DNS interface binding (os error 10022) with TUN on IPv4-only Windows adapters. Update to the latest Fork build (v0.13.0.4+).")
            } else {
                format!("当前 Clash RS（{ver_display}）在 Windows 禁用 IPv6 的网卡上开启 TUN 可能导致 UDP DNS 绑定失败 (os error 10022)，建议更新至 Fork 最新版 (v0.13.0.4+)")
            };
            self.toast(ToastLevel::Warning, msg);
        }
    }

    fn warn_clash_rs_non_loopback_controller_in_root(&mut self, root: &serde_yaml_ng::Mapping) {
        let ext_ctl = root
            .get("external-controller")
            .and_then(serde_yaml_ng::Value::as_str)
            .unwrap_or("")
            .trim();
        let is_loopback_ctl = if ext_ctl.is_empty() || ext_ctl.starts_with(':') {
            // `clash-rs` rewrites leading `:` (e.g. `:9090`) to `127.0.0.1:9090`.
            true
        } else if let Ok(sa) = ext_ctl.parse::<std::net::SocketAddr>() {
            sa.ip().is_loopback()
        } else if let Ok(ip) = ext_ctl
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
        {
            ip.is_loopback()
        } else {
            let host = ext_ctl
                .rsplit_once(':')
                .map(|(h, _)| h)
                .unwrap_or(ext_ctl)
                .trim();
            host.eq_ignore_ascii_case("localhost")
        };
        if is_loopback_ctl {
            return;
        }
        let has_secret = root
            .get("secret")
            .and_then(serde_yaml_ng::Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        let has_cors = root
            .get("external-controller-cors")
            .is_some_and(|v| !v.is_null())
            || root.get("cors-allow-origins").is_some_and(|v| !v.is_null());
        if !has_secret || !has_cors {
            self.toast(
                ToastLevel::Warning,
                "Clash RS 对非回环 external-controller 要求同时配置 secret 与 external-controller-cors（可为空列表以禁止跨域），否则 TCP API 不会启动",
            );
        }
    }

    async fn refresh_core_views(&mut self, client: &MihomoClient) {
        if self.is_shutdown_requested() {
            return;
        }
        let (group_order, has_external_proxy_providers) =
            configured_work_config_proxy_context(&self.data_dir);
        let fetch_providers =
            self.process_mgr.is_attached_external() || has_external_proxy_providers;
        let fallback_mode = self
            .live_outbound_mode
            .filter(|_| self.process_mgr.is_attached_external())
            .unwrap_or(self.mihomo_cfg.mode);

        // Resolve live `/configs` BEFORE requesting mode-dependent proxy groups so attaching to a
        // core running `rule`/`global` while local `mihomo.yaml` says `direct` never filters out groups.
        // Share at most one `/providers/proxies` call across proxy groups and proxy providers (and skip it
        // entirely when the managed runtime config defines no external `proxy-providers`).
        let Ok((
            ver_res,
            rules_res,
            conns_res,
            rule_provs_res,
            (cfg_res, proxies_res, proxy_provs_res),
        )) = abort_on_shutdown!(self.shutdown_req_rx, async {
            Ok::<_, anyhow::Error>(tokio::join!(
                client.get_version(),
                client.get_rules(),
                client.get_connections(),
                client.get_rule_providers(),
                async {
                    let cfg_res = client.get_configs().await;
                    let effective_mode = cfg_res
                        .as_ref()
                        .ok()
                        .and_then(parse_live_outbound_mode)
                        .unwrap_or(fallback_mode);
                    let (proxies_res, proxy_provs_res) = client
                        .get_proxies_and_providers_with_context(
                            effective_mode,
                            &group_order,
                            fetch_providers,
                        )
                        .await;
                    (cfg_res, proxies_res, proxy_provs_res)
                },
            ))
        })
        else {
            return;
        };

        let mut refreshed_groups_for_sync: Option<Vec<ProxyGroupView>> = None;
        {
            let mut snap = self.snapshot.write();
            if let Ok(ver) = ver_res {
                snap.core_running = true;
                snap.core_version = ver;
                snap.metrics.ipc_endpoint = client.endpoint().display_name();
            }
            if let Ok(groups) = proxies_res {
                if !self.process_mgr.is_attached_external() && self.managed_selections_reconciled {
                    refreshed_groups_for_sync = Some(groups.clone());
                }
                apply_refreshed_groups(&mut snap, groups, false);
            }
            if let Ok(proxy_provs) = proxy_provs_res {
                snap.proxy_providers = Arc::new(proxy_provs);
            }
            if let Ok(rule_provs) = rule_provs_res {
                snap.rule_providers = Arc::new(rule_provs);
            }
            if let Ok(rules) = rules_res {
                snap.rules = Arc::new(rules);
            }
            if let Ok(conns) = conns_res {
                apply_connection_snapshot_with_tracker(
                    &self.conn_tracker,
                    &mut snap,
                    conns,
                    Instant::now(),
                );
            }
            if let Ok(remote_cfg) = cfg_res {
                let parse_port = |key: &str| -> Option<u16> {
                    remote_cfg
                        .get(key)
                        .and_then(serde_json::Value::as_u64)
                        .and_then(|p| u16::try_from(p).ok())
                };
                let live_mixed = parse_port("mixed-port");
                let live_http = parse_port("port");
                let live_socks = parse_port("socks-port");
                if live_mixed.is_some() || live_http.is_some() || live_socks.is_some() {
                    let mixed = live_mixed.unwrap_or(self.mihomo_cfg.mixed_port);
                    let http = live_http.unwrap_or(self.mihomo_cfg.port);
                    let socks = live_socks.unwrap_or(self.mihomo_cfg.socks_port);
                    self.live_listener_ports = Some((mixed, http, socks));
                    if self.process_mgr.is_attached_external() {
                        snap.mihomo_config.mixed_port = mixed;
                        snap.mihomo_config.port = http;
                        snap.mihomo_config.socks_port = socks;
                    }
                }
                if let Some(live_tun) = remote_cfg
                    .get("tun")
                    .and_then(|t| t.get("enable"))
                    .and_then(serde_json::Value::as_bool)
                {
                    self.live_tun_enabled = Some(live_tun);
                    if self.process_mgr.is_attached_external() {
                        snap.mihomo_config.tun.enable = live_tun;
                    }
                }
                if let Some(lm) = parse_live_outbound_mode(&remote_cfg) {
                    self.live_outbound_mode = Some(lm);
                    if !self.process_mgr.is_attached_external() {
                        self.mihomo_cfg.mode = lm;
                    }
                    snap.mihomo_config.mode = lm;
                }
            }
        }
        if let Some(groups) = refreshed_groups_for_sync {
            if !work_config_disables_store_selected(&self.data_dir) {
                self.sync_external_selected_node_changes(&groups);
            }
        }
        (self.repaint_notify)();
        self.widget_publisher.notify_immediate();
    }

    fn active_profile_selection_key(&self) -> String {
        self.profile_cfg
            .current
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_string()
    }

    fn record_selected_node(&mut self, group: &str, proxy: &str) {
        let g = group.trim();
        let p = proxy.trim();
        if g.is_empty() || p.is_empty() {
            return;
        }
        self.last_observed_selector_nows
            .insert(g.to_string(), p.to_string());
        let key = self.active_profile_selection_key();
        let entry = self.selected_nodes.entry(key).or_default();
        if entry.get(g).map(String::as_str) == Some(p) {
            return;
        }
        entry.insert(g.to_string(), p.to_string());
        if let Err(err) = dirs::save_selected_nodes(&self.data_dir, &self.selected_nodes) {
            tracing::warn!(error = %err, "failed to persist selected-nodes.json");
        }
    }

    /// Seeds ONLY selector groups absent from `selected-nodes.json` so existing saved user
    /// selections (including proxy-provider groups still hydrating at startup) are never
    /// overwritten by stale core cache or default first-node state.
    fn seed_missing_selected_nodes_from_groups(&mut self, groups: &[ProxyGroupView]) {
        if groups.is_empty() {
            return;
        }
        let key = self.active_profile_selection_key();
        let entry = self.selected_nodes.entry(key).or_default();
        if seed_missing_selector_entries(entry, groups) {
            if let Err(err) = dirs::save_selected_nodes(&self.data_dir, &self.selected_nodes) {
                tracing::warn!(error = %err, "failed to seed selected-nodes.json from live core");
            }
        }
    }

    /// Captures runtime node switches performed outside the GUI (e.g. external web dashboard) once
    /// initial managed reconciliation has completed, updating `selected-nodes.json` only when a
    /// selector group's live `now` actually changes from its previously observed value.
    fn sync_external_selected_node_changes(&mut self, groups: &[ProxyGroupView]) {
        if groups.is_empty() {
            return;
        }
        let key = self.active_profile_selection_key();
        let entry = self.selected_nodes.entry(key).or_default();
        if sync_observed_selector_changes(entry, &mut self.last_observed_selector_nows, groups) {
            if let Err(err) = dirs::save_selected_nodes(&self.data_dir, &self.selected_nodes) {
                tracing::warn!(
                    error = %err,
                    "failed to persist external proxy selection update to selected-nodes.json"
                );
            }
        }
    }

    async fn reconcile_managed_selected_nodes(&mut self, client: &MihomoClient) {
        let mut groups = Arc::clone(&self.snapshot.read().groups);
        if groups.is_empty() || work_config_disables_store_selected(&self.data_dir) {
            return;
        }

        // Always treat GUI-owned `selected-nodes.json` (written atomically on every switch) as
        // authoritative over the core's cache file (`clash-rs-cache.db` flushes every 10s and
        // Windows `TerminateProcess` can kill the core before flush). When core cache already
        // matches, `plan_selected_node_replays` returns empty (0 HTTP calls, 0ms overhead).
        let key = self.active_profile_selection_key();
        let replay_pairs: Vec<(String, String)> = self
            .selected_nodes
            .get(&key)
            .map(|saved| plan_selected_node_replays(&groups, saved))
            .unwrap_or_default();

        let mut replayed = 0usize;
        for (group_name, target_proxy) in replay_pairs {
            if self.is_shutdown_requested() {
                return;
            }
            if abort_on_shutdown!(
                self.shutdown_req_rx,
                client.select_proxy(&group_name, &target_proxy)
            )
            .is_ok()
            {
                replayed += 1;
            }
        }
        if replayed > 0 && !self.is_shutdown_requested() {
            tracing::info!(
                count = replayed,
                "replayed GUI-saved proxy selections onto managed core"
            );
            // Keep external-change syncing paused while reading back the post-replay snapshot.
            self.managed_selections_reconciled = false;
            self.refresh_core_views(client).await;
            groups = Arc::clone(&self.snapshot.read().groups);
        }

        if !self.is_shutdown_requested() {
            self.seed_missing_selected_nodes_from_groups(&groups);
            record_observed_selector_nows(&mut self.last_observed_selector_nows, &groups);
            self.managed_selections_reconciled = true;
        }
    }

    fn reload_configs_from_disk(&mut self) {
        let mut warnings = Vec::new();
        let mut perm_fallback = false;
        let data_dir = self.data_dir.clone();

        match dirs::load_or_init_app_config(&data_dir) {
            Ok(cfg) => self.app_cfg = cfg,
            Err(err) => {
                let path = dirs::app_config_path(&data_dir);
                let _ = load_config_with_backup::<AppConfig, _>(
                    || Err(err),
                    &path,
                    "应用配置 (config.yaml) ",
                    &mut warnings,
                    &mut perm_fallback,
                );
            }
        }
        match dirs::load_or_init_mihomo_config(&data_dir) {
            Ok(cfg) => self.mihomo_cfg = cfg,
            Err(err) => {
                let path = dirs::mihomo_config_path(&data_dir);
                let _ = load_config_with_backup::<ControledMihomoConfig, _>(
                    || Err(err),
                    &path,
                    "内核配置 (mihomo.yaml) ",
                    &mut warnings,
                    &mut perm_fallback,
                );
            }
        }
        match dirs::load_or_init_profile_config(&data_dir) {
            Ok(cfg) => self.profile_cfg = cfg,
            Err(err) => {
                let path = dirs::profile_config_path(&data_dir);
                let _ = load_config_with_backup::<ProfileConfig, _>(
                    || Err(err),
                    &path,
                    "订阅列表 (profile.yaml) ",
                    &mut warnings,
                    &mut perm_fallback,
                );
            }
        }
        match dirs::load_or_init_override_config(&data_dir) {
            Ok(cfg) => self.override_cfg = cfg,
            Err(err) => {
                let path = dirs::override_config_path(&data_dir);
                let _ = load_config_with_backup::<OverrideConfig, _>(
                    || Err(err),
                    &path,
                    "覆写配置 (override.yaml) ",
                    &mut warnings,
                    &mut perm_fallback,
                );
            }
        }
        self.config_permission_fallback = perm_fallback;
        let reloaded_selections = dirs::load_selected_nodes(&data_dir);
        if !reloaded_selections.is_empty() {
            self.selected_nodes = reloaded_selections;
        }

        for warn_msg in warnings {
            self.toast(ToastLevel::Warning, warn_msg);
        }
    }

    #[cfg(target_os = "macos")]
    fn reload_healed_configs_after_macos_auth(&mut self) -> bool {
        if !self.config_permission_fallback {
            return false;
        }
        self.reload_configs_from_disk();
        self.reconcile_profile_auto_updaters(false);
        self.reconcile_app_update_scheduler(false);
        self.sync_configs_to_snapshot();
        !self.config_permission_fallback
    }

    async fn handle_internal_event(&mut self, event: InternalEvent) -> bool {
        match event {
            InternalEvent::RemoteAdd { name, url, result } => match result {
                Ok(fetched) => {
                    if let Err(err) = self
                        .preflight_candidate_profile_yaml("_remote_new", &fetched.yaml_content)
                        .await
                    {
                        self.toast(
                            ToastLevel::Error,
                            format!("远程订阅配置未通过内核校验，已拒绝导入: {err:#}"),
                        );
                        return true;
                    }
                    let prev_current = self.profile_cfg.current.clone();
                    match profile::persist_added_remote_profile(
                        &self.data_dir,
                        &mut self.profile_cfg,
                        &name,
                        &url,
                        fetched,
                    ) {
                        Ok((item, via_proxy)) => {
                            let is_active =
                                self.profile_cfg.current.as_deref() == Some(item.id.as_str());
                            if is_active && self.process_mgr.client().is_some() {
                                if let Err(err) = self.apply_compiled_config(false).await {
                                    self.profile_cfg.current = prev_current;
                                    self.profile_cfg.items.retain(|p| p.id != item.id);
                                    let _ = fs::remove_file(dirs::profile_file_path(
                                        &self.data_dir,
                                        &item.id,
                                    ));
                                    let _ = dirs::save_profile_config(
                                        &self.data_dir,
                                        &self.profile_cfg,
                                    );
                                    let _ = self.compile_work_config();
                                    self.sync_configs_to_snapshot();
                                    self.toast(
                                        ToastLevel::Error,
                                        format!("新订阅热重载未通过，已回滚导入: {err:#}"),
                                    );
                                    return true;
                                }
                            }
                            self.reconcile_profile_auto_updaters(false);
                            self.sync_configs_to_snapshot();
                            let route_tag = if via_proxy {
                                "（经本地代理重试成功）"
                            } else {
                                ""
                            };
                            self.toast(
                                ToastLevel::Success,
                                format!("成功添加远程订阅「{}」{route_tag}", item.name),
                            );
                        }
                        Err(err) => {
                            self.toast(ToastLevel::Error, format!("保存远程订阅失败: {err:#}"));
                        }
                    }
                }
                Err(err) => {
                    self.toast(ToastLevel::Error, format!("拉取远程订阅失败: {err:#}"));
                }
            },

            InternalEvent::SingleUpdate { id, result, silent } => match result {
                Ok(fetched) => {
                    let safe_id = match dirs::validate_safe_id(&id) {
                        Ok(s) => s.to_string(),
                        Err(err) => {
                            if !silent {
                                self.toast(ToastLevel::Error, format!("非法订阅 ID: {err:#}"));
                            }
                            return true;
                        }
                    };
                    if let Err(err) = self
                        .preflight_candidate_profile_yaml(&safe_id, &fetched.yaml_content)
                        .await
                    {
                        if silent {
                            tracing::warn!(
                                profile_id = %safe_id,
                                error = %err,
                                "scheduled subscription update failed staged validation; keeping existing file"
                            );
                        } else {
                            self.toast(
                                ToastLevel::Error,
                                format!("更新后的订阅未通过内核校验，已保留原订阅文件: {err:#}"),
                            );
                        }
                        return true;
                    }

                    let profile_path = dirs::profile_file_path(&self.data_dir, &safe_id);
                    let prev_file_content = fs::read_to_string(&profile_path).ok();
                    let prev_profile_cfg = self.profile_cfg.clone();

                    match profile::apply_fetched_profile_update_in_memory(
                        &self.data_dir,
                        &mut self.profile_cfg,
                        &safe_id,
                        fetched,
                    ) {
                        Ok((sub_name, via_proxy)) => {
                            if let Err(err) =
                                dirs::save_profile_config(&self.data_dir, &self.profile_cfg)
                            {
                                if silent {
                                    tracing::warn!(
                                        profile_id = %safe_id,
                                        error = %err,
                                        "failed to persist scheduled subscription metadata"
                                    );
                                } else {
                                    self.toast(
                                        ToastLevel::Error,
                                        format!("保存订阅更新信息失败: {err:#}"),
                                    );
                                }
                                return true;
                            }
                            if self.profile_cfg.current.as_deref() == Some(safe_id.as_str())
                                && self.process_mgr.client().is_some()
                            {
                                if let Err(err) = self.apply_compiled_config(false).await {
                                    if let Some(prev) = prev_file_content {
                                        let _ = dirs::atomic_write_str(&profile_path, &prev);
                                    }
                                    self.profile_cfg = prev_profile_cfg;
                                    let _ = dirs::save_profile_config(
                                        &self.data_dir,
                                        &self.profile_cfg,
                                    );
                                    let _ = self.compile_work_config();
                                    self.sync_configs_to_snapshot();
                                    if silent {
                                        tracing::warn!(
                                            profile_id = %safe_id,
                                            error = %err,
                                            "active profile failed hot-reload after scheduled update; rolled back"
                                        );
                                    } else {
                                        self.toast(
                                            ToastLevel::Error,
                                            format!(
                                                "订阅「{sub_name}」热重载失败，已自动回滚原订阅内容: {err:#}"
                                            ),
                                        );
                                    }
                                    return true;
                                }
                            }
                            self.reconcile_profile_auto_updaters(false);
                            self.sync_configs_to_snapshot();
                            if silent {
                                tracing::info!(
                                    profile_id = %safe_id,
                                    via_proxy,
                                    "scheduled background subscription update applied"
                                );
                            } else {
                                let route_tag = if via_proxy {
                                    "（经本地代理）"
                                } else {
                                    ""
                                };
                                self.toast(
                                    ToastLevel::Success,
                                    format!("订阅「{sub_name}」更新完成{route_tag}"),
                                );
                            }
                        }
                        Err(err) => {
                            if silent {
                                tracing::warn!(
                                    profile_id = %safe_id,
                                    error = %err,
                                    "failed to apply scheduled subscription update"
                                );
                            } else {
                                self.toast(
                                    ToastLevel::Warning,
                                    format!("应用订阅更新失败: {err:#}"),
                                );
                            }
                        }
                    }
                }
                Err(err) => {
                    if silent {
                        tracing::warn!(
                            profile_id = %id,
                            error = %err,
                            "scheduled background subscription fetch failed"
                        );
                    } else {
                        self.toast(ToastLevel::Error, format!("更新订阅失败: {err:#}"));
                    }
                }
            },

            InternalEvent::BulkUpdate { outcomes } => {
                let mut ok_cnt = 0usize;
                let mut err_cnt = 0usize;
                let mut current_updated = false;
                let current_id_snapshot = self.profile_cfg.current.clone();
                let prev_current_file = current_id_snapshot
                    .as_deref()
                    .and_then(|cid| dirs::validate_safe_id(cid).ok())
                    .and_then(|cid| {
                        fs::read_to_string(dirs::profile_file_path(&self.data_dir, cid)).ok()
                    });
                let prev_current_item = current_id_snapshot
                    .as_deref()
                    .and_then(|cid| self.profile_cfg.items.iter().find(|p| p.id == cid).cloned());

                for (id, res) in outcomes {
                    match res {
                        Ok(fetched) => {
                            let Ok(safe_id) = dirs::validate_safe_id(&id).map(str::to_string)
                            else {
                                err_cnt += 1;
                                continue;
                            };
                            if let Err(err) = self
                                .preflight_candidate_profile_yaml(&safe_id, &fetched.yaml_content)
                                .await
                            {
                                err_cnt += 1;
                                tracing::warn!(
                                    profile_id = %safe_id,
                                    error = %err,
                                    "bulk profile update failed staged core validation; preserving existing file"
                                );
                                continue;
                            }
                            match profile::apply_fetched_profile_update_in_memory(
                                &self.data_dir,
                                &mut self.profile_cfg,
                                &safe_id,
                                fetched,
                            ) {
                                Ok(_) => {
                                    ok_cnt += 1;
                                    if self.profile_cfg.current.as_deref() == Some(safe_id.as_str())
                                    {
                                        current_updated = true;
                                    }
                                }
                                Err(err) => {
                                    err_cnt += 1;
                                    tracing::warn!(
                                        profile_id = %safe_id,
                                        error = %err,
                                        "bulk profile update could not be persisted"
                                    );
                                }
                            }
                        }
                        Err(err) => {
                            err_cnt += 1;
                            tracing::warn!(
                                profile_id = %id,
                                error = %err,
                                "bulk profile download failed"
                            );
                        }
                    }
                }

                if current_updated && self.process_mgr.client().is_some() {
                    if let Err(err) = self.apply_compiled_config(false).await {
                        if let Some(ref cid) = current_id_snapshot {
                            if let Ok(safe_cid) = dirs::validate_safe_id(cid) {
                                let cpath = dirs::profile_file_path(&self.data_dir, safe_cid);
                                if let Some(prev_raw) = prev_current_file {
                                    let _ = dirs::atomic_write_str(&cpath, &prev_raw);
                                }
                            }
                            if let Some(prev_item) = prev_current_item {
                                if let Some(slot) =
                                    self.profile_cfg.items.iter_mut().find(|p| p.id == *cid)
                                {
                                    *slot = prev_item;
                                }
                            }
                        }
                        let _ = self.compile_work_config();
                        ok_cnt = ok_cnt.saturating_sub(1);
                        err_cnt += 1;
                        tracing::warn!(
                            error = %err,
                            "active profile failed live reload during bulk update; rolled back active profile"
                        );
                    }
                }

                let _ = dirs::save_profile_config(&self.data_dir, &self.profile_cfg);
                self.reconcile_profile_auto_updaters(false);
                self.sync_configs_to_snapshot();

                if err_cnt == 0 {
                    self.toast(
                        ToastLevel::Success,
                        format!("全部 {ok_cnt} 个远程订阅已更新至最新"),
                    );
                } else {
                    self.toast(
                        ToastLevel::Warning,
                        format!("订阅批量更新完成: 成功 {ok_cnt} 个，失败 {err_cnt} 个"),
                    );
                }
            }

            InternalEvent::ScheduledTick { id } => {
                if self.is_shutdown_requested() {
                    return true;
                }
                let is_auto_enabled = self
                    .profile_cfg
                    .items
                    .iter()
                    .find(|p| p.id == id)
                    .is_some_and(|p| p.auto_update_enabled());
                if !is_auto_enabled {
                    return true;
                }
                let global_ua = self
                    .app_cfg
                    .extra
                    .get("userAgent")
                    .and_then(serde_yaml_ng::Value::as_str);
                let Ok(target) = profile::resolve_remote_fetch_target_with_data_dir(
                    &self.profile_cfg,
                    global_ua,
                    Some(&self.data_dir),
                    &id,
                ) else {
                    return true;
                };
                if !self
                    .inflight_scheduled_updates
                    .lock()
                    .insert(target.id.clone())
                {
                    return true;
                }

                let upstream_ver = self.upstream_version.clone();
                let display_ver = self.display_version.clone();
                let timeout_ms = target
                    .timeout_override_ms
                    .unwrap_or(self.app_cfg.subscription_timeout);
                let mixed_port = self
                    .active_system_proxy_port()
                    .unwrap_or(self.mihomo_cfg.mixed_port);
                let tx = self.internal_tx.clone();
                let inflight_set = Arc::clone(&self.inflight_scheduled_updates);

                tokio::spawn(async move {
                    struct InflightGuard {
                        set: Arc<Mutex<HashSet<String>>>,
                        id: String,
                    }
                    impl Drop for InflightGuard {
                        fn drop(&mut self) {
                            self.set.lock().remove(&self.id);
                        }
                    }
                    let _guard = InflightGuard {
                        set: inflight_set,
                        id: target.id.clone(),
                    };

                    let params = profile::SubscriptionFetchParams {
                        upstream_version: &upstream_ver,
                        display_version: &display_ver,
                        timeout_ms,
                        mixed_port,
                        auth_token: target.auth_token.as_deref(),
                        user_agent_override: target.user_agent_override.as_deref(),
                        prefer_proxy: target.prefer_proxy,
                        request_headers: &target.request_headers,
                    };
                    let result = profile::fetch_remote_subscription(&target.url, &params).await;
                    let _ = tx.send(InternalEvent::SingleUpdate {
                        id: target.id,
                        result,
                        silent: true,
                    });
                });
            }

            InternalEvent::RemoteOverrideAdd { name, url, result } => match result {
                Ok((content, ext, via_proxy)) => {
                    let id = profile::generate_profile_id();
                    let display_name = if name.trim().is_empty() {
                        url::Url::parse(url.trim())
                            .ok()
                            .and_then(|u| u.host_str().map(str::to_string))
                            .unwrap_or_else(|| format!("远程覆写 {id}"))
                    } else {
                        name.trim().to_string()
                    };
                    let path = dirs::override_file_path(&self.data_dir, &id, &ext);
                    if let Err(err) = dirs::atomic_write_str(&path, &content) {
                        self.toast(ToastLevel::Error, format!("写入远程覆写文件失败: {err:#}"));
                        return true;
                    }
                    let item = OverrideItem {
                        id,
                        name: display_name.clone(),
                        override_type: "remote".to_string(),
                        url: Some(url.trim().to_string()),
                        ext,
                        global: false,
                        updated: Some(profile::now_unix_ms()),
                        extra: BTreeMap::new(),
                    };
                    self.override_cfg.items.push(item);
                    if let Err(err) = dirs::save_override_config(&self.data_dir, &self.override_cfg)
                    {
                        self.toast(ToastLevel::Error, format!("保存覆写列表失败: {err:#}"));
                        return true;
                    }
                    self.sync_configs_to_snapshot();
                    let route_tag = if via_proxy {
                        "（经本地代理）"
                    } else {
                        ""
                    };
                    self.toast(
                        ToastLevel::Success,
                        format!("已添加远程覆写「{display_name}」{route_tag}"),
                    );
                }
                Err(err) => {
                    self.toast(ToastLevel::Error, format!("拉取远程覆写失败: {err:#}"));
                }
            },

            InternalEvent::RemoteOverrideUpdate { id, result } => match result {
                Ok((content, ext, via_proxy)) => {
                    let Ok(safe_id) = dirs::validate_safe_id(&id).map(str::to_string) else {
                        return true;
                    };
                    let Some(idx) = self
                        .override_cfg
                        .items
                        .iter()
                        .position(|item| item.id == safe_id)
                    else {
                        self.toast(ToastLevel::Warning, "待更新的远程覆写项已不存在");
                        return true;
                    };
                    let effective_ext = if self.override_cfg.items[idx].ext.trim().is_empty() {
                        ext
                    } else {
                        self.override_cfg.items[idx].ext.clone()
                    };
                    let path = dirs::resolve_existing_override_path(
                        &self.data_dir,
                        &safe_id,
                        &effective_ext,
                    );
                    let prev_content = fs::read_to_string(&path).ok();
                    if let Err(err) = dirs::atomic_write_str(&path, &content) {
                        self.toast(ToastLevel::Error, format!("写入远程覆写更新失败: {err:#}"));
                        return true;
                    }
                    self.override_cfg.items[idx].updated = Some(profile::now_unix_ms());
                    let item_name = self.override_cfg.items[idx].name.clone();
                    let _ = dirs::save_override_config(&self.data_dir, &self.override_cfg);

                    if self.is_override_active_for_current(&safe_id) {
                        if self.process_mgr.client().is_some() {
                            if let Err(err) = self.apply_compiled_config(false).await {
                                if let Some(prev) = prev_content {
                                    let _ = dirs::atomic_write_str(&path, &prev);
                                    let _ = self.compile_work_config();
                                }
                                self.toast(
                                    ToastLevel::Error,
                                    format!(
                                        "远程覆写「{item_name}」热重载失败，已回滚原文件: {err:#}"
                                    ),
                                );
                                return true;
                            }
                        } else {
                            let _ = self.compile_work_config();
                        }
                    }

                    {
                        let mut snap = self.snapshot.write();
                        if snap.editing_override_id.as_deref() == Some(safe_id.as_str()) {
                            snap.editing_override_yaml = Arc::new(content);
                            snap.editing_override_revision =
                                snap.editing_override_revision.wrapping_add(1);
                        }
                    }
                    self.sync_configs_to_snapshot();
                    let route_tag = if via_proxy {
                        "（经本地代理）"
                    } else {
                        ""
                    };
                    self.toast(
                        ToastLevel::Success,
                        format!("远程覆写「{item_name}」更新完成{route_tag}"),
                    );
                }
                Err(err) => {
                    self.toast(ToastLevel::Error, format!("更新远程覆写失败: {err:#}"));
                }
            },

            InternalEvent::CoreUpgradeFinished(res) => match res {
                Ok(CoreUpgradeOutcome::Upgraded) => {
                    if let Some(client) = self.process_mgr.client().cloned() {
                        tokio::time::sleep(Duration::from_millis(600)).await;
                        if client.get_version().await.is_ok() {
                            if !self.process_mgr.is_attached_external() {
                                self.managed_selections_reconciled = false;
                                self.last_observed_selector_nows.clear();
                                self.selection_generation =
                                    self.selection_generation.wrapping_add(1);
                            }
                            self.refresh_core_views(&client).await;
                            if !self.process_mgr.is_attached_external()
                                && !self.is_shutdown_requested()
                            {
                                self.reconcile_managed_selected_nodes(&client).await;
                            }
                        } else if !self.process_mgr.is_attached_external() {
                            let _ = self.apply_compiled_config(true).await;
                        }
                    }
                    let ver = self.snapshot.read().core_version.clone();
                    let status_channel = self.app_cfg.core.ui_channel();
                    {
                        let mut snap = self.snapshot.write();
                        snap.core_update.upgrading = false;
                        snap.core_update.last_error = None;
                        snap.core_update.status_channel = Some(status_channel);
                        snap.core_update.status_message = Some(format!("当前内核已升级 ({ver})"));
                    }
                    self.toast(
                        ToastLevel::Success,
                        format!("Mihomo 内核在线升级完成 ({ver})"),
                    );
                }
                Ok(CoreUpgradeOutcome::AlreadyLatest { version, .. }) => {
                    let status_channel = self.app_cfg.core.ui_channel();
                    let message = {
                        let mut snap = self.snapshot.write();
                        let ver = version
                            .as_deref()
                            .filter(|s| !s.is_empty())
                            .unwrap_or(snap.core_version.as_str());
                        let status_text = if ver.is_empty() {
                            "当前内核已是最新版本".to_string()
                        } else {
                            format!("当前内核已是最新版本 ({ver})")
                        };
                        snap.core_update.upgrading = false;
                        snap.core_update.last_error = None;
                        snap.core_update.status_channel = Some(status_channel);
                        snap.core_update.status_message = Some(status_text.clone());
                        status_text
                    };
                    self.toast(ToastLevel::Success, message);
                }
                Err(err) => {
                    let msg = format!("Mihomo 内核在线升级失败: {err:#}");
                    let status_channel = self.app_cfg.core.ui_channel();
                    {
                        let mut snap = self.snapshot.write();
                        snap.core_update.upgrading = false;
                        snap.core_update.last_error = Some(msg.clone());
                        snap.core_update.status_channel = Some(status_channel);
                        snap.core_update.status_message = None;
                    }
                    self.toast(ToastLevel::Error, msg);
                }
            },

            InternalEvent::ClashRsCoreStaged {
                source,
                source_gen,
                pinned_tag,
                result,
            } => match result {
                Ok(updater::ClashRsStageOutcome::AlreadyLatest { tag, version }) => {
                    if self.is_shutdown_requested() {
                        let mut snap = self.snapshot.write();
                        snap.core_update.installing_clash_rs = false;
                        snap.core_update.clash_rs_installing_tag = None;
                        return true;
                    }
                    let is_en = self.app_cfg.language == AppLanguage::EnUs;
                    if pinned_tag.is_some() && self.app_cfg.core != CoreVariant::ClashRs {
                        if self.process_mgr.is_attached_external() {
                            let msg = if is_en {
                                "Currently attached to an external core; stop it or restart before switching to Clash RS"
                                    .to_string()
                            } else {
                                "当前已附着到外部运行中的内核，请先停止外部内核或重启后再切换至 Clash RS"
                                    .to_string()
                            };
                            {
                                let mut snap = self.snapshot.write();
                                snap.core_update.installing_clash_rs = false;
                                snap.core_update.clash_rs_installing_tag = None;
                                snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                                snap.core_update.last_error = Some(msg.clone());
                                snap.core_update.status_message = None;
                            }
                            (self.repaint_notify)();
                            self.toast(ToastLevel::Warning, msg);
                            return true;
                        }

                        #[cfg(target_os = "macos")]
                        let mut clash_rs_auth_note: Option<String> = None;
                        #[cfg(target_os = "macos")]
                        if self.mihomo_cfg.tun.enable
                            && !self.process_mgr.is_attached_external()
                            && !platform::is_core_tun_authorized(
                                &self.data_dir,
                                CoreVariant::ClashRs,
                            )
                        {
                            self.toast(
                                ToastLevel::Info,
                                "正在请求为 Clash RS 内核授予 TUN 权限...",
                            );
                            let dir_for_grant = self.data_dir.clone();
                            match tokio::task::spawn_blocking(move || {
                                platform::grant_macos_core_privileges(
                                    &dir_for_grant,
                                    CoreVariant::ClashRs,
                                )
                            })
                            .await
                            {
                                Ok(Ok(_)) => {
                                    let _ = self.reload_healed_configs_after_macos_auth();
                                    self.sync_active_core_path_to_snapshot();
                                }
                                Ok(Err(err)) => {
                                    clash_rs_auth_note = Some(format!(
                                        "Clash RS 已就绪，但未完成 TUN 授权（暂以纯代理模式启动，如需 TUN 请点击顶栏「待授权」）：{err:#}"
                                    ));
                                }
                                Err(join_err) => {
                                    clash_rs_auth_note = Some(format!(
                                        "Clash RS 已就绪，但授权任务异常（暂以纯代理模式启动）：{join_err}"
                                    ));
                                }
                            }
                            if self.is_shutdown_requested() {
                                let mut snap = self.snapshot.write();
                                snap.core_update.installing_clash_rs = false;
                                snap.core_update.clash_rs_installing_tag = None;
                                return true;
                            }
                        }

                        let prev_core = self.app_cfg.core;
                        let prev_smart = self.app_cfg.enable_smart_core;
                        let prev_pinned = self.app_cfg.clash_rs_pinned_version.clone();
                        self.app_cfg.core = CoreVariant::ClashRs;
                        self.app_cfg.enable_smart_core = false;
                        self.app_cfg.clash_rs_pinned_version = pinned_tag.clone();
                        if let Err(err) = dirs::save_app_config(&self.data_dir, &self.app_cfg) {
                            self.app_cfg.core = prev_core;
                            self.app_cfg.enable_smart_core = prev_smart;
                            self.app_cfg.clash_rs_pinned_version = prev_pinned;
                            let msg = format!("{err:#}");
                            {
                                let mut snap = self.snapshot.write();
                                snap.core_update.installing_clash_rs = false;
                                snap.core_update.clash_rs_installing_tag = None;
                                snap.core_update.clash_rs_pinned_version =
                                    self.app_cfg.clash_rs_pinned_version.clone();
                                snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                                snap.core_update.last_error = Some(msg.clone());
                                snap.core_update.status_message = None;
                            }
                            (self.repaint_notify)();
                            self.toast(ToastLevel::Error, format!("保存 Clash RS 配置失败: {msg}"));
                            return true;
                        }
                        self.sync_configs_to_snapshot();
                        self.sync_active_core_path_to_snapshot();

                        match self.apply_compiled_config(true).await {
                            Ok(()) => {
                                self.sync_active_core_path_to_snapshot();
                                let status_text = if is_en {
                                    format!(
                                        "Switched to installed Clash RS {tag} ({})",
                                        source.repo_slug()
                                    )
                                } else {
                                    format!(
                                        "已切换至本地已安装的 Clash RS {tag} ({})",
                                        source.repo_slug()
                                    )
                                };
                                {
                                    let mut snap = self.snapshot.write();
                                    snap.core_update.installing_clash_rs = false;
                                    snap.core_update.clash_rs_installing_tag = None;
                                    snap.core_update.clash_rs_installed = true;
                                    snap.core_update.clash_rs_pinned_version =
                                        self.app_cfg.clash_rs_pinned_version.clone();
                                    snap.core_update.last_error = None;
                                    snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                                    snap.core_update.status_message = Some(status_text.clone());
                                }
                                (self.repaint_notify)();
                                self.warn_clash_rs_runtime_compat();
                                self.toast(ToastLevel::Success, status_text);
                                #[cfg(target_os = "macos")]
                                if let Some(note) = clash_rs_auth_note {
                                    self.toast(ToastLevel::Warning, note);
                                }
                                #[cfg(windows)]
                                if self.mihomo_cfg.tun.enable
                                    && !self.process_mgr.is_attached_external()
                                    && !platform::is_core_tun_authorized(
                                        &self.data_dir,
                                        CoreVariant::ClashRs,
                                    )
                                {
                                    self.toast(
                                        ToastLevel::Warning,
                                        "Clash RS 当前缺少管理员权限，已暂以纯代理模式启动（TUN 未启动）；请点击顶栏「待授权」或「以管理员身份重启」",
                                    );
                                }
                            }
                            Err(err) => {
                                let shutdown_hit = self.is_shutdown_requested();
                                let mut notes = vec![format!("{err:#}")];
                                self.app_cfg.core = prev_core;
                                self.app_cfg.enable_smart_core = prev_smart;
                                self.app_cfg.clash_rs_pinned_version = prev_pinned;
                                if let Err(save_err) =
                                    dirs::save_app_config(&self.data_dir, &self.app_cfg)
                                {
                                    notes.push(format!("配置回滚保存失败: {save_err:#}"));
                                }
                                self.sync_configs_to_snapshot();
                                self.sync_active_core_path_to_snapshot();
                                if shutdown_hit {
                                    let mut snap = self.snapshot.write();
                                    snap.core_update.installing_clash_rs = false;
                                    snap.core_update.clash_rs_installing_tag = None;
                                    return true;
                                }
                                let restart_ok = self.apply_compiled_config(true).await.is_ok();
                                let msg = notes.join("；");
                                {
                                    let mut snap = self.snapshot.write();
                                    snap.core_update.installing_clash_rs = false;
                                    snap.core_update.clash_rs_installing_tag = None;
                                    snap.core_update.clash_rs_pinned_version =
                                        self.app_cfg.clash_rs_pinned_version.clone();
                                    snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                                    snap.core_update.status_message = None;
                                    if !restart_ok {
                                        snap.core_running = false;
                                    }
                                    snap.core_update.last_error = Some(format!(
                                        "Clash RS {tag} 启动失败，已回滚至 {}: {msg}",
                                        prev_core.executable_stem()
                                    ));
                                }
                                (self.repaint_notify)();
                                self.toast(
                                    ToastLevel::Error,
                                    format!("Clash RS 启动失败，已自动回滚: {msg}"),
                                );
                            }
                        }
                        return true;
                    }

                    if self.app_cfg.clash_rs_pinned_version != pinned_tag {
                        let prev_pinned = self.app_cfg.clash_rs_pinned_version.clone();
                        self.app_cfg.clash_rs_pinned_version = pinned_tag.clone();
                        if let Err(err) = dirs::save_app_config(&self.data_dir, &self.app_cfg) {
                            self.app_cfg.clash_rs_pinned_version = prev_pinned;
                            tracing::warn!(
                                error = %err,
                                "failed to persist updated clashRsPinnedVersion"
                            );
                        } else {
                            self.sync_configs_to_snapshot();
                        }
                    }

                    let active_is_clash_rs = self.app_cfg.core.is_clash_rs();
                    let status_text = if pinned_tag.is_some() {
                        if is_en {
                            format!(
                                "Already running Clash RS {version} ({})",
                                source.repo_slug()
                            )
                        } else {
                            format!("当前已是 Clash RS {version} ({})", source.repo_slug())
                        }
                    } else if active_is_clash_rs {
                        if is_en {
                            format!(
                                "Clash RS core is already up to date ({version} · {})",
                                source.repo_slug()
                            )
                        } else {
                            format!(
                                "当前 Clash RS 内核已是最新版本 ({version} · {})",
                                source.repo_slug()
                            )
                        }
                    } else if is_en {
                        format!(
                            "Installed Clash RS is already up to date ({version}); click Activate Clash RS to switch"
                        )
                    } else {
                        format!(
                            "已安装的 Clash RS 已是最新版本 ({version})，可直接点击「切换至 Clash RS」启用"
                        )
                    };
                    {
                        let mut snap = self.snapshot.write();
                        snap.core_update.installing_clash_rs = false;
                        snap.core_update.clash_rs_installing_tag = None;
                        snap.core_update.clash_rs_installed = true;
                        snap.core_update.clash_rs_pinned_version =
                            self.app_cfg.clash_rs_pinned_version.clone();
                        if pinned_tag.is_none()
                            && snap.app_config.clash_rs_source == source
                            && self.clash_rs_source_gen.load(Ordering::Acquire) == source_gen
                        {
                            snap.core_update.latest_clash_rs = if tag.eq_ignore_ascii_case("latest")
                            {
                                Some(version.clone())
                            } else {
                                Some(tag)
                            };
                        }
                        snap.core_update.last_error = None;
                        snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                        snap.core_update.status_message = Some(status_text.clone());
                    }
                    (self.repaint_notify)();
                    self.toast(ToastLevel::Success, status_text);
                }
                Ok(updater::ClashRsStageOutcome::Staged(staged)) => {
                    if self.is_shutdown_requested() {
                        let _ = std::fs::remove_file(&staged.tmp_path);
                        let mut snap = self.snapshot.write();
                        snap.core_update.installing_clash_rs = false;
                        snap.core_update.clash_rs_installing_tag = None;
                        return true;
                    }
                    if self.process_mgr.is_attached_external() {
                        let _ = std::fs::remove_file(&staged.tmp_path);
                        let msg =
                            "当前已附着到外部运行中的内核，请先停止外部内核或重启后再安装并切换至 Clash RS"
                                .to_string();
                        {
                            let mut snap = self.snapshot.write();
                            snap.core_update.installing_clash_rs = false;
                            snap.core_update.clash_rs_installing_tag = None;
                            snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                            snap.core_update.last_error = Some(msg.clone());
                            snap.core_update.status_message = None;
                        }
                        (self.repaint_notify)();
                        self.toast(ToastLevel::Warning, msg);
                        return true;
                    }

                    let prev_core = self.app_cfg.core;
                    let prev_smart = self.app_cfg.enable_smart_core;
                    let prev_pinned = self.app_cfg.clash_rs_pinned_version.clone();
                    #[cfg(target_os = "macos")]
                    let prev_was_setuid =
                        platform::is_macos_binary_setuid_root(&staged.target_path);
                    let installed_tag = staged.tag.clone();

                    if let Some(guard) = self.streams_guard.take() {
                        guard.stop();
                    }
                    self.process_mgr.stop_managed().await;
                    self.sync_active_core_pid_and_sample_mem();

                    if self.is_shutdown_requested() {
                        let _ = std::fs::remove_file(&staged.tmp_path);
                        let mut snap = self.snapshot.write();
                        snap.core_update.installing_clash_rs = false;
                        snap.core_update.clash_rs_installing_tag = None;
                        return true;
                    }

                    let had_backup = match updater::commit_staged_core_binary(&staged).await {
                        Ok(had_bak) => had_bak,
                        Err(err) => {
                            let msg = format!("{err:#}");
                            let restart_ok = self.apply_compiled_config(true).await.is_ok();
                            {
                                let mut snap = self.snapshot.write();
                                snap.core_update.installing_clash_rs = false;
                                snap.core_update.clash_rs_installing_tag = None;
                                snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                                snap.core_update.last_error = Some(msg.clone());
                                snap.core_update.status_message = None;
                                if !restart_ok {
                                    snap.core_running = false;
                                }
                            }
                            (self.repaint_notify)();
                            self.toast(ToastLevel::Error, format!("安装 Clash RS 失败: {msg}"));
                            return true;
                        }
                    };

                    #[cfg(target_os = "macos")]
                    let mut clash_rs_auth_note: Option<String> = None;
                    #[cfg(target_os = "macos")]
                    if self.mihomo_cfg.tun.enable
                        && !self.process_mgr.is_attached_external()
                        && !platform::is_core_tun_authorized(&self.data_dir, CoreVariant::ClashRs)
                    {
                        self.toast(
                            ToastLevel::Info,
                            "正在请求为新安装的 Clash RS 内核授予 TUN 权限...",
                        );
                        let dir_for_grant = self.data_dir.clone();
                        match tokio::task::spawn_blocking(move || {
                            platform::grant_macos_core_privileges(
                                &dir_for_grant,
                                CoreVariant::ClashRs,
                            )
                        })
                        .await
                        {
                            Ok(Ok(_)) => {
                                let _ = self.reload_healed_configs_after_macos_auth();
                                self.sync_active_core_path_to_snapshot();
                            }
                            Ok(Err(err)) => {
                                clash_rs_auth_note = Some(format!(
                                    "Clash RS 已安装，但未完成 TUN 授权（暂以纯代理模式启动，如需 TUN 请点击顶栏「待授权」）：{err:#}"
                                ));
                            }
                            Err(join_err) => {
                                clash_rs_auth_note = Some(format!(
                                    "Clash RS 已安装，但授权任务异常（暂以纯代理模式启动）：{join_err}"
                                ));
                            }
                        }
                        if self.is_shutdown_requested() {
                            updater::cleanup_core_binary_backup(&staged);
                            let mut snap = self.snapshot.write();
                            snap.core_update.installing_clash_rs = false;
                            snap.core_update.clash_rs_installing_tag = None;
                            return true;
                        }
                    }

                    self.app_cfg.core = CoreVariant::ClashRs;
                    self.app_cfg.enable_smart_core = false;
                    self.app_cfg.clash_rs_pinned_version = pinned_tag.clone();
                    if let Err(err) = dirs::save_app_config(&self.data_dir, &self.app_cfg) {
                        let rollback_err = if had_backup {
                            updater::rollback_core_binary_backup(&staged).await.err()
                        } else {
                            let _ = updater::remove_file_with_retry(&staged.target_path).await;
                            None
                        };
                        self.app_cfg.core = prev_core;
                        self.app_cfg.enable_smart_core = prev_smart;
                        self.app_cfg.clash_rs_pinned_version = prev_pinned;
                        let restart_ok = if !self.is_shutdown_requested() {
                            self.apply_compiled_config(true).await.is_ok()
                        } else {
                            false
                        };
                        let msg = match rollback_err {
                            Some(rb_err) => format!("{err:#}；二进制回滚失败: {rb_err:#}"),
                            None => format!("{err:#}"),
                        };
                        {
                            let mut snap = self.snapshot.write();
                            snap.core_update.installing_clash_rs = false;
                            snap.core_update.clash_rs_installing_tag = None;
                            snap.core_update.clash_rs_pinned_version =
                                self.app_cfg.clash_rs_pinned_version.clone();
                            snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                            snap.core_update.last_error = Some(msg.clone());
                            snap.core_update.status_message = None;
                            if !restart_ok {
                                snap.core_running = false;
                            }
                        }
                        (self.repaint_notify)();
                        self.toast(ToastLevel::Error, format!("保存 Clash RS 配置失败: {msg}"));
                        return true;
                    }
                    self.sync_configs_to_snapshot();
                    self.sync_active_core_path_to_snapshot();

                    match self.apply_compiled_config(true).await {
                        Ok(()) => {
                            updater::cleanup_core_binary_backup(&staged);
                            self.sync_active_core_path_to_snapshot();
                            #[cfg(target_os = "macos")]
                            let new_is_elevated = self.snapshot.read().metrics.is_elevated;
                            {
                                let mut snap = self.snapshot.write();
                                snap.core_update.installing_clash_rs = false;
                                snap.core_update.clash_rs_installing_tag = None;
                                snap.core_update.clash_rs_installed = true;
                                snap.core_update.clash_rs_pinned_version =
                                    self.app_cfg.clash_rs_pinned_version.clone();
                                if pinned_tag.is_none()
                                    && snap.app_config.clash_rs_source == source
                                    && self.clash_rs_source_gen.load(Ordering::Acquire)
                                        == source_gen
                                {
                                    if installed_tag == "latest" {
                                        let smoke_ver = staged
                                            .smoke_version
                                            .trim()
                                            .strip_prefix("clash-rs ")
                                            .or_else(|| {
                                                staged.smoke_version.trim().strip_prefix("clash-rs")
                                            })
                                            .map(|s| s.trim().trim_start_matches('-').trim())
                                            .filter(|s| !s.is_empty())
                                            .map(str::to_string);
                                        if let Some(ver) = smoke_ver {
                                            snap.core_update.latest_clash_rs = Some(ver);
                                        }
                                    } else {
                                        snap.core_update.latest_clash_rs =
                                            Some(installed_tag.clone());
                                    }
                                }
                                snap.core_update.last_error = None;
                                snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                                let is_en = self.app_cfg.language == AppLanguage::EnUs;
                                snap.core_update.status_message = Some(if is_en {
                                    format!(
                                        "Installed & switched to Clash RS {installed_tag} ({})",
                                        source.repo_slug()
                                    )
                                } else {
                                    format!(
                                        "已安装并切换至 Clash RS {installed_tag} ({})",
                                        source.repo_slug()
                                    )
                                });
                            }
                            (self.repaint_notify)();
                            self.warn_clash_rs_runtime_compat();
                            let is_en = self.app_cfg.language == AppLanguage::EnUs;
                            self.toast(
                                ToastLevel::Success,
                                if is_en {
                                    format!("Installed & switched to Clash RS {installed_tag}")
                                } else {
                                    format!("已安装并切换至 Clash RS {installed_tag}")
                                },
                            );
                            #[cfg(target_os = "macos")]
                            if let Some(note) = clash_rs_auth_note {
                                self.toast(ToastLevel::Warning, note);
                            } else if prev_was_setuid && !new_is_elevated {
                                self.toast(
                                    ToastLevel::Warning,
                                    "Clash RS 二进制已更新，如需 TUN 请重新授权内核权限",
                                );
                            }
                            #[cfg(windows)]
                            if self.mihomo_cfg.tun.enable
                                && !self.process_mgr.is_attached_external()
                                && !platform::is_core_tun_authorized(
                                    &self.data_dir,
                                    CoreVariant::ClashRs,
                                )
                            {
                                self.toast(
                                    ToastLevel::Warning,
                                    "Clash RS 当前缺少管理员权限，已暂以纯代理模式启动（TUN 未启动）；请点击顶栏「待授权」或「以管理员身份重启」",
                                );
                            }
                        }
                        Err(err) => {
                            let shutdown_hit = self.is_shutdown_requested();
                            let mut notes = vec![format!("{err:#}")];
                            if had_backup {
                                if let Err(rb_err) =
                                    updater::rollback_core_binary_backup(&staged).await
                                {
                                    notes.push(format!("二进制回滚失败: {rb_err:#}"));
                                }
                            } else {
                                let _ = updater::remove_file_with_retry(&staged.target_path).await;
                            }
                            self.app_cfg.core = prev_core;
                            self.app_cfg.enable_smart_core = prev_smart;
                            self.app_cfg.clash_rs_pinned_version = prev_pinned;
                            if let Err(save_err) =
                                dirs::save_app_config(&self.data_dir, &self.app_cfg)
                            {
                                notes.push(format!("配置回滚保存失败: {save_err:#}"));
                            }
                            self.sync_configs_to_snapshot();
                            self.sync_active_core_path_to_snapshot();
                            if shutdown_hit {
                                let mut snap = self.snapshot.write();
                                snap.core_update.installing_clash_rs = false;
                                snap.core_update.clash_rs_installing_tag = None;
                                return true;
                            }
                            let restart_ok = self.apply_compiled_config(true).await.is_ok();
                            let msg = notes.join("；");
                            {
                                let mut snap = self.snapshot.write();
                                snap.core_update.installing_clash_rs = false;
                                snap.core_update.clash_rs_installing_tag = None;
                                snap.core_update.clash_rs_pinned_version =
                                    self.app_cfg.clash_rs_pinned_version.clone();
                                snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                                snap.core_update.status_message = None;
                                if !restart_ok {
                                    snap.core_running = false;
                                }
                                snap.core_update.last_error = Some(format!(
                                    "Clash RS {installed_tag} 启动失败，已回滚至 {}: {msg}",
                                    prev_core.executable_stem()
                                ));
                            }
                            (self.repaint_notify)();
                            self.toast(
                                ToastLevel::Error,
                                format!("Clash RS 启动失败，已自动回滚: {msg}"),
                            );
                        }
                    }
                }
                Err(err) => {
                    let msg = format!("{err:#}");
                    {
                        let mut snap = self.snapshot.write();
                        snap.core_update.installing_clash_rs = false;
                        snap.core_update.clash_rs_installing_tag = None;
                        snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                        snap.core_update.last_error = Some(msg.clone());
                        snap.core_update.status_message = None;
                    }
                    (self.repaint_notify)();
                    self.toast(
                        ToastLevel::Error,
                        format!("下载或校验 Clash RS 失败: {msg}"),
                    );
                }
            },

            InternalEvent::SpecificCoreStaged { tag, result } => match result {
                Ok(staged) => {
                    if self.is_shutdown_requested() {
                        let _ = std::fs::remove_file(&staged.tmp_path);
                        self.snapshot.write().core_update.installing_tag = None;
                        return true;
                    }
                    if self.process_mgr.is_attached_external() {
                        let _ = std::fs::remove_file(&staged.tmp_path);
                        let msg =
                            "当前已附着到外部运行中的内核，请先停止外部内核或重启后再安装指定历史版本"
                                .to_string();
                        {
                            let mut snap = self.snapshot.write();
                            snap.core_update.installing_tag = None;
                            snap.core_update.status_channel = Some(CoreVariant::Mihomo);
                            snap.core_update.last_error = Some(msg.clone());
                            snap.core_update.status_message = None;
                        }
                        (self.repaint_notify)();
                        self.toast(ToastLevel::Warning, msg);
                        return true;
                    }

                    let prev_core = self.app_cfg.core;
                    let prev_smart = self.app_cfg.enable_smart_core;
                    let prev_specific = self.app_cfg.specific_core_version.clone();

                    // Stop managed core first so Windows releases file locks on `mihomo-specific.exe`
                    if let Some(guard) = self.streams_guard.take() {
                        guard.stop();
                    }
                    self.process_mgr.stop_managed().await;
                    self.sync_active_core_pid_and_sample_mem();

                    if self.is_shutdown_requested() {
                        let _ = std::fs::remove_file(&staged.tmp_path);
                        self.snapshot.write().core_update.installing_tag = None;
                        return true;
                    }

                    let had_backup = match updater::commit_staged_core_binary(&staged).await {
                        Ok(had_bak) => had_bak,
                        Err(err) => {
                            let msg = format!("{err:#}");
                            let restart_ok = self.apply_compiled_config(true).await.is_ok();
                            {
                                let mut snap = self.snapshot.write();
                                snap.core_update.installing_tag = None;
                                snap.core_update.status_channel = Some(CoreVariant::Mihomo);
                                snap.core_update.last_error = Some(msg.clone());
                                snap.core_update.status_message = None;
                                if !restart_ok {
                                    snap.core_running = false;
                                }
                            }
                            self.toast(
                                ToastLevel::Error,
                                format!("安装指定内核 {tag} 失败: {msg}"),
                            );
                            return true;
                        }
                    };

                    self.app_cfg.specific_core_version = Some(tag.clone());
                    self.app_cfg.core = CoreVariant::MihomoSpecific;
                    self.app_cfg.enable_smart_core = false;
                    if let Err(err) = dirs::save_app_config(&self.data_dir, &self.app_cfg) {
                        let rollback_err = if had_backup {
                            updater::rollback_core_binary_backup(&staged).await.err()
                        } else {
                            let _ = updater::remove_file_with_retry(&staged.target_path).await;
                            None
                        };
                        self.app_cfg.core = prev_core;
                        self.app_cfg.enable_smart_core = prev_smart;
                        self.app_cfg.specific_core_version = prev_specific;
                        let restart_ok = if !self.is_shutdown_requested() {
                            self.apply_compiled_config(true).await.is_ok()
                        } else {
                            false
                        };
                        let msg = match rollback_err {
                            Some(rb_err) => format!("{err:#}；二进制回滚失败: {rb_err:#}"),
                            None => format!("{err:#}"),
                        };
                        {
                            let mut snap = self.snapshot.write();
                            snap.core_update.installing_tag = None;
                            snap.core_update.status_channel = Some(CoreVariant::Mihomo);
                            snap.core_update.last_error = Some(msg.clone());
                            snap.core_update.status_message = None;
                            if !restart_ok {
                                snap.core_running = false;
                            }
                        }
                        self.toast(ToastLevel::Error, format!("保存指定内核配置失败: {msg}"));
                        return true;
                    }
                    self.sync_configs_to_snapshot();
                    self.sync_active_core_path_to_snapshot();

                    match self.apply_compiled_config(true).await {
                        Ok(()) => {
                            updater::cleanup_core_binary_backup(&staged);
                            self.sync_active_core_path_to_snapshot();
                            {
                                let mut snap = self.snapshot.write();
                                snap.core_update.installing_tag = None;
                                snap.core_update.specific_version = Some(tag.clone());
                                snap.core_update.last_error = None;
                                snap.core_update.status_channel = Some(CoreVariant::Mihomo);
                                snap.core_update.status_message = Some(format!(
                                    "已切换至指定版本 {tag} ({})",
                                    staged.smoke_version
                                ));
                            }
                            self.toast(
                                ToastLevel::Success,
                                format!("已安装并切换至 Mihomo {tag} (mihomo-specific)"),
                            );
                        }
                        Err(err) => {
                            let shutdown_hit = self.is_shutdown_requested();
                            let mut notes = vec![format!("{err:#}")];
                            if had_backup {
                                if let Err(rb_err) =
                                    updater::rollback_core_binary_backup(&staged).await
                                {
                                    notes.push(format!("二进制回滚失败: {rb_err:#}"));
                                }
                            } else {
                                let _ = updater::remove_file_with_retry(&staged.target_path).await;
                            }
                            self.app_cfg.core = prev_core;
                            self.app_cfg.enable_smart_core = prev_smart;
                            self.app_cfg.specific_core_version = prev_specific;
                            if let Err(save_err) =
                                dirs::save_app_config(&self.data_dir, &self.app_cfg)
                            {
                                notes.push(format!("配置回滚保存失败: {save_err:#}"));
                            }
                            self.sync_configs_to_snapshot();
                            self.sync_active_core_path_to_snapshot();
                            if shutdown_hit {
                                self.snapshot.write().core_update.installing_tag = None;
                                return true;
                            }
                            let restart_ok = self.apply_compiled_config(true).await.is_ok();

                            let msg = notes.join("；");
                            {
                                let mut snap = self.snapshot.write();
                                snap.core_update.installing_tag = None;
                                snap.core_update.status_channel = Some(CoreVariant::Mihomo);
                                snap.core_update.last_error = Some(msg.clone());
                                snap.core_update.status_message = None;
                                if !restart_ok {
                                    snap.core_running = false;
                                }
                            }
                            self.toast(
                                ToastLevel::Error,
                                format!("启动 Mihomo {tag} 失败，已自动回滚旧内核: {msg}"),
                            );
                        }
                    }
                }
                Err(err) => {
                    let msg = format!("{err:#}");
                    {
                        let mut snap = self.snapshot.write();
                        snap.core_update.installing_tag = None;
                        snap.core_update.status_channel = Some(CoreVariant::Mihomo);
                        snap.core_update.last_error = Some(msg.clone());
                        snap.core_update.status_message = None;
                    }
                    self.toast(
                        ToastLevel::Error,
                        format!("下载或验证 Mihomo {tag} 失败: {msg}"),
                    );
                }
            },

            InternalEvent::AppUpdateTimerTick => {
                if !self.is_shutdown_requested()
                    && self.app_cfg.auto_check_update
                    && self.app_cfg.update_check_interval != UpdateCheckInterval::Never
                {
                    self.trigger_app_update_check(false);
                }
            }

            InternalEvent::AppUpdateChecked { manual, result } => match result {
                Ok(checked) => {
                    let latest_ver = checked.manifest.version.clone();
                    let latest_norm = latest_ver.trim().trim_start_matches('v');
                    let ignored_norm = self
                        .app_cfg
                        .ignored_update_version
                        .trim()
                        .trim_start_matches('v');
                    let is_ignored =
                        !ignored_norm.is_empty() && ignored_norm.eq_ignore_ascii_case(latest_norm);
                    let is_newer = checked.is_newer;
                    let has_asset = checked.asset.is_some();
                    let is_en = self.app_cfg.language == AppLanguage::EnUs;
                    let checked_ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0);
                    {
                        let mut snap = self.snapshot.write();
                        snap.app_update.latest_version = Some(latest_ver.clone());
                        snap.app_update.release_tag = Some(checked.release_tag.clone());
                        snap.app_update.release_date = checked.manifest.release_date.clone();
                        snap.app_update.release_url = Some(checked.release_url.clone());
                        snap.app_update.release_notes = if is_newer {
                            checked.release_notes.clone()
                        } else {
                            None
                        };
                        snap.app_update.asset_name = checked.asset.as_ref().map(|a| a.url.clone());
                        snap.app_update.asset_size =
                            checked.asset.as_ref().map(|a| a.size).unwrap_or(0);
                        snap.app_update.downloaded_bytes = 0;
                        snap.app_update.downloaded_path = None;
                        snap.app_update.sha256_verified = false;
                        snap.app_update.last_error = None;
                        snap.app_update.last_checked_unix_ms = checked_ms;
                        snap.app_update.last_check_was_manual = manual;
                        if is_newer {
                            snap.app_update.status = AppUpdateStatus::Available;
                            snap.app_update.status_message = Some(if has_asset {
                                if is_en {
                                    format!("Update v{latest_ver} available for download")
                                } else {
                                    format!("发现新版本 v{latest_ver}，可一键下载校验更新")
                                }
                            } else if is_en {
                                format!("Update v{latest_ver} available on GitHub Releases")
                            } else {
                                format!("发现新版本 v{latest_ver}，请前往发布页下载")
                            });
                            if manual || !is_ignored {
                                snap.app_update.popup_seq =
                                    snap.app_update.popup_seq.saturating_add(1);
                            }
                        } else {
                            snap.app_update.status = AppUpdateStatus::UpToDate;
                            snap.app_update.status_message = Some(if is_en {
                                format!("Already up to date (v{})", self.display_version)
                            } else {
                                format!("当前已是最新版本 v{}", self.display_version)
                            });
                        }
                    }
                    self.pending_app_update = Some(checked);
                    (self.repaint_notify)();

                    if !is_newer && manual {
                        self.toast(
                            ToastLevel::Success,
                            if is_en {
                                format!("Already up to date (v{})", self.display_version)
                            } else {
                                format!("当前已是最新版本 v{}", self.display_version)
                            },
                        );
                    }
                }
                Err(err) => {
                    let msg = format!("{err:#}");
                    let is_en = self.app_cfg.language == AppLanguage::EnUs;
                    if manual {
                        {
                            let mut snap = self.snapshot.write();
                            snap.app_update.status = AppUpdateStatus::Error;
                            snap.app_update.last_error = Some(msg.clone());
                            snap.app_update.status_message = None;
                        }
                        self.toast(
                            ToastLevel::Error,
                            if is_en {
                                format!("Failed to check for updates: {msg}")
                            } else {
                                format!("检查应用更新失败: {msg}")
                            },
                        );
                    } else {
                        tracing::debug!(error = %msg, "quiet scheduled app update check failed");
                        {
                            let mut snap = self.snapshot.write();
                            if snap.app_update.status == AppUpdateStatus::Checking {
                                snap.app_update.status = AppUpdateStatus::Idle;
                                snap.app_update.status_message = None;
                            }
                        }
                        (self.repaint_notify)();
                    }
                }
            },

            InternalEvent::AppUpdateDownloaded {
                path,
                is_windows_nsis,
            } => {
                if self.is_shutdown_requested() {
                    return true;
                }
                let is_en = self.app_cfg.language == AppLanguage::EnUs;
                let file_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("installer")
                    .to_string();

                #[cfg(windows)]
                if is_windows_nsis {
                    {
                        let mut snap = self.snapshot.write();
                        snap.app_update.status = AppUpdateStatus::Installing;
                        snap.app_update.downloaded_path = Some(path.clone());
                        snap.app_update.sha256_verified = true;
                        snap.app_update.last_error = None;
                        snap.app_update.status_message = Some(
                            if is_en {
                                "Triple SHA-256 verified. Requesting elevation for silent upgrade..."
                            } else {
                                "三方 SHA-256 校验通过，正在请求授权并静默升级..."
                            }
                            .to_string(),
                        );
                    }
                    (self.repaint_notify)();

                    let installer_path = path.clone();
                    let launch_res = tokio::task::spawn_blocking(move || {
                        updater::launch_windows_nsis_installer(&installer_path)
                    })
                    .await;

                    match launch_res {
                        Ok(Ok(())) => {
                            if let Some(guard) = self.streams_guard.take() {
                                guard.stop();
                            }
                            self.process_mgr.stop_managed().await;
                            self.sync_active_core_pid_and_sample_mem();
                            {
                                let mut snap = self.snapshot.write();
                                snap.core_running = false;
                                snap.quit_requested = true;
                            }
                            (self.repaint_notify)();
                            return false;
                        }
                        Ok(Err(err)) => {
                            let msg = format!("{err:#}");
                            {
                                let mut snap = self.snapshot.write();
                                snap.app_update.status = AppUpdateStatus::ReadyManual;
                                snap.app_update.last_error = Some(msg.clone());
                                snap.app_update.status_message = Some(
                                    if is_en {
                                        "Could not launch the installer automatically. Click \"Open Installer\" to upgrade manually."
                                    } else {
                                        "无法自动启动安装程序，请点击「打开安装包」手动升级"
                                    }
                                    .to_string(),
                                );
                            }
                            self.toast(ToastLevel::Warning, msg);
                            return true;
                        }
                        Err(join_err) => {
                            let msg = if is_en {
                                format!("Failed to spawn update installer task: {join_err}")
                            } else {
                                format!("启动更新安装程序后台任务异常: {join_err}")
                            };
                            {
                                let mut snap = self.snapshot.write();
                                snap.app_update.status = AppUpdateStatus::ReadyManual;
                                snap.app_update.last_error = Some(msg.clone());
                                snap.app_update.status_message = Some(
                                    if is_en {
                                        "Could not launch the installer automatically. Click \"Open Installer\" to upgrade manually."
                                    } else {
                                        "无法自动启动安装程序，请点击「打开安装包」手动升级"
                                    }
                                    .to_string(),
                                );
                            }
                            self.toast(ToastLevel::Warning, msg);
                            return true;
                        }
                    }
                }

                #[cfg(not(windows))]
                let _ = is_windows_nsis;

                #[cfg(target_os = "macos")]
                if updater::is_macos_auto_open_installer(&path) {
                    {
                        let mut snap = self.snapshot.write();
                        snap.app_update.status = AppUpdateStatus::Installing;
                        snap.app_update.downloaded_path = Some(path.clone());
                        snap.app_update.sha256_verified = true;
                        snap.app_update.last_error = None;
                        snap.app_update.status_message = Some(
                            if is_en {
                                "Triple SHA-256 verified. Opening installer automatically..."
                            } else {
                                "更新包已通过三方 SHA-256 校验，正在自动打开安装包..."
                            }
                            .to_string(),
                        );
                    }
                    (self.repaint_notify)();

                    let updates_dir = self.data_dir.join("updates");
                    let mut shutdown_rx = self.shutdown_req_rx.clone();
                    let open_outcome = tokio::select! {
                        biased;
                        Ok(_) = shutdown_rx.wait_for(|&requested| requested) => None,
                        res = tokio::time::timeout(
                            Duration::from_secs(10),
                            updater::open_verified_macos_installer_async(&updates_dir, &path),
                        ) => Some(res),
                    };

                    if self.is_shutdown_requested() {
                        return true;
                    }

                    match open_outcome {
                        Some(Ok(Ok(()))) => {
                            {
                                let mut snap = self.snapshot.write();
                                snap.app_update.status = AppUpdateStatus::ReadyManual;
                                snap.app_update.last_error = None;
                                snap.app_update.status_message = Some(
                                    if is_en {
                                        "Triple SHA-256 verified and installer opened automatically. Follow the window prompt to complete the update."
                                    } else {
                                        "更新包已通过三方 SHA-256 校验并已自动打开安装包，请按窗口提示完成替换升级"
                                    }
                                    .to_string(),
                                );
                            }
                            self.toast(
                                ToastLevel::Success,
                                if is_en {
                                    format!("Update verified and installer opened: {file_name}")
                                } else {
                                    format!("更新包校验通过，已自动打开安装包: {file_name}")
                                },
                            );
                        }
                        Some(Ok(Err(err))) => {
                            let msg = format!("{err:#}");
                            {
                                let mut snap = self.snapshot.write();
                                snap.app_update.status = AppUpdateStatus::ReadyManual;
                                snap.app_update.last_error = Some(msg.clone());
                                snap.app_update.status_message = Some(
                                    if is_en {
                                        "Package verified, but auto-open failed. Click \"Open Installer\" to upgrade manually."
                                    } else {
                                        "更新包已通过三方 SHA-256 校验，但自动打开失败，请点击「打开安装包」手动升级"
                                    }
                                    .to_string(),
                                );
                            }
                            self.toast(
                                ToastLevel::Warning,
                                if is_en {
                                    format!(
                                        "Package verified, failed to auto-open installer: {msg}"
                                    )
                                } else {
                                    format!("更新包已校验通过，自动打开安装包失败: {msg}")
                                },
                            );
                        }
                        Some(Err(_elapsed)) => {
                            let msg = if is_en {
                                "Timed out waiting for macOS to open the installer (10s)."
                                    .to_string()
                            } else {
                                "调用系统自动打开安装包超时（10s）".to_string()
                            };
                            {
                                let mut snap = self.snapshot.write();
                                snap.app_update.status = AppUpdateStatus::ReadyManual;
                                snap.app_update.last_error = Some(msg.clone());
                                snap.app_update.status_message = Some(
                                    if is_en {
                                        "Package verified, but auto-open timed out. Click \"Open Installer\" to upgrade manually."
                                    } else {
                                        "更新包已通过三方 SHA-256 校验，自动打开超时，请点击「打开安装包」手动升级"
                                    }
                                    .to_string(),
                                );
                            }
                            self.toast(ToastLevel::Warning, msg);
                        }
                        None => {}
                    }
                    return true;
                }

                {
                    let mut snap = self.snapshot.write();
                    snap.app_update.status = AppUpdateStatus::ReadyManual;
                    snap.app_update.downloaded_path = Some(path.clone());
                    snap.app_update.sha256_verified = true;
                    snap.app_update.last_error = None;
                    snap.app_update.status_message = Some(
                        if is_en {
                            "Triple SHA-256 verified. Click \"Open Installer\" to complete the update."
                        } else {
                            "更新包已通过三方 SHA-256 校验，请点击「打开安装包」完成替换升级"
                        }
                        .to_string(),
                    );
                }
                self.toast(
                    ToastLevel::Success,
                    if is_en {
                        format!("Update package downloaded and verified: {file_name}")
                    } else {
                        format!("更新包已下载并校验通过: {file_name}")
                    },
                );
            }

            InternalEvent::AppUpdateDownloadFailed(msg) => {
                {
                    let mut snap = self.snapshot.write();
                    snap.app_update.status = AppUpdateStatus::Error;
                    snap.app_update.sha256_verified = false;
                    snap.app_update.last_error = Some(msg.clone());
                    snap.app_update.status_message = None;
                }
                self.toast(ToastLevel::Error, format!("下载或校验更新包失败: {msg}"));
            }

            InternalEvent::PersistSelectedNode {
                group,
                proxy,
                profile_key,
                generation,
            } => {
                if !self.process_mgr.is_attached_external()
                    && self.active_profile_selection_key() == profile_key
                    && self.selection_generation == generation
                {
                    self.record_selected_node(&group, &proxy);
                }
            }

            InternalEvent::DelayedInitialRefresh => {
                if !self.is_shutdown_requested() {
                    if let Some(client) = self.process_mgr.client().cloned() {
                        if !self.process_mgr.is_attached_external() {
                            // Pause external-change syncing while refreshing hydrated providers so
                            // newly populated provider defaults never overwrite saved selections
                            // before replay runs.
                            self.managed_selections_reconciled = false;
                        }
                        self.refresh_core_views(&client).await;
                        if !self.process_mgr.is_attached_external() && !self.is_shutdown_requested()
                        {
                            self.reconcile_managed_selected_nodes(&client).await;
                        }
                    }
                }
            }

            InternalEvent::MacosBootNetworkReady(gen_id) => {
                if !matches!(self.macos_boot_route_watcher, Some((active, _)) if active == gen_id) {
                    return true;
                }
                self.macos_boot_route_watcher = None;
                let core_op_busy = {
                    let snap = self.snapshot.read();
                    snap.core_update.upgrading
                        || snap.core_update.installing_clash_rs
                        || snap.core_update.installing_tag.is_some()
                        || snap.core_update.clash_rs_installing_tag.is_some()
                };
                if !self.is_shutdown_requested()
                    && !core_op_busy
                    && !self.process_mgr.is_attached_external()
                    && self.mihomo_cfg.tun.enable
                    && self.effective_is_elevated()
                    && self.process_mgr.client().is_some()
                {
                    tracing::info!(
                        "macOS physical default route is now available; reloading managed TUN core once"
                    );
                    if let Err(err) = self.apply_compiled_config(true).await {
                        tracing::warn!(
                            error = ?err,
                            "one-shot macOS boot TUN core recovery reload failed"
                        );
                    } else if !self.is_shutdown_requested() {
                        let is_en = self.app_cfg.language == AppLanguage::EnUs;
                        self.toast(
                            ToastLevel::Info,
                            if is_en {
                                "System network ready after startup; reloaded core to restore TUN"
                            } else {
                                "检测到系统网络已就绪，已自动重载内核恢复 TUN 连接"
                            },
                        );
                    }
                }
            }
        }
        true
    }

    async fn set_outbound_mode(&mut self, mode: OutboundMode) {
        let prev_mode = self.mihomo_cfg.mode;
        let prev_live_mode = self.live_outbound_mode;
        self.mihomo_cfg.mode = mode;
        if let Err(err) = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg) {
            self.mihomo_cfg.mode = prev_mode;
            self.toast(ToastLevel::Error, format!("保存出站模式失败: {err:#}"));
            return;
        }
        if self.process_mgr.is_attached_external() {
            self.live_outbound_mode = Some(mode);
        }
        let _ = self.compile_work_config();
        self.sync_configs_to_snapshot();

        if let Some(client) = self
            .process_mgr
            .client()
            .cloned()
            .filter(|_| !self.is_shutdown_requested())
        {
            let patch = serde_json::json!({ "mode": mode.as_api_str() });
            match abort_on_shutdown!(self.shutdown_req_rx, client.patch_configs(&patch)) {
                Ok(()) => {
                    self.live_outbound_mode = Some(mode);
                    if self.app_cfg.auto_close_connection {
                        let _ = abort_on_shutdown!(
                            self.shutdown_req_rx,
                            client.close_all_connections()
                        );
                    }
                    self.refresh_core_views(&client).await;
                    self.toast(
                        ToastLevel::Success,
                        format!("已切换出站模式为 {}", mode.as_api_str().to_uppercase()),
                    );
                }
                Err(err) => {
                    self.mihomo_cfg.mode = prev_mode;
                    self.live_outbound_mode = prev_live_mode;
                    let _ = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg);
                    let _ = self.compile_work_config();
                    self.sync_configs_to_snapshot();
                    self.toast(ToastLevel::Error, format!("切换内核出站模式失败: {err:#}"));
                }
            }
        } else {
            self.toast(
                ToastLevel::Info,
                format!("已保存出站模式 {}（待内核启动后生效）", mode.as_api_str()),
            );
        }
    }

    async fn select_proxy(&mut self, group: String, proxy: String) {
        let Some(client) = self.process_mgr.client().cloned() else {
            self.toast(ToastLevel::Warning, "Mihomo 内核未运行，无法切换代理节点");
            return;
        };
        match abort_on_shutdown!(self.shutdown_req_rx, client.select_proxy(&group, &proxy)) {
            Ok(()) => {
                {
                    let mut snap = self.snapshot.write();
                    if let Some(g) = Arc::make_mut(&mut snap.groups)
                        .iter_mut()
                        .find(|g| g.name == group)
                    {
                        g.now = proxy.clone();
                    }
                }
                if self.app_cfg.auto_close_connection {
                    let _ =
                        abort_on_shutdown!(self.shutdown_req_rx, client.close_all_connections());
                }
                if !self.process_mgr.is_attached_external() {
                    self.selection_generation = self.selection_generation.wrapping_add(1);
                    self.record_selected_node(&group, &proxy);
                }
                self.refresh_core_views(&client).await;
                self.toast(ToastLevel::Success, format!("[{group}] 已切换至 {proxy}"));
            }
            Err(err) => {
                self.toast(
                    ToastLevel::Error,
                    format!("切换策略组 [{group}] 节点失败: {err:#}"),
                );
            }
        }
    }

    fn test_single_proxy_delay(&mut self, group: String, proxy: String) {
        let Some(client) = self.process_mgr.client().cloned() else {
            self.toast(ToastLevel::Warning, "Mihomo 内核未运行，无法测试节点延迟");
            return;
        };

        let provider_opt = {
            let snap = self.snapshot.read();
            snap.groups
                .iter()
                .filter(|g| g.name == group)
                .chain(snap.groups.iter())
                .flat_map(|g| g.all.iter())
                .find(|n| n.name == proxy)
                .and_then(|n| n.provider_name.clone())
        };

        let test_url = self.app_cfg.delay_test_url.clone();
        let timeout_ms = self.app_cfg.delay_test_timeout;
        let snap_clone = Arc::clone(&self.snapshot);
        let notify_clone = Arc::clone(&self.repaint_notify);
        let widget_pub = self.widget_publisher.clone();

        tokio::spawn(run_single_proxy_delay_test(
            client,
            group,
            proxy,
            provider_opt,
            test_url,
            timeout_ms,
            snap_clone,
            notify_clone,
            widget_pub,
        ));
    }

    fn test_group_delay(&mut self, group: String) {
        let Some(client) = self.process_mgr.client().cloned() else {
            self.toast(ToastLevel::Warning, "Mihomo 内核未运行，无法执行组测速");
            return;
        };

        let nodes: Vec<(String, Option<String>)> = {
            let mut snap = self.snapshot.write();
            if let Some(g) = Arc::make_mut(&mut snap.groups)
                .iter_mut()
                .find(|g| g.name == group)
            {
                if g.testing {
                    return;
                }
                let mut seen = HashSet::new();
                let unique_nodes: Vec<(String, Option<String>)> = g
                    .all
                    .iter()
                    .filter(|n| seen.insert(n.name.clone()))
                    .map(|n| (n.name.clone(), n.provider_name.clone()))
                    .collect();
                if !unique_nodes.is_empty() {
                    g.testing = true;
                    g.tested_count = 0;
                    g.total_test_count = unique_nodes.len();
                }
                unique_nodes
            } else {
                Vec::new()
            }
        };
        (self.repaint_notify)();

        if nodes.is_empty() {
            self.toast(
                ToastLevel::Warning,
                format!("策略组 [{group}] 为空或不存在"),
            );
            return;
        }

        let test_url = self.app_cfg.delay_test_url.clone();
        let timeout_ms = self.app_cfg.delay_test_timeout;
        let concurrency = self.app_cfg.delay_test_concurrency;
        let snap_clone = Arc::clone(&self.snapshot);
        let notify_clone = Arc::clone(&self.repaint_notify);
        let widget_pub = self.widget_publisher.clone();

        tokio::spawn(async move {
            let (total_done, ok_count, best) = stream_group_delay_results(
                client,
                &group,
                nodes,
                test_url,
                timeout_ms,
                concurrency,
                &snap_clone,
                &notify_clone,
            )
            .await;
            widget_pub.notify_immediate();
            let summary = match best {
                Some((best_name, best_ms)) => format!(
                    "[{group}] 测速完成: {ok_count}/{total_done} 可用，最快 {best_name} ({best_ms} ms)"
                ),
                None => format!("[{group}] 测速完成: 所有节点均超时或不可达"),
            };
            let level = if ok_count > 0 {
                ToastLevel::Success
            } else {
                ToastLevel::Warning
            };
            push_toast_and_notify(&snap_clone, &notify_clone, level, summary);
        });
    }

    async fn toggle_system_proxy(&mut self, enable: bool) {
        let resolved_port = self.active_system_proxy_port();
        if enable && resolved_port.is_none() {
            self.toast(
                ToastLevel::Warning,
                "开启系统代理需要先启用 Mixed 混合端口或 HTTP 端口",
            );
            return;
        }
        let port = resolved_port.unwrap_or(7890);
        let sys_cfg = self.app_cfg.sys_proxy.clone();
        let apply_res = self.run_system_proxy_op(enable, port, sys_cfg).await;

        match apply_res {
            Ok(Ok(())) => {
                self.app_cfg.sys_proxy.enable = enable;
                if let Err(err) = dirs::save_app_config(&self.data_dir, &self.app_cfg) {
                    self.toast(ToastLevel::Error, format!("保存系统代理配置失败: {err:#}"));
                } else {
                    self.sync_configs_to_snapshot();
                    let label = if enable { "已开启" } else { "已关闭" };
                    let mode_tag = if self.app_cfg.sys_proxy.is_auto_mode() {
                        " [PAC]"
                    } else {
                        ""
                    };
                    let host = self.app_cfg.sys_proxy.resolved_host();
                    let endpoint = if host.contains(':') && !host.starts_with('[') {
                        format!("[{host}]:{port}")
                    } else {
                        format!("{host}:{port}")
                    };
                    self.toast(
                        ToastLevel::Success,
                        format!("系统代理{label}{mode_tag} ({endpoint})"),
                    );
                }
            }
            Ok(Err(err)) => {
                self.toast(ToastLevel::Error, format!("设置系统代理失败: {err:#}"));
            }
            Err(join_err) => {
                self.toast(
                    ToastLevel::Error,
                    format!("系统代理后台任务异常: {join_err}"),
                );
            }
        }
    }

    async fn toggle_tun(&mut self, enable: bool) {
        {
            let snap = self.snapshot.read();
            if snap.core_update.upgrading
                || snap.core_update.installing_clash_rs
                || snap.core_update.installing_tag.is_some()
                || snap.core_update.clash_rs_installing_tag.is_some()
            {
                drop(snap);
                self.toast(
                    ToastLevel::Warning,
                    "内核正在下载、校验或升级中，请等待完成后再切换 TUN",
                );
                return;
            }
        }
        #[cfg(target_os = "macos")]
        let mut macos_core_just_authorized = false;
        #[cfg(target_os = "macos")]
        if enable
            && (!platform::is_core_tun_authorized(&self.data_dir, self.app_cfg.core)
                || self.config_permission_fallback)
            && !self.process_mgr.is_attached_external()
        {
            self.toast(
                ToastLevel::Info,
                "正在请求一次性授予 Mihomo 内核 TUN 权限（授权后永久默认生效）...",
            );
            let dir_for_grant = self.data_dir.clone();
            let variant = self.app_cfg.core;
            match tokio::task::spawn_blocking(move || {
                platform::grant_macos_core_privileges(&dir_for_grant, variant)
            })
            .await
            {
                Ok(Ok(granted)) => {
                    let _ = self.reload_healed_configs_after_macos_auth();
                    self.sync_active_core_path_to_snapshot();
                    macos_core_just_authorized = granted;
                }
                Ok(Err(err)) => {
                    self.toast(ToastLevel::Warning, format!("{err:#}"));
                    return;
                }
                Err(join_err) => {
                    self.toast(
                        ToastLevel::Error,
                        format!("执行 macOS 内核权限授权任务异常: {join_err}"),
                    );
                    return;
                }
            }
        }

        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        if enable && !platform::is_process_elevated() && !self.process_mgr.is_attached_external() {
            self.toast(
                ToastLevel::Warning,
                "开启 TUN 虚拟网卡需要管理员/Root 权限，请先点击「以管理员重启」",
            );
            return;
        }

        let prev = self.mihomo_cfg.tun.enable;
        let prev_live_tun = self.live_tun_enabled;
        if !enable {
            self.cancel_macos_boot_route_watcher();
        }
        self.mihomo_cfg.tun.enable = enable;
        if let Err(err) = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg) {
            self.mihomo_cfg.tun.enable = prev;
            self.toast(ToastLevel::Error, format!("写入 TUN 配置失败: {err:#}"));
            return;
        }
        if self.process_mgr.is_attached_external() {
            self.live_tun_enabled = Some(enable);
        }
        self.sync_configs_to_snapshot();

        #[cfg(target_os = "macos")]
        if macos_core_just_authorized && !self.is_shutdown_requested() {
            match self.apply_compiled_config(true).await {
                Ok(()) => {
                    self.live_tun_enabled = Some(enable);
                    self.toast(
                        ToastLevel::Success,
                        "已永久授权 Mihomo 内核并启用 TUN 虚拟网卡模式",
                    );
                }
                Err(err) => {
                    self.mihomo_cfg.tun.enable = prev;
                    self.live_tun_enabled = prev_live_tun;
                    let _ = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg);
                    let _ = self.compile_work_config();
                    self.sync_configs_to_snapshot();
                    self.toast(ToastLevel::Error, format!("启动已授权内核失败: {err:#}"));
                }
            }
            return;
        }

        if let Some(client) = self
            .process_mgr
            .client()
            .cloned()
            .filter(|_| !self.is_shutdown_requested())
        {
            if self.app_cfg.core.is_clash_rs() && self.process_mgr.is_attached_external() {
                self.mihomo_cfg.tun.enable = prev;
                self.live_tun_enabled = prev_live_tun;
                let _ = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg);
                let _ = self.compile_work_config();
                self.sync_configs_to_snapshot();
                self.toast(
                    ToastLevel::Warning,
                    "外部运行的 Clash RS 不支持通过 PATCH /configs 动态切换 TUN，请停止外部内核或修改外部配置后重启",
                );
                return;
            }
            let prev_sys_port = self.active_system_proxy_port();
            let compiled_pair = self.compile_work_config_with_suppression().ok();
            let compiled_opt = compiled_pair.as_ref().map(|(p, _)| p.clone());
            let compiled_suppressed = compiled_pair.as_ref().is_some_and(|(_, s)| *s);
            if self.app_cfg.core.is_clash_rs() && compiled_opt.is_none() {
                self.mihomo_cfg.tun.enable = prev;
                self.live_tun_enabled = prev_live_tun;
                let _ = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg);
                self.sync_configs_to_snapshot();
                self.toast(
                    ToastLevel::Error,
                    "编译 Clash RS 运行配置失败，已回滚 TUN 状态",
                );
                return;
            }
            let needs_unsuppress_restart = !self.process_mgr.is_attached_external()
                && self.app_cfg.core.is_clash_rs()
                && enable
                && self.clash_rs_tun_suppressed
                && !compiled_suppressed;
            if needs_unsuppress_restart {
                match self.apply_compiled_config(true).await {
                    Ok(()) => {
                        if self.app_cfg.core.is_clash_rs()
                            && !self.process_mgr.is_attached_external()
                        {
                            self.warn_clash_rs_runtime_compat();
                        }
                        self.toast(ToastLevel::Success, "TUN 虚拟网卡模式已启用");
                    }
                    Err(err) => {
                        self.mihomo_cfg.tun.enable = prev;
                        self.live_tun_enabled = prev_live_tun;
                        let _ = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg);
                        let _ = self.compile_work_config();
                        self.sync_configs_to_snapshot();
                        self.toast(ToastLevel::Error, format!("重启启用 TUN 模式失败: {err:#}"));
                    }
                }
                return;
            }
            let is_full_reload = !self.process_mgr.is_attached_external()
                && compiled_opt.is_some()
                && (self.app_cfg.core.is_clash_rs()
                    || (enable
                        && self.app_cfg.core == CoreVariant::MihomoSmart
                        && self.app_cfg.enable_smart_override));
            let apply_res = abort_on_shutdown!(self.shutdown_req_rx, async {
                match compiled_opt.as_deref().filter(|_| is_full_reload) {
                    Some(compiled_path) => client.reload_configs(true, compiled_path).await,
                    None => {
                        let patch = serde_json::json!({ "tun": { "enable": enable } });
                        client.patch_configs(&patch).await
                    }
                }
            });

            match apply_res {
                Ok(()) => {
                    self.live_tun_enabled = Some(enable);
                    if is_full_reload {
                        self.live_listener_ports = None;
                        self.live_tun_enabled = None;
                        self.clash_rs_tun_suppressed =
                            compiled_suppressed && !self.process_mgr.is_attached_external();
                        self.live_outbound_mode = None;
                        self.managed_selections_reconciled = false;
                        self.last_observed_selector_nows.clear();
                        self.selection_generation = self.selection_generation.wrapping_add(1);
                        self.refresh_core_views(&client).await;
                        if !self.process_mgr.is_attached_external() && !self.is_shutdown_requested()
                        {
                            self.reconcile_managed_selected_nodes(&client).await;
                        }
                        let _ = self
                            .reconcile_enabled_system_proxy(prev_sys_port, false)
                            .await;
                    } else {
                        self.widget_publisher.notify_immediate();
                    }
                    if enable
                        && self.app_cfg.core.is_clash_rs()
                        && !self.process_mgr.is_attached_external()
                    {
                        self.warn_clash_rs_runtime_compat();
                    }
                    let label = if enable { "已启用" } else { "已关闭" };
                    self.toast(ToastLevel::Success, format!("TUN 虚拟网卡模式{label}"));
                }
                Err(err) => {
                    self.mihomo_cfg.tun.enable = prev;
                    self.live_tun_enabled = prev_live_tun;
                    let _ = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg);
                    let _ = self.compile_work_config();
                    self.sync_configs_to_snapshot();
                    #[cfg(target_os = "linux")]
                    let err_msg = if enable && !platform::is_process_elevated() {
                        format!(
                            "启用 TUN 模式失败（可能需要内核网络权限，请点击提权授权按钮授予 cap_net_admin）: {err:#}"
                        )
                    } else {
                        format!("切换 TUN 模式失败: {err:#}")
                    };
                    #[cfg(not(target_os = "linux"))]
                    let err_msg = format!("切换 TUN 模式失败: {err:#}");
                    self.toast(ToastLevel::Error, err_msg);
                }
            }
        } else {
            let label = if enable { "启用" } else { "关闭" };
            self.toast(
                ToastLevel::Info,
                format!("已保存 TUN {label}设置（待内核启动后生效）"),
            );
        }
    }

    fn handle_check_core_version(&mut self, target: CoreVariant) {
        let channel = target.ui_channel();
        let is_en = self.app_cfg.language == AppLanguage::EnUs;
        let clash_rs_source = self.app_cfg.clash_rs_source;
        let channel_label = match channel {
            CoreVariant::Mihomo | CoreVariant::MihomoSpecific => "Mihomo Stable",
            CoreVariant::MihomoAlpha => "Mihomo Alpha",
            CoreVariant::MihomoSmart => "Mihomo Smart",
            CoreVariant::ClashRs => "Clash RS",
        };
        {
            let mut snap = self.snapshot.write();
            if snap.core_update.checking {
                return;
            }
            snap.core_update.checking = true;
            snap.core_update.last_error = None;
            snap.core_update.status_channel = Some(channel);
            snap.core_update.status_message = Some(if channel == CoreVariant::ClashRs {
                if is_en {
                    format!(
                        "Checking latest Clash RS ({}) version...",
                        clash_rs_source.repo_slug()
                    )
                } else {
                    format!(
                        "正在检查 Clash RS ({}) 最新版本...",
                        clash_rs_source.repo_slug()
                    )
                }
            } else if is_en {
                format!("Checking latest {channel_label} version...")
            } else {
                format!("正在检查 {channel_label} 最新版本...")
            });
        }
        (self.repaint_notify)();

        let net = self.updater_network_config();
        let source_gen = self.clash_rs_source_gen.load(Ordering::Acquire);
        let source_gen_ref = Arc::clone(&self.clash_rs_source_gen);
        let snap_clone = Arc::clone(&self.snapshot);
        let notify_clone = Arc::clone(&self.repaint_notify);

        tokio::spawn(async move {
            match channel {
                CoreVariant::ClashRs => {
                    let repo = clash_rs_source.repo_slug();
                    match updater::fetch_latest_clash_rs_version(&net, clash_rs_source).await {
                        Ok(ver) => {
                            let status_msg = if is_en {
                                format!("Clash RS ({repo}) latest version: {ver}")
                            } else {
                                format!("Clash RS ({repo}) 最新版本: {ver}")
                            };
                            let applied = {
                                let mut snap = snap_clone.write();
                                snap.core_update.checking = false;
                                let same_source_gen = snap.app_config.clash_rs_source
                                    == clash_rs_source
                                    && source_gen_ref.load(Ordering::Acquire) == source_gen;
                                if same_source_gen {
                                    snap.core_update.latest_clash_rs = Some(ver);
                                    snap.core_update.last_error = None;
                                    snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                                    snap.core_update.status_message = Some(status_msg.clone());
                                }
                                same_source_gen
                            };
                            if applied {
                                push_toast_and_notify(
                                    &snap_clone,
                                    &notify_clone,
                                    ToastLevel::Success,
                                    status_msg,
                                );
                            } else {
                                notify_clone();
                            }
                        }
                        Err(err) => {
                            let err_str = format!("{err:#}");
                            let applied = {
                                let mut snap = snap_clone.write();
                                snap.core_update.checking = false;
                                let same_source_gen = snap.app_config.clash_rs_source
                                    == clash_rs_source
                                    && source_gen_ref.load(Ordering::Acquire) == source_gen;
                                if same_source_gen {
                                    snap.core_update.last_error = Some(err_str.clone());
                                    snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                                    snap.core_update.status_message = None;
                                }
                                same_source_gen
                            };
                            if applied {
                                push_toast_and_notify(
                                    &snap_clone,
                                    &notify_clone,
                                    ToastLevel::Warning,
                                    if is_en {
                                        format!(
                                            "Failed to check Clash RS ({repo}) version: {err_str}"
                                        )
                                    } else {
                                        format!("检查 Clash RS ({repo}) 版本失败: {err_str}")
                                    },
                                );
                            } else {
                                notify_clone();
                            }
                        }
                    }
                }
                CoreVariant::Mihomo
                | CoreVariant::MihomoAlpha
                | CoreVariant::MihomoSmart
                | CoreVariant::MihomoSpecific => {
                    match updater::fetch_latest_mihomo_channel_version(&net, channel).await {
                        Ok(Some(ver)) => {
                            let status_msg = if is_en {
                                format!("{channel_label} latest version: {ver}")
                            } else {
                                format!("{channel_label} 最新版本: {ver}")
                            };
                            {
                                let mut snap = snap_clone.write();
                                snap.core_update.checking = false;
                                match channel {
                                    CoreVariant::Mihomo | CoreVariant::MihomoSpecific => {
                                        snap.core_update.latest_stable = Some(ver);
                                    }
                                    CoreVariant::MihomoAlpha => {
                                        snap.core_update.latest_alpha = Some(ver);
                                    }
                                    CoreVariant::MihomoSmart => {
                                        snap.core_update.latest_smart = Some(ver);
                                    }
                                    CoreVariant::ClashRs => {}
                                }
                                snap.core_update.last_error = None;
                                snap.core_update.status_channel = Some(channel);
                                snap.core_update.status_message = Some(status_msg.clone());
                            }
                            push_toast_and_notify(
                                &snap_clone,
                                &notify_clone,
                                ToastLevel::Success,
                                status_msg,
                            );
                        }
                        Ok(None) => {
                            {
                                let mut snap = snap_clone.write();
                                snap.core_update.checking = false;
                                snap.core_update.status_channel = Some(channel);
                                snap.core_update.status_message = None;
                            }
                            notify_clone();
                        }
                        Err(err) => {
                            let err_str = format!("{err:#}");
                            {
                                let mut snap = snap_clone.write();
                                snap.core_update.checking = false;
                                snap.core_update.last_error = Some(err_str.clone());
                                snap.core_update.status_channel = Some(channel);
                                snap.core_update.status_message = None;
                            }
                            push_toast_and_notify(
                                &snap_clone,
                                &notify_clone,
                                ToastLevel::Warning,
                                if is_en {
                                    format!("Failed to check {channel_label} version: {err_str}")
                                } else {
                                    format!("检查 {channel_label} 版本失败: {err_str}")
                                },
                            );
                        }
                    }
                }
            }
        });
    }

    async fn handle_command(&mut self, cmd: CoreCommand) -> bool {
        match cmd {
            CoreCommand::RefreshAll => {
                let prev_sys_cfg = self.app_cfg.sys_proxy.clone();
                let prev_sys_port = self.active_system_proxy_port();
                self.reload_configs_from_disk();
                self.reconcile_profile_auto_updaters(false);
                self.sync_configs_to_snapshot();

                if let Some(client) = self.process_mgr.client().cloned() {
                    if abort_on_shutdown!(self.shutdown_req_rx, client.get_version()).is_ok() {
                        self.live_listener_ports = None;
                        self.live_tun_enabled = None;
                        self.live_outbound_mode = None;
                        self.refresh_core_views(&client).await;
                        let session_manages_proxy = !self.process_mgr.is_attached_external()
                            || self.sys_proxy_touched_enable
                            || platform::has_owned_pac_server();
                        if session_manages_proxy {
                            if prev_sys_cfg.enable && !self.app_cfg.sys_proxy.enable {
                                let port = self
                                    .active_system_proxy_port()
                                    .or(prev_sys_port)
                                    .unwrap_or(7890);
                                let sys_cfg = self.app_cfg.sys_proxy.clone();
                                let _ = self.run_system_proxy_op(false, port, sys_cfg).await;
                            } else if self.app_cfg.sys_proxy.enable {
                                let sys_cfg_changed = prev_sys_cfg != self.app_cfg.sys_proxy;
                                let _ = self
                                    .reconcile_enabled_system_proxy(prev_sys_port, sys_cfg_changed)
                                    .await;
                            }
                        }
                        self.toast(ToastLevel::Success, "已刷新内核运行状态与策略组列表");
                        return true;
                    }
                }
                self.initial_connect_or_start().await;
            }

            CoreCommand::RestartCore => {
                {
                    let snap = self.snapshot.read();
                    if snap.core_update.upgrading
                        || snap.core_update.installing_clash_rs
                        || snap.core_update.installing_tag.is_some()
                        || snap.core_update.clash_rs_installing_tag.is_some()
                    {
                        drop(snap);
                        self.toast(
                            ToastLevel::Warning,
                            "内核正在下载、校验或升级中，请等待完成后再重启",
                        );
                        return true;
                    }
                }
                if self.app_cfg.core.is_clash_rs() && self.process_mgr.is_attached_external() {
                    self.toast(
                        ToastLevel::Warning,
                        "外部运行的 Clash RS 不支持通过重启热重载覆盖配置，请停止外部内核或修改外部配置后重启",
                    );
                    return true;
                }
                match self.apply_compiled_config(true).await {
                    Ok(()) => {
                        if self.app_cfg.core.is_clash_rs() {
                            self.warn_clash_rs_runtime_compat();
                        }
                        self.toast(
                            ToastLevel::Success,
                            format!(
                                "{} 内核已完成配置重载与重启",
                                self.app_cfg.core.executable_stem()
                            ),
                        );
                    }
                    Err(err) => {
                        self.snapshot.write().core_running = false;
                        self.widget_publisher.notify_immediate();
                        self.toast(
                            ToastLevel::Error,
                            format!(
                                "重启 {} 内核失败: {err:#}",
                                self.app_cfg.core.executable_stem()
                            ),
                        );
                    }
                }
            }

            CoreCommand::SetOutboundMode(mode) => {
                self.set_outbound_mode(mode).await;
            }

            CoreCommand::SelectProxy { group, proxy } => {
                self.select_proxy(group, proxy).await;
            }

            CoreCommand::UnfixProxy { group } => {
                if !self.app_cfg.core.supports_unfix_proxy() {
                    let is_en = self.app_cfg.language == AppLanguage::EnUs;
                    self.toast(
                        ToastLevel::Warning,
                        if is_en {
                            "Clash RS does not support unpinning nodes"
                        } else {
                            "当前内核不支持取消固定节点"
                        },
                    );
                    return true;
                }
                let Some(client) = self.process_mgr.client().cloned() else {
                    self.toast(ToastLevel::Warning, "Mihomo 内核未运行，无法恢复自动选路");
                    return true;
                };
                match abort_on_shutdown!(self.shutdown_req_rx, client.unfix_proxy(&group)) {
                    Ok(()) => {
                        self.refresh_core_views(&client).await;
                        self.toast(
                            ToastLevel::Success,
                            format!("策略组 [{group}] 已恢复自动优选"),
                        );
                    }
                    Err(err) => {
                        self.toast(
                            ToastLevel::Error,
                            format!("取消固定策略组 [{group}] 失败: {err:#}"),
                        );
                    }
                }
            }

            CoreCommand::TestGroupDelay { group } => {
                self.test_group_delay(group);
            }

            CoreCommand::AutoSelectBestInGroup { group } => {
                let Some(client) = self.process_mgr.client().cloned() else {
                    self.toast(ToastLevel::Warning, "Mihomo 内核未运行，无法自动优选节点");
                    return true;
                };

                let (existing_best, nodes) = {
                    let mut snap = self.snapshot.write();
                    if let Some(g) = Arc::make_mut(&mut snap.groups)
                        .iter_mut()
                        .find(|g| g.name == group)
                    {
                        let best = g
                            .all
                            .iter()
                            .filter_map(|n| {
                                n.delay_ms.filter(|&d| d > 0).map(|d| (n.name.clone(), d))
                            })
                            .min_by_key(|(_, d)| *d);
                        if best.is_none() && g.testing {
                            return true;
                        }
                        let mut seen = HashSet::new();
                        let node_pairs: Vec<(String, Option<String>)> = g
                            .all
                            .iter()
                            .filter(|n| seen.insert(n.name.clone()))
                            .map(|n| (n.name.clone(), n.provider_name.clone()))
                            .collect();
                        if best.is_none() && !node_pairs.is_empty() {
                            g.testing = true;
                            g.tested_count = 0;
                            g.total_test_count = node_pairs.len();
                        }
                        (best, node_pairs)
                    } else {
                        (None, Vec::new())
                    }
                };
                (self.repaint_notify)();

                if nodes.is_empty() {
                    self.toast(
                        ToastLevel::Warning,
                        format!("策略组 [{group}] 不存在或无节点"),
                    );
                    return true;
                }

                let test_url = self.app_cfg.delay_test_url.clone();
                let timeout_ms = self.app_cfg.delay_test_timeout;
                let concurrency = self.app_cfg.delay_test_concurrency;
                let auto_close = self.app_cfg.auto_close_connection;
                let (group_order, has_external_proxy_providers) =
                    configured_work_config_proxy_context(&self.data_dir);
                let mode = self.snapshot.read().mihomo_config.mode;
                let fetch_providers = mode != OutboundMode::Direct
                    && (self.process_mgr.is_attached_external() || has_external_proxy_providers);
                let snap_clone = Arc::clone(&self.snapshot);
                let notify_clone = Arc::clone(&self.repaint_notify);
                let widget_pub = self.widget_publisher.clone();
                let internal_tx_best = self.internal_tx.clone();
                let should_persist_best = !self.process_mgr.is_attached_external();
                let expected_profile_key = self.active_profile_selection_key();
                let expected_selection_gen = self.selection_generation;

                tokio::spawn(async move {
                    let chosen = if let Some(pair) = existing_best {
                        Some(pair)
                    } else {
                        let (_total, _ok, best) = stream_group_delay_results(
                            client.clone(),
                            &group,
                            nodes,
                            test_url,
                            timeout_ms,
                            concurrency,
                            &snap_clone,
                            &notify_clone,
                        )
                        .await;
                        best
                    };

                    match chosen {
                        Some((best_node, best_ms)) => {
                            match client.select_proxy(&group, &best_node).await {
                                Ok(()) => {
                                    if should_persist_best {
                                        let _ = internal_tx_best.send(
                                            InternalEvent::PersistSelectedNode {
                                                group: group.clone(),
                                                proxy: best_node.clone(),
                                                profile_key: expected_profile_key.clone(),
                                                generation: expected_selection_gen,
                                            },
                                        );
                                    }
                                    if auto_close {
                                        let _ = client.close_all_connections().await;
                                    }
                                    if let Ok(fresh_groups) = client
                                        .get_proxies_and_providers_with_context(
                                            mode,
                                            &group_order,
                                            fetch_providers,
                                        )
                                        .await
                                        .0
                                    {
                                        let mut snap = snap_clone.write();
                                        apply_refreshed_groups(&mut snap, fresh_groups, false);
                                    } else {
                                        let mut snap = snap_clone.write();
                                        if let Some(g) = Arc::make_mut(&mut snap.groups)
                                            .iter_mut()
                                            .find(|g| g.name == group)
                                        {
                                            g.now = best_node.clone();
                                        }
                                    }
                                    widget_pub.notify_immediate();
                                    push_toast_and_notify(
                                        &snap_clone,
                                        &notify_clone,
                                        ToastLevel::Success,
                                        format!(
                                            "[{group}] 已自动切换至最低延迟节点: {best_node} ({best_ms} ms)"
                                        ),
                                    );
                                }
                                Err(err) => {
                                    widget_pub.notify_immediate();
                                    push_toast_and_notify(
                                        &snap_clone,
                                        &notify_clone,
                                        ToastLevel::Error,
                                        format!("切换至优选节点 {best_node} 失败: {err:#}"),
                                    );
                                }
                            }
                        }
                        None => {
                            widget_pub.notify_immediate();
                            push_toast_and_notify(
                                &snap_clone,
                                &notify_clone,
                                ToastLevel::Warning,
                                format!("[{group}] 未找到可用节点，无法自动优选"),
                            );
                        }
                    }
                });
            }

            CoreCommand::TestSingleProxyDelay { group, proxy } => {
                self.test_single_proxy_delay(group, proxy);
            }

            CoreCommand::ToggleSystemProxy(enable) => {
                self.toggle_system_proxy(enable).await;
            }

            CoreCommand::ToggleTun(enable) => {
                self.toggle_tun(enable).await;
            }

            CoreCommand::ToggleAutoLaunch(enable) => {
                let silent_start = self.snapshot.read().app_config.silent_start;
                let apply_res = tokio::task::spawn_blocking(move || {
                    platform::set_auto_launch(enable, silent_start)
                })
                .await;
                let actual = tokio::task::spawn_blocking(platform::check_auto_launch)
                    .await
                    .unwrap_or(false);
                {
                    self.snapshot.write().auto_launch_enabled = actual;
                }
                (self.repaint_notify)();

                let is_en = self.app_cfg.language == AppLanguage::EnUs;
                match apply_res {
                    Ok(Ok(())) => {
                        let msg = match (enable, is_en) {
                            (true, true) => "Launch at login enabled",
                            (true, false) => "已开启开机自启",
                            (false, true) => "Launch at login disabled",
                            (false, false) => "已关闭开机自启",
                        };
                        self.toast(ToastLevel::Success, msg);
                    }
                    Ok(Err(err)) => {
                        let msg = if is_en {
                            format!("Failed to update launch at login: {err:#}")
                        } else {
                            format!("设置开机自启失败: {err:#}")
                        };
                        self.toast(ToastLevel::Error, msg);
                    }
                    Err(join_err) => {
                        let msg = if is_en {
                            format!("Auto-launch background task failed: {join_err}")
                        } else {
                            format!("开机自启后台任务异常: {join_err}")
                        };
                        self.toast(ToastLevel::Error, msg);
                    }
                }
            }

            CoreCommand::RequestAdminRestart => {
                {
                    let snap = self.snapshot.read();
                    if snap.core_update.upgrading
                        || snap.core_update.installing_clash_rs
                        || snap.core_update.installing_tag.is_some()
                        || snap.core_update.clash_rs_installing_tag.is_some()
                    {
                        drop(snap);
                        self.toast(
                            ToastLevel::Warning,
                            "内核正在下载、校验或升级中，请等待完成后再执行权限授权",
                        );
                        return true;
                    }
                }
                #[cfg(target_os = "linux")]
                {
                    if platform::is_process_elevated() {
                        self.toast(ToastLevel::Info, "当前进程已具备 Root 权限");
                        return true;
                    }
                    let Some(core_bin) = crate::manager::locate_core_binary_app_dirs_only(
                        &self.data_dir,
                        self.app_cfg.core,
                    ) else {
                        self.toast(
                            ToastLevel::Warning,
                            "未找到本地内核可执行文件，无法执行 cap_net_admin 授权",
                        );
                        return true;
                    };

                    self.toast(
                        ToastLevel::Info,
                        "正在请求为内核授予网络管理权限 (cap_net_admin)...",
                    );
                    let data_dir_for_cap = self.data_dir.clone();
                    let bin_for_cap = core_bin.clone();
                    let cap_res = tokio::task::spawn_blocking(move || {
                        platform::grant_linux_core_capabilities(&data_dir_for_cap, &bin_for_cap)
                    })
                    .await;

                    match cap_res {
                        Ok(Ok(())) => match self.apply_compiled_config(true).await {
                            Ok(()) => self.toast(
                                ToastLevel::Success,
                                format!(
                                    "已授予内核 cap_net_admin 权限并重启内核生效 ({})",
                                    core_bin.display()
                                ),
                            ),
                            Err(err) => self.toast(
                                ToastLevel::Success,
                                format!(
                                    "已授予内核 cap_net_admin 权限 ({})；内核启动提示: {err}",
                                    core_bin.display()
                                ),
                            ),
                        },
                        Ok(Err(err)) => {
                            self.toast(ToastLevel::Warning, format!("{err:#}"));
                        }
                        Err(join_err) => {
                            self.toast(
                                ToastLevel::Error,
                                format!("执行内核权限授权任务异常: {join_err}"),
                            );
                        }
                    }
                }

                #[cfg(target_os = "macos")]
                {
                    let core_label = if self.app_cfg.core.is_clash_rs() {
                        "Clash RS"
                    } else {
                        "Mihomo"
                    };
                    if platform::is_core_tun_authorized(&self.data_dir, self.app_cfg.core)
                        && !self.config_permission_fallback
                        && !platform::has_root_owned_user_files(&self.data_dir)
                    {
                        self.sync_active_core_path_to_snapshot();
                        let need_restart_for_suppressed_tun =
                            !self.process_mgr.is_attached_external()
                                && self.app_cfg.core.is_clash_rs()
                                && self.mihomo_cfg.tun.enable
                                && self.clash_rs_tun_suppressed;
                        if need_restart_for_suppressed_tun && !self.is_shutdown_requested() {
                            match self.apply_compiled_config(true).await {
                                Ok(()) if !self.is_shutdown_requested() => self.toast(
                                    ToastLevel::Success,
                                    format!("{core_label} 内核已具备永久 TUN 权限，已重启启用 TUN"),
                                ),
                                Ok(()) => {}
                                Err(err) if !self.is_shutdown_requested() => self.toast(
                                    ToastLevel::Warning,
                                    format!("内核已具备权限，但重启启用 TUN 时出现提示: {err:#}"),
                                ),
                                Err(_) => {}
                            }
                        } else if !self.is_shutdown_requested() {
                            self.toast(
                                ToastLevel::Info,
                                format!("{core_label} 内核已具备永久 TUN 权限，无需重复授权或管理员重启"),
                            );
                        }
                        return true;
                    }

                    self.toast(
                        ToastLevel::Info,
                        format!(
                            "正在请求一次性授予 {core_label} 内核 TUN 权限（界面保持当前用户运行，托盘与 Dock 完全正常）..."
                        ),
                    );
                    let dir_for_grant = self.data_dir.clone();
                    let variant = self.app_cfg.core;
                    let grant_res = tokio::task::spawn_blocking(move || {
                        platform::grant_macos_core_privileges(&dir_for_grant, variant)
                    })
                    .await;

                    match grant_res {
                        Ok(Ok(granted)) => {
                            let healed_configs = self.reload_healed_configs_after_macos_auth();
                            self.sync_active_core_path_to_snapshot();
                            let need_restart_for_suppressed_tun =
                                !self.process_mgr.is_attached_external()
                                    && self.app_cfg.core.is_clash_rs()
                                    && self.mihomo_cfg.tun.enable
                                    && self.clash_rs_tun_suppressed;
                            if (granted || healed_configs || need_restart_for_suppressed_tun)
                                && !self.is_shutdown_requested()
                            {
                                match self.apply_compiled_config(true).await {
                                    Ok(()) if !self.is_shutdown_requested() => self.toast(
                                        ToastLevel::Success,
                                        format!(
                                            "已为 {core_label} 内核授予永久 TUN 权限，今后启动默认生效（无需以管理员重启界面）"
                                        ),
                                    ),
                                    Ok(()) => {}
                                    Err(err) if !self.is_shutdown_requested() => self.toast(
                                        ToastLevel::Warning,
                                        format!("内核权限已授予，但重启内核时出现提示: {err:#}"),
                                    ),
                                    Err(_) => {}
                                }
                            } else if !self.is_shutdown_requested() {
                                self.toast(
                                    ToastLevel::Success,
                                    format!(
                                        "{core_label} 内核已具备永久 TUN 权限，今后启动默认生效"
                                    ),
                                );
                            }
                        }
                        Ok(Err(err)) if !self.is_shutdown_requested() => {
                            self.toast(ToastLevel::Warning, format!("{err:#}"));
                        }
                        Err(join_err) if !self.is_shutdown_requested() => {
                            self.toast(
                                ToastLevel::Error,
                                format!("执行 macOS 内核权限授权任务异常: {join_err}"),
                            );
                        }
                        Ok(Err(_)) | Err(_) => {}
                    }
                }

                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                {
                    if platform::is_process_elevated() {
                        self.toast(ToastLevel::Info, "当前进程已具备管理员/Root 权限");
                        return true;
                    }

                    // Release local managed child before elevating so new instance won't hit port conflicts
                    if let Some(guard) = self.streams_guard.take() {
                        guard.stop();
                    }
                    self.process_mgr.stop_managed().await;
                    self.sync_active_core_pid_and_sample_mem();

                    let dir_for_admin = self.data_dir.clone();
                    let is_portable = self.snapshot.read().metrics.is_portable;
                    match tokio::task::spawn_blocking(move || {
                        platform::restart_as_admin(&dir_for_admin, is_portable)
                    })
                    .await
                    {
                        Ok(Ok(())) => {
                            self.elevated_handoff_exit = true;
                            self.sync_exit_cleanup_state();
                            {
                                let mut snap = self.snapshot.write();
                                snap.core_running = false;
                                snap.quit_requested = true;
                            }
                            (self.repaint_notify)();
                            self.shutdown_done_tx.send_replace(true);
                            return false;
                        }
                        Ok(Err(err)) => {
                            self.toast(ToastLevel::Warning, format!("{err:#}"));
                            self.initial_connect_or_start().await;
                        }
                        Err(join_err) => {
                            self.toast(
                                ToastLevel::Error,
                                format!("请求管理员提权异常: {join_err}"),
                            );
                            self.initial_connect_or_start().await;
                        }
                    }
                }
            }

            CoreCommand::SwitchCoreVariant(variant) => {
                {
                    let snap = self.snapshot.read();
                    if snap.core_update.upgrading
                        || snap.core_update.installing_clash_rs
                        || snap.core_update.installing_tag.is_some()
                        || snap.core_update.clash_rs_installing_tag.is_some()
                    {
                        drop(snap);
                        self.toast(
                            ToastLevel::Warning,
                            "内核正在下载、校验或升级中，请等待完成后再切换内核",
                        );
                        return true;
                    }
                }
                if variant == CoreVariant::ClashRs {
                    if self.process_mgr.is_attached_external() {
                        self.toast(
                            ToastLevel::Warning,
                            "当前已附着到外部运行中的内核，请先停止外部内核或重启后再切换至 Clash RS",
                        );
                        return true;
                    }
                    if !crate::manager::has_installed_clash_rs_core(&self.data_dir) {
                        let msg = "尚未安装 Clash RS 内核，请在下方点击下载安装".to_string();
                        {
                            let mut snap = self.snapshot.write();
                            snap.core_update.clash_rs_installed = false;
                            snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                            snap.core_update.last_error = None;
                            snap.core_update.status_message = Some(msg.clone());
                        }
                        self.toast(ToastLevel::Info, msg);
                        return true;
                    }
                }
                if variant == CoreVariant::MihomoSpecific
                    && !crate::manager::has_installed_specific_core(&self.data_dir)
                {
                    let msg = "尚未安装指定历史版本，请在下方拉取版本列表并下载安装".to_string();
                    {
                        let mut snap = self.snapshot.write();
                        snap.core_update.specific_version = None;
                        snap.core_update.status_channel = Some(CoreVariant::Mihomo);
                        snap.core_update.last_error = None;
                        snap.core_update.status_message = Some(msg.clone());
                    }
                    self.toast(ToastLevel::Info, msg);
                    return true;
                }

                if !self.process_mgr.is_attached_external() {
                    if let Some(reconciled) =
                        crate::manager::reconcile_user_core_with_newer_sidecar(
                            &self.data_dir,
                            variant,
                            self.app_cfg.clash_rs_source,
                            self.app_cfg.clash_rs_pinned_version.is_some(),
                            false,
                        )
                        .await
                    {
                        tracing::info!(
                            variant = variant.executable_stem(),
                            user_version = %reconciled.user_version,
                            sidecar_version = %reconciled.sidecar_version,
                            sidecar_path = %reconciled.sidecar_path.display(),
                            "retired older user core binary in favor of newer bundled sidecar during variant switch"
                        );
                        let is_en = self.app_cfg.language == AppLanguage::EnUs;
                        self.toast(
                            ToastLevel::Info,
                            if is_en {
                                format!(
                                    "Detected newer bundled core ({} > {}); switched automatically",
                                    reconciled.sidecar_version, reconciled.user_version
                                )
                            } else {
                                format!(
                                    "检测到更新的内置内核 ({} > {})，已自动切换至内置最新版",
                                    reconciled.sidecar_version, reconciled.user_version
                                )
                            },
                        );
                    }
                    if self.is_shutdown_requested() {
                        return true;
                    }
                }

                #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
                let mut warned_missing_tun_auth = false;
                #[cfg(target_os = "macos")]
                if self.mihomo_cfg.tun.enable
                    && !self.process_mgr.is_attached_external()
                    && !platform::is_core_tun_authorized(&self.data_dir, variant)
                {
                    self.toast(
                        ToastLevel::Info,
                        format!(
                            "正在请求为 {} 内核授予 TUN 权限（授权后永久默认生效）...",
                            variant.executable_stem()
                        ),
                    );
                    let dir_for_grant = self.data_dir.clone();
                    match tokio::task::spawn_blocking(move || {
                        platform::grant_macos_core_privileges(&dir_for_grant, variant)
                    })
                    .await
                    {
                        Ok(Ok(_)) => {
                            let _ = self.reload_healed_configs_after_macos_auth();
                            self.sync_active_core_path_to_snapshot();
                        }
                        Ok(Err(err)) if !self.is_shutdown_requested() => {
                            if variant.is_clash_rs() {
                                self.toast(
                                    ToastLevel::Warning,
                                    format!(
                                        "已取消或未完成 Clash RS 内核授权，未切换内核：{err:#}（开启 TUN 时 Clash RS 需要内核权限，可重试授权或先关闭 TUN 模式）"
                                    ),
                                );
                                return true;
                            }
                            warned_missing_tun_auth = true;
                            self.toast(
                                ToastLevel::Warning,
                                format!(
                                    "{} 尚未完成 TUN 授权（将以纯代理模式启动，TUN 未生效）：{err:#}",
                                    variant.executable_stem()
                                ),
                            );
                        }
                        Err(join_err) if !self.is_shutdown_requested() => {
                            if variant.is_clash_rs() {
                                self.toast(
                                    ToastLevel::Error,
                                    format!(
                                        "执行 Clash RS 内核授权任务异常，未切换内核: {join_err}"
                                    ),
                                );
                                return true;
                            }
                            warned_missing_tun_auth = true;
                            self.toast(
                                ToastLevel::Error,
                                format!("执行 macOS 内核权限授权任务异常: {join_err}"),
                            );
                        }
                        Ok(Err(_)) | Err(_) => {
                            return true;
                        }
                    }
                    if self.is_shutdown_requested() {
                        return true;
                    }
                }

                let prev_core = self.app_cfg.core;
                let prev_smart = self.app_cfg.enable_smart_core;
                self.app_cfg.core = variant;
                self.app_cfg.enable_smart_core = variant == CoreVariant::MihomoSmart;

                if let Err(err) = dirs::save_app_config(&self.data_dir, &self.app_cfg) {
                    self.app_cfg.core = prev_core;
                    self.app_cfg.enable_smart_core = prev_smart;
                    self.toast(ToastLevel::Error, format!("保存内核版本设置失败: {err:#}"));
                    return true;
                }
                {
                    let mut snap = self.snapshot.write();
                    snap.core_update.status_channel = None;
                    snap.core_update.status_message = None;
                    snap.core_update.last_error = None;
                }
                self.sync_configs_to_snapshot();
                self.sync_active_core_path_to_snapshot();

                match self.apply_compiled_config(true).await {
                    Ok(()) => {
                        if variant.is_clash_rs() {
                            self.warn_clash_rs_runtime_compat();
                        }
                        self.toast(
                            ToastLevel::Success,
                            format!("已切换至 {} 内核并完成热重载", variant.executable_stem()),
                        );
                        if !warned_missing_tun_auth
                            && cfg!(any(target_os = "macos", windows))
                            && self.mihomo_cfg.tun.enable
                            && !self.process_mgr.is_attached_external()
                            && !platform::is_core_tun_authorized(&self.data_dir, variant)
                        {
                            self.toast(
                                ToastLevel::Warning,
                                if variant.is_clash_rs() {
                                    if cfg!(target_os = "macos") {
                                        "当前 Clash RS 尚未授权 TUN 权限，已暂以纯代理模式启动；如需 TUN 请点击顶栏「待授权」或托盘菜单完成授权"
                                    } else {
                                        "当前 Clash RS 缺少管理员权限，已暂以纯代理模式启动；如需 TUN 请点击顶栏「待授权」或以管理员身份重启"
                                    }
                                } else {
                                    "当前内核尚未授权 TUN 权限，虚拟网卡未启动；如需 TUN 请点击顶栏「待授权」"
                                },
                            );
                        }
                    }
                    Err(err) => {
                        self.app_cfg.core = prev_core;
                        self.app_cfg.enable_smart_core = prev_smart;
                        let mut save_note = String::new();
                        if let Err(save_err) = dirs::save_app_config(&self.data_dir, &self.app_cfg)
                        {
                            save_note = format!("（回滚配置保存失败: {save_err:#}）");
                        }
                        self.sync_configs_to_snapshot();
                        self.sync_active_core_path_to_snapshot();
                        let shutdown_hit = self.is_shutdown_requested();
                        let restart_ok = if !shutdown_hit {
                            let ok = self.apply_compiled_config(true).await.is_ok();
                            if !ok {
                                self.snapshot.write().core_running = false;
                            }
                            ok
                        } else {
                            false
                        };
                        let status_note = if shutdown_hit {
                            format!(
                                "已回滚配置为 {}（应用正在退出，未重启）",
                                prev_core.executable_stem()
                            )
                        } else if restart_ok {
                            format!("已恢复为 {}", prev_core.executable_stem())
                        } else {
                            format!(
                                "回滚启动 {} 亦失败，内核已停止",
                                prev_core.executable_stem()
                            )
                        };
                        let err_text = format!("{err:#}");
                        let err_lower = err_text.to_ascii_lowercase();
                        let perm_hint = if err_lower.contains("operation not permitted")
                            || err_lower.contains("permission denied")
                        {
                            "（请先授权内核 TUN 权限，或关闭 TUN 后再切换）"
                        } else {
                            ""
                        };
                        self.toast(
                            ToastLevel::Warning,
                            format!(
                                "切换至 {} 失败，{status_note}{save_note}{perm_hint}: {err_text}",
                                variant.executable_stem(),
                            ),
                        );
                    }
                }
            }

            CoreCommand::CheckCoreVersions => {
                self.handle_check_core_version(self.app_cfg.core);
            }

            CoreCommand::CheckCoreVersionFor(variant) => {
                self.handle_check_core_version(variant);
            }

            CoreCommand::UpgradeActiveCore => {
                if self.app_cfg.core.is_clash_rs() {
                    let is_en = self.app_cfg.language == AppLanguage::EnUs;
                    self.toast(
                        ToastLevel::Info,
                        if is_en {
                            "Use \"Update Core\" in Settings to update Clash RS"
                        } else {
                            "请在设置中使用 Clash RS 的「更新内核」按钮更新"
                        },
                    );
                    return true;
                }
                let Some(client) = self.process_mgr.client().cloned() else {
                    self.toast(ToastLevel::Warning, "当前内核未运行，无法执行在线升级");
                    return true;
                };
                let is_en = self.app_cfg.language == AppLanguage::EnUs;
                let active_variant = self.app_cfg.core;
                let upgrade_channel = active_variant.ui_channel();
                let cached_core_ver = {
                    let mut snap = self.snapshot.write();
                    if snap.core_update.upgrading
                        || snap.core_update.installing_clash_rs
                        || snap.core_update.installing_tag.is_some()
                        || snap.core_update.clash_rs_installing_tag.is_some()
                    {
                        return true;
                    }
                    snap.core_update.upgrading = true;
                    snap.core_update.last_error = None;
                    snap.core_update.status_channel = Some(upgrade_channel);
                    snap.core_update.status_message = Some(
                        if is_en {
                            "Checking whether active core is already up to date..."
                        } else {
                            "正在检查当前内核是否为最新版本..."
                        }
                        .to_string(),
                    );
                    snap.core_version.clone()
                };
                (self.repaint_notify)();

                let net = self.updater_network_config();
                let snap_clone = Arc::clone(&self.snapshot);
                let notify_clone = Arc::clone(&self.repaint_notify);
                let tx = self.internal_tx.clone();
                let tx_err = tx.clone();
                let handle = tokio::spawn(async move {
                    let live_ver = client
                        .get_version()
                        .await
                        .ok()
                        .map(|v| v.trim().to_string())
                        .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("unknown"))
                        .or_else(|| {
                            let c = cached_core_ver.trim();
                            if c.is_empty() || c.eq_ignore_ascii_case("unknown") {
                                None
                            } else {
                                Some(c.to_string())
                            }
                        });

                    let remote_opt =
                        updater::fetch_latest_mihomo_channel_version(&net, active_variant)
                            .await
                            .ok()
                            .flatten();

                    if let Some(ref remote_ver) = remote_opt {
                        {
                            let mut snap = snap_clone.write();
                            match active_variant {
                                CoreVariant::Mihomo => {
                                    snap.core_update.latest_stable = Some(remote_ver.clone());
                                }
                                CoreVariant::MihomoAlpha => {
                                    snap.core_update.latest_alpha = Some(remote_ver.clone());
                                }
                                CoreVariant::MihomoSmart => {
                                    snap.core_update.latest_smart = Some(remote_ver.clone());
                                }
                                CoreVariant::MihomoSpecific | CoreVariant::ClashRs => {}
                            }
                        }
                        notify_clone();

                        if live_ver.as_deref().is_some_and(|lv| {
                            cp_types::is_core_version_up_to_date(lv, remote_ver, true)
                        }) {
                            let _ = tx.send(InternalEvent::CoreUpgradeFinished(Ok(
                                CoreUpgradeOutcome::AlreadyLatest {
                                    version: live_ver.or_else(|| Some(remote_ver.clone())),
                                    detail: format!("pre-checked up to date with {remote_ver}"),
                                },
                            )));
                            return;
                        }
                    }

                    let (status_msg, toast_msg) = match remote_opt {
                        Some(ref remote_ver) => {
                            if is_en {
                                (
                                    format!(
                                        "New core version {remote_ver} found, upgrading online..."
                                    ),
                                    format!(
                                        "New core version {remote_ver} found, starting online upgrade..."
                                    ),
                                )
                            } else {
                                (
                                    format!(
                                        "发现新内核版本 ({remote_ver})，正在在线升级 (POST /upgrade)..."
                                    ),
                                    format!(
                                        "发现新内核版本 ({remote_ver})，已发起在线升级，请稍候..."
                                    ),
                                )
                            }
                        }
                        None => {
                            if is_en {
                                (
                                    "Upgrading active core online (POST /upgrade)...".to_string(),
                                    "Started online core upgrade, please wait...".to_string(),
                                )
                            } else {
                                (
                                    "正在在线升级当前运行内核 (POST /upgrade)...".to_string(),
                                    "已发起当前内核在线升级，请稍候...".to_string(),
                                )
                            }
                        }
                    };
                    {
                        let mut snap = snap_clone.write();
                        snap.core_update.status_channel = Some(upgrade_channel);
                        snap.core_update.status_message = Some(status_msg);
                    }
                    push_toast_and_notify(&snap_clone, &notify_clone, ToastLevel::Info, toast_msg);

                    let res = client.upgrade_core().await;
                    let _ = tx.send(InternalEvent::CoreUpgradeFinished(res));
                });
                tokio::spawn(async move {
                    if let Err(join_err) = handle.await {
                        let _ = tx_err.send(InternalEvent::CoreUpgradeFinished(Err(
                            anyhow::anyhow!("在线升级任务异常退出: {join_err}"),
                        )));
                    }
                });
            }

            CoreCommand::FetchMihomoTags => {
                {
                    let mut snap = self.snapshot.write();
                    if snap.core_update.tags_loading {
                        return true;
                    }
                    snap.core_update.tags_loading = true;
                    snap.core_update.last_error = None;
                    snap.core_update.status_channel = Some(CoreVariant::Mihomo);
                    snap.core_update.status_message = None;
                }
                (self.repaint_notify)();

                let net = self.updater_network_config();
                let snap_clone = Arc::clone(&self.snapshot);
                let notify_clone = Arc::clone(&self.repaint_notify);
                tokio::spawn(async move {
                    match updater::fetch_mihomo_tags(&net, false).await {
                        Ok(tags) => {
                            let count = tags.len();
                            {
                                let mut snap = snap_clone.write();
                                snap.core_update.tags_loading = false;
                                snap.core_update.available_tags = tags;
                                snap.core_update.last_error = None;
                                snap.core_update.status_channel = Some(CoreVariant::Mihomo);
                                snap.core_update.status_message =
                                    Some(format!("已加载 {count} 个 MetaCubeX/mihomo 历史版本"));
                            }
                            notify_clone();
                        }
                        Err(err) => {
                            let msg = format!("{err:#}");
                            {
                                let mut snap = snap_clone.write();
                                snap.core_update.tags_loading = false;
                                snap.core_update.status_channel = Some(CoreVariant::Mihomo);
                                snap.core_update.status_message = None;
                                snap.core_update.last_error = Some(msg.clone());
                            }
                            push_toast_and_notify(
                                &snap_clone,
                                &notify_clone,
                                ToastLevel::Warning,
                                format!("拉取 Mihomo 历史版本标签失败: {msg}"),
                            );
                        }
                    }
                });
            }

            CoreCommand::InstallSpecificCore { tag } => {
                if self.process_mgr.is_attached_external() {
                    self.toast(
                        ToastLevel::Warning,
                        "当前已附着到外部运行中的内核，请先停止外部内核或重启后再安装指定历史版本",
                    );
                    return true;
                }
                let clean_tag = match updater::validate_mihomo_tag(&tag) {
                    Ok(t) => t,
                    Err(err) => {
                        self.toast(ToastLevel::Error, format!("{err:#}"));
                        return true;
                    }
                };
                {
                    let snap_read = self.snapshot.read();
                    let already_installed_exact = self.app_cfg.core == CoreVariant::MihomoSpecific
                        && crate::manager::has_installed_specific_core(&self.data_dir)
                        && self
                            .app_cfg
                            .specific_core_version
                            .as_deref()
                            .is_some_and(|v| cp_types::core_versions_match(v, &clean_tag))
                        && snap_read.core_running
                        && cp_types::core_versions_match(&snap_read.core_version, &clean_tag);
                    drop(snap_read);
                    if already_installed_exact {
                        let msg = if self.app_cfg.language == AppLanguage::EnUs {
                            format!("Already running Mihomo {clean_tag}; no re-download needed")
                        } else {
                            format!("当前已是指定历史版本 ({clean_tag})，无需重复下载")
                        };
                        {
                            let mut snap = self.snapshot.write();
                            snap.core_update.last_error = None;
                            snap.core_update.status_channel = Some(CoreVariant::Mihomo);
                            snap.core_update.status_message = Some(msg.clone());
                        }
                        (self.repaint_notify)();
                        self.toast(ToastLevel::Success, msg);
                        return true;
                    }
                }
                {
                    let mut snap = self.snapshot.write();
                    if snap.core_update.installing_tag.is_some()
                        || snap.core_update.installing_clash_rs
                        || snap.core_update.clash_rs_installing_tag.is_some()
                        || snap.core_update.upgrading
                    {
                        return true;
                    }
                    snap.core_update.installing_tag = Some(clean_tag.clone());
                    snap.core_update.last_error = None;
                    snap.core_update.status_channel = Some(CoreVariant::Mihomo);
                    snap.core_update.status_message =
                        Some(format!("正在下载、解压并验证 Mihomo {clean_tag}..."));
                }
                (self.repaint_notify)();
                self.toast(
                    ToastLevel::Info,
                    format!("开始下载 Mihomo {clean_tag} 并执行冒烟校验..."),
                );

                let data_dir = self.data_dir.clone();
                let net = self.updater_network_config();
                let tx = self.internal_tx.clone();
                let tx_err = tx.clone();
                let tag_for_err = clean_tag.clone();
                let handle = tokio::spawn(async move {
                    let result = updater::stage_specific_core(&clean_tag, &data_dir, &net).await;
                    let _ = tx.send(InternalEvent::SpecificCoreStaged {
                        tag: clean_tag,
                        result,
                    });
                });
                tokio::spawn(async move {
                    if let Err(join_err) = handle.await {
                        let _ = tx_err.send(InternalEvent::SpecificCoreStaged {
                            tag: tag_for_err,
                            result: Err(anyhow::anyhow!("下载任务异常退出: {join_err}")),
                        });
                    }
                });
            }

            CoreCommand::CheckAppUpdate { manual } => {
                self.trigger_app_update_check(manual);
            }

            CoreCommand::SetUpdateCheckInterval(interval) => {
                self.app_cfg.update_check_interval = interval;
                self.app_cfg.auto_check_update = interval != UpdateCheckInterval::Never;
                let is_en = self.app_cfg.language == AppLanguage::EnUs;
                if let Err(err) = dirs::save_app_config(&self.data_dir, &self.app_cfg) {
                    self.toast(
                        ToastLevel::Error,
                        if is_en {
                            format!("Failed to save update check interval: {err:#}")
                        } else {
                            format!("保存检查更新频率失败: {err:#}")
                        },
                    );
                    return true;
                }
                self.sync_configs_to_snapshot();
                self.reconcile_app_update_scheduler(false);
                self.toast(
                    ToastLevel::Success,
                    if is_en {
                        format!("Update check interval set to {}", interval.label_en())
                    } else {
                        format!("检查更新频率已设为: {}", interval.label_zh())
                    },
                );
            }

            CoreCommand::IgnoreUpdateVersion(ver_opt) => {
                let normalized = ver_opt
                    .map(|s| s.trim().trim_start_matches('v').to_string())
                    .unwrap_or_default();
                let is_en = self.app_cfg.language == AppLanguage::EnUs;
                self.app_cfg.ignored_update_version = normalized.clone();
                if let Err(err) = dirs::save_app_config(&self.data_dir, &self.app_cfg) {
                    self.toast(
                        ToastLevel::Error,
                        if is_en {
                            format!("Failed to save ignored update version: {err:#}")
                        } else {
                            format!("保存忽略版本设置失败: {err:#}")
                        },
                    );
                    return true;
                }
                self.sync_configs_to_snapshot();
                self.toast(
                    ToastLevel::Info,
                    if normalized.is_empty() {
                        if is_en {
                            "Cleared ignored update version".to_string()
                        } else {
                            "已取消忽略更新版本".to_string()
                        }
                    } else if is_en {
                        format!("Ignored update version v{normalized}")
                    } else {
                        format!("已忽略版本 v{normalized}（后续有新版本时仍会提醒）")
                    },
                );
            }

            CoreCommand::DownloadAndInstallAppUpdate => {
                {
                    let mut snap = self.snapshot.write();
                    if matches!(
                        snap.app_update.status,
                        AppUpdateStatus::Downloading
                            | AppUpdateStatus::Verifying
                            | AppUpdateStatus::Installing
                    ) {
                        return true;
                    }
                    snap.app_update.status = AppUpdateStatus::Downloading;
                    snap.app_update.downloaded_bytes = 0;
                    snap.app_update.sha256_verified = false;
                    snap.app_update.last_error = None;
                    snap.app_update.status_message = Some("正在下载应用更新包...".to_string());
                }
                (self.repaint_notify)();

                let cached_check = self.pending_app_update.clone();
                let release_repo = self.release_repo.clone();
                let display_ver = self.display_version.clone();
                let is_portable = self.snapshot.read().metrics.is_portable;
                let data_dir = self.data_dir.clone();
                let net = self.updater_network_config();
                let snap_clone = Arc::clone(&self.snapshot);
                let notify_clone = Arc::clone(&self.repaint_notify);
                let tx = self.internal_tx.clone();

                tokio::spawn(async move {
                    let checked = match cached_check {
                        Some(c) if c.is_newer => c,
                        _ => match updater::check_app_update(
                            &release_repo,
                            &display_ver,
                            is_portable,
                            &net,
                        )
                        .await
                        {
                            Ok(c) if c.is_newer => {
                                {
                                    let mut snap = snap_clone.write();
                                    snap.app_update.latest_version =
                                        Some(c.manifest.version.clone());
                                    snap.app_update.release_tag = Some(c.release_tag.clone());
                                    snap.app_update.release_date = c.manifest.release_date.clone();
                                    snap.app_update.release_url = Some(c.release_url.clone());
                                    snap.app_update.asset_name =
                                        c.asset.as_ref().map(|a| a.url.clone());
                                    snap.app_update.asset_size =
                                        c.asset.as_ref().map(|a| a.size).unwrap_or(0);
                                }
                                notify_clone();
                                c
                            }
                            Ok(_) => {
                                let _ = tx.send(InternalEvent::AppUpdateDownloadFailed(
                                    "当前已是最新版本，无需更新".to_string(),
                                ));
                                return;
                            }
                            Err(err) => {
                                let _ = tx.send(InternalEvent::AppUpdateDownloadFailed(format!(
                                    "{err:#}"
                                )));
                                return;
                            }
                        },
                    };

                    let snap_prog = Arc::clone(&snap_clone);
                    let notify_prog = Arc::clone(&notify_clone);
                    let snap_verify = Arc::clone(&snap_clone);
                    let notify_verify = Arc::clone(&notify_clone);

                    let download_res = updater::download_and_verify_app_update(
                        &checked,
                        &data_dir,
                        &net,
                        move |downloaded, total_opt| {
                            {
                                let mut snap = snap_prog.write();
                                snap.app_update.downloaded_bytes = downloaded;
                                if let Some(total) = total_opt.filter(|&t| t > 0) {
                                    if snap.app_update.asset_size == 0 {
                                        snap.app_update.asset_size = total;
                                    }
                                }
                            }
                            notify_prog();
                        },
                        move || {
                            {
                                let mut snap = snap_verify.write();
                                snap.app_update.status = AppUpdateStatus::Verifying;
                                snap.app_update.status_message =
                                    Some("正在执行三方 SHA-256 完整性校验...".to_string());
                            }
                            notify_verify();
                        },
                    )
                    .await;

                    match download_res {
                        Ok(path) => {
                            let is_windows_nsis = cfg!(windows)
                                && !is_portable
                                && path
                                    .extension()
                                    .and_then(|e| e.to_str())
                                    .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
                            let _ = tx.send(InternalEvent::AppUpdateDownloaded {
                                path,
                                is_windows_nsis,
                            });
                        }
                        Err(err) => {
                            let _ =
                                tx.send(InternalEvent::AppUpdateDownloadFailed(format!("{err:#}")));
                        }
                    }
                });
            }

            CoreCommand::OpenReleasePage => {
                let url = {
                    let snap = self.snapshot.read();
                    snap.app_update.release_url.clone().unwrap_or_else(|| {
                        updater::build_release_page_url(
                            &self.release_repo,
                            snap.app_update.release_tag.as_deref(),
                        )
                    })
                };
                if !url.starts_with("https://github.com/")
                    || url.chars().any(|c| c.is_whitespace() || c.is_control())
                {
                    self.toast(
                        ToastLevel::Error,
                        format!("拒绝打开非 GitHub 发布页链接: {url}"),
                    );
                    return true;
                }
                let snap_clone = Arc::clone(&self.snapshot);
                let notify_clone = Arc::clone(&self.repaint_notify);
                tokio::task::spawn_blocking(move || match open::that(&url) {
                    Ok(()) => push_toast_and_notify(
                        &snap_clone,
                        &notify_clone,
                        ToastLevel::Info,
                        format!("已在浏览器打开版本发布页: {url}"),
                    ),
                    Err(err) => push_toast_and_notify(
                        &snap_clone,
                        &notify_clone,
                        ToastLevel::Error,
                        format!("打开发布页失败: {err}"),
                    ),
                });
            }

            CoreCommand::OpenDownloadedInstaller => {
                {
                    let snap = self.snapshot.read();
                    if matches!(
                        snap.app_update.status,
                        AppUpdateStatus::Downloading
                            | AppUpdateStatus::Verifying
                            | AppUpdateStatus::Installing
                    ) {
                        return true;
                    }
                }
                if self.installer_open_inflight.swap(true, Ordering::AcqRel) {
                    return true;
                }
                struct ResetInflightGuard(Arc<AtomicBool>);
                impl Drop for ResetInflightGuard {
                    fn drop(&mut self) {
                        self.0.store(false, Ordering::Release);
                    }
                }
                let inflight_guard = ResetInflightGuard(Arc::clone(&self.installer_open_inflight));

                let is_en = self.app_cfg.language == AppLanguage::EnUs;
                let updates_dir = self.data_dir.join("updates");
                let downloaded_opt = self.snapshot.read().app_update.downloaded_path.clone();
                let validated_installer = downloaded_opt.as_ref().and_then(|p| {
                    updater::validate_verified_update_installer_path(&updates_dir, p).ok()
                });
                let safe_updates_dir = updater::validate_updates_dir_path(&updates_dir).ok();

                if validated_installer.is_none() && safe_updates_dir.is_none() {
                    let msg = if is_en {
                        "No downloaded update installer found."
                    } else {
                        "尚未下载任何更新安装包"
                    };
                    {
                        let mut snap = self.snapshot.write();
                        if snap.app_update.status == AppUpdateStatus::ReadyManual
                            && snap.app_update.downloaded_path == downloaded_opt
                        {
                            snap.app_update.downloaded_path = None;
                            snap.app_update.sha256_verified = false;
                            snap.app_update.last_error = Some(msg.to_string());
                            snap.app_update.status_message = Some(msg.to_string());
                        }
                    }
                    self.toast(ToastLevel::Warning, msg);
                    return true;
                }
                let snap_clone = Arc::clone(&self.snapshot);
                let notify_clone = Arc::clone(&self.repaint_notify);
                let had_downloaded_path = downloaded_opt.is_some();
                #[cfg(target_os = "macos")]
                let mut shutdown_rx = self.shutdown_req_rx.clone();

                tokio::spawn(async move {
                    let _guard = inflight_guard;
                    if let Some(installer) = validated_installer {
                        #[cfg(target_os = "macos")]
                        let open_res: Result<(), String> = {
                            let open_fut = tokio::time::timeout(
                                Duration::from_secs(10),
                                updater::open_verified_macos_installer_async(
                                    &updates_dir,
                                    &installer,
                                ),
                            );
                            let outcome = tokio::select! {
                                biased;
                                Ok(_) = shutdown_rx.wait_for(|&r| r) => return,
                                res = open_fut => res,
                            };
                            match outcome {
                                Ok(Ok(())) => Ok(()),
                                Ok(Err(err)) => Err(format!("{err:#}")),
                                Err(_) => Err(if is_en {
                                    "Timed out waiting for macOS to open the installer (10s)."
                                        .to_string()
                                } else {
                                    "调用系统打开安装包超时（10s）".to_string()
                                }),
                            }
                        };
                        #[cfg(not(target_os = "macos"))]
                        let open_res: Result<(), String> = {
                            let inst_for_open = installer.clone();
                            match tokio::task::spawn_blocking(move || open::that(&inst_for_open))
                                .await
                            {
                                Ok(Ok(())) => Ok(()),
                                Ok(Err(e)) => Err(e.to_string()),
                                Err(j) => Err(j.to_string()),
                            }
                        };

                        match open_res {
                            Ok(()) => {
                                {
                                    let mut snap = snap_clone.write();
                                    if snap.app_update.status == AppUpdateStatus::ReadyManual
                                        && snap.app_update.downloaded_path == downloaded_opt
                                    {
                                        snap.app_update.last_error = None;
                                        snap.app_update.status_message = Some(
                                            if is_en {
                                                "Installer opened. Follow the system prompt to complete the update."
                                            } else {
                                                "已打开更新安装包，请按系统提示完成替换升级"
                                            }
                                            .to_string(),
                                        );
                                    }
                                }
                                push_toast_and_notify(
                                    &snap_clone,
                                    &notify_clone,
                                    ToastLevel::Info,
                                    if is_en {
                                        format!("Opened installer: {}", installer.display())
                                    } else {
                                        format!("已打开更新文件: {}", installer.display())
                                    },
                                );
                                return;
                            }
                            Err(err) => {
                                if let Some(dir) = safe_updates_dir {
                                    let dir_for_open = dir.clone();
                                    if matches!(
                                        tokio::task::spawn_blocking(move || open::that(
                                            &dir_for_open
                                        ))
                                        .await,
                                        Ok(Ok(()))
                                    ) {
                                        {
                                            let mut snap = snap_clone.write();
                                            if snap.app_update.status
                                                == AppUpdateStatus::ReadyManual
                                                && snap.app_update.downloaded_path == downloaded_opt
                                            {
                                                snap.app_update.last_error = Some(err.clone());
                                                snap.app_update.status_message = Some(
                                                    if is_en {
                                                        "Could not launch the installer directly; opened the updates folder instead."
                                                    } else {
                                                        "直接打开安装包失败，已为您打开更新目录，请手动运行安装包"
                                                    }
                                                    .to_string(),
                                                );
                                            }
                                        }
                                        push_toast_and_notify(
                                            &snap_clone,
                                            &notify_clone,
                                            ToastLevel::Info,
                                            if is_en {
                                                format!("Opened updates folder: {}", dir.display())
                                            } else {
                                                format!("已打开更新目录: {}", dir.display())
                                            },
                                        );
                                        return;
                                    }
                                }
                                {
                                    let mut snap = snap_clone.write();
                                    if snap.app_update.status == AppUpdateStatus::ReadyManual
                                        && snap.app_update.downloaded_path == downloaded_opt
                                    {
                                        snap.app_update.last_error = Some(err.clone());
                                        snap.app_update.status_message = Some(
                                            if is_en {
                                                "Failed to open update installer. Check file permissions and try again."
                                            } else {
                                                "打开更新安装包失败，请检查文件权限后重试"
                                            }
                                            .to_string(),
                                        );
                                    }
                                }
                                push_toast_and_notify(
                                    &snap_clone,
                                    &notify_clone,
                                    ToastLevel::Error,
                                    if is_en {
                                        format!("Failed to open update installer: {err}")
                                    } else {
                                        format!("打开更新安装包失败: {err}")
                                    },
                                );
                                return;
                            }
                        }
                    }
                    if let Some(dir) = safe_updates_dir {
                        let dir_for_open = dir.clone();
                        match tokio::task::spawn_blocking(move || open::that(&dir_for_open)).await {
                            Ok(Ok(())) => {
                                {
                                    let mut snap = snap_clone.write();
                                    if snap.app_update.status == AppUpdateStatus::ReadyManual
                                        && snap.app_update.downloaded_path == downloaded_opt
                                    {
                                        if had_downloaded_path {
                                            snap.app_update.downloaded_path = None;
                                            snap.app_update.sha256_verified = false;
                                            snap.app_update.last_error = Some(
                                                if is_en {
                                                    "Downloaded installer file is missing; opened the updates folder instead."
                                                } else {
                                                    "原安装包文件已不存在，已为您打开更新目录"
                                                }
                                                .to_string(),
                                            );
                                        }
                                        snap.app_update.status_message = Some(if is_en {
                                            format!("Opened updates folder: {}", dir.display())
                                        } else {
                                            format!("已打开更新目录: {}", dir.display())
                                        });
                                    }
                                }
                                push_toast_and_notify(
                                    &snap_clone,
                                    &notify_clone,
                                    ToastLevel::Info,
                                    if is_en {
                                        format!("Opened updates folder: {}", dir.display())
                                    } else {
                                        format!("已打开更新目录: {}", dir.display())
                                    },
                                );
                            }
                            Ok(Err(err)) => {
                                let err_str = err.to_string();
                                {
                                    let mut snap = snap_clone.write();
                                    if snap.app_update.status == AppUpdateStatus::ReadyManual
                                        && snap.app_update.downloaded_path == downloaded_opt
                                    {
                                        if had_downloaded_path {
                                            snap.app_update.downloaded_path = None;
                                            snap.app_update.sha256_verified = false;
                                        }
                                        snap.app_update.last_error = Some(err_str.clone());
                                        snap.app_update.status_message = Some(
                                            if is_en {
                                                "Failed to open updates folder."
                                            } else {
                                                "打开更新目录失败"
                                            }
                                            .to_string(),
                                        );
                                    }
                                }
                                push_toast_and_notify(
                                    &snap_clone,
                                    &notify_clone,
                                    ToastLevel::Error,
                                    if is_en {
                                        format!("Failed to open updates folder: {err_str}")
                                    } else {
                                        format!("打开更新目录失败: {err_str}")
                                    },
                                );
                            }
                            Err(join_err) => {
                                let err_str = join_err.to_string();
                                push_toast_and_notify(
                                    &snap_clone,
                                    &notify_clone,
                                    ToastLevel::Error,
                                    if is_en {
                                        format!("Failed to open updates folder: {err_str}")
                                    } else {
                                        format!("打开更新目录失败: {err_str}")
                                    },
                                );
                            }
                        }
                    }
                });
            }

            CoreCommand::SetClashRsQuicCc(preset) => {
                if self.app_cfg.clash_rs_quic_cc == preset {
                    return true;
                }
                let prev = self.app_cfg.clash_rs_quic_cc;
                self.app_cfg.clash_rs_quic_cc = preset;
                if let Err(err) = dirs::save_app_config(&self.data_dir, &self.app_cfg) {
                    self.app_cfg.clash_rs_quic_cc = prev;
                    let is_en = self.app_cfg.language == AppLanguage::EnUs;
                    self.toast(
                        ToastLevel::Error,
                        if is_en {
                            format!("Failed to save QUIC congestion preset: {err:#}")
                        } else {
                            format!("保存 QUIC 拥塞控制预设失败: {err:#}")
                        },
                    );
                    return true;
                }
                self.sync_configs_to_snapshot();
                let is_en = self.app_cfg.language == AppLanguage::EnUs;
                let preset_label = if is_en {
                    preset.label_en()
                } else {
                    preset.label_zh()
                };
                if !self.is_shutdown_requested()
                    && self.app_cfg.core.is_clash_rs()
                    && self.process_mgr.client().is_some()
                {
                    if let Err(err) = self.apply_compiled_config(false).await {
                        self.toast(
                            ToastLevel::Warning,
                            if is_en {
                                format!(
                                    "QUIC preset saved ({preset_label}), but reload failed: {err:#}"
                                )
                            } else {
                                format!(
                                    "QUIC 预设已保存（{preset_label}），但热重载配置失败: {err:#}"
                                )
                            },
                        );
                        return true;
                    }
                }
                self.toast(
                    ToastLevel::Success,
                    if is_en {
                        format!(
                            "Clash RS QUIC BBRv3 preset set to {preset_label} ({})",
                            preset.as_str()
                        )
                    } else {
                        format!(
                            "Clash RS QUIC 拥塞预设已切换为 {preset_label}（{}）",
                            preset.as_str()
                        )
                    },
                );
            }

            CoreCommand::SetClashRsSource(source) => {
                {
                    let snap = self.snapshot.read();
                    if snap.core_update.installing_clash_rs
                        || snap.core_update.installing_tag.is_some()
                        || snap.core_update.clash_rs_installing_tag.is_some()
                        || snap.core_update.upgrading
                    {
                        return true;
                    }
                }
                if self.app_cfg.clash_rs_source == source {
                    return true;
                }
                let prev_source = self.app_cfg.clash_rs_source;
                self.app_cfg.clash_rs_source = source;
                if let Err(err) = dirs::save_app_config(&self.data_dir, &self.app_cfg) {
                    self.app_cfg.clash_rs_source = prev_source;
                    let is_en = self.app_cfg.language == AppLanguage::EnUs;
                    self.toast(
                        ToastLevel::Error,
                        if is_en {
                            format!("Failed to save Clash RS source: {err:#}")
                        } else {
                            format!("保存 Clash RS 发布源失败: {err:#}")
                        },
                    );
                    return true;
                }
                let next_gen = self.clash_rs_source_gen.fetch_add(1, Ordering::AcqRel) + 1;
                {
                    let mut snap = self.snapshot.write();
                    snap.app_config.clash_rs_source = source;
                    snap.core_update.clash_rs_available_tags.clear();
                    snap.core_update.clash_rs_tags_source = None;
                    snap.core_update.clash_rs_tags_loading = false;
                    snap.core_update.latest_clash_rs = None;
                    snap.core_update.status_channel = None;
                    snap.core_update.status_message = None;
                    snap.core_update.last_error = None;
                }
                (self.repaint_notify)();
                let is_en = self.app_cfg.language == AppLanguage::EnUs;
                let repo = source.repo_slug();
                self.toast(
                    ToastLevel::Info,
                    if is_en {
                        format!("Clash RS source set to {repo}")
                    } else {
                        format!("Clash RS 发布源已切换为 {repo}")
                    },
                );
                let net = self.updater_network_config();
                let source_gen_ref = Arc::clone(&self.clash_rs_source_gen);
                let snap_clone = Arc::clone(&self.snapshot);
                let notify_clone = Arc::clone(&self.repaint_notify);
                tokio::spawn(async move {
                    if let Ok(ver) = updater::fetch_latest_clash_rs_version(&net, source).await {
                        let mut snap = snap_clone.write();
                        if snap.app_config.clash_rs_source == source
                            && source_gen_ref.load(Ordering::Acquire) == next_gen
                        {
                            snap.core_update.latest_clash_rs = Some(ver);
                        }
                        drop(snap);
                        (notify_clone)();
                    }
                });
            }

            CoreCommand::FetchClashRsTags { source } => {
                if source != self.app_cfg.clash_rs_source {
                    return true;
                }
                {
                    let mut snap = self.snapshot.write();
                    if snap.core_update.clash_rs_tags_loading {
                        return true;
                    }
                    snap.core_update.clash_rs_tags_loading = true;
                    snap.core_update.last_error = None;
                    snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                    snap.core_update.status_message = None;
                }
                (self.repaint_notify)();

                let source_gen = self.clash_rs_source_gen.load(Ordering::Acquire);
                let source_gen_ref = Arc::clone(&self.clash_rs_source_gen);
                let is_en = self.app_cfg.language == AppLanguage::EnUs;
                let net = self.updater_network_config();
                let snap_clone = Arc::clone(&self.snapshot);
                let notify_clone = Arc::clone(&self.repaint_notify);
                tokio::spawn(async move {
                    let repo = source.repo_slug();
                    match updater::fetch_clash_rs_tags(&net, source, false).await {
                        Ok(tags) => {
                            let count = tags.len();
                            {
                                let mut snap = snap_clone.write();
                                if snap.app_config.clash_rs_source == source
                                    && source_gen_ref.load(Ordering::Acquire) == source_gen
                                {
                                    snap.core_update.clash_rs_tags_loading = false;
                                    snap.core_update.clash_rs_available_tags = tags;
                                    snap.core_update.clash_rs_tags_source = Some(source);
                                    snap.core_update.last_error = None;
                                    snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                                    snap.core_update.status_message = Some(if is_en {
                                        format!("Loaded {count} {repo} releases")
                                    } else {
                                        format!("已加载 {count} 个 {repo} 历史版本")
                                    });
                                }
                            }
                            notify_clone();
                        }
                        Err(err) => {
                            let msg = format!("{err:#}");
                            let still_current = {
                                let mut snap = snap_clone.write();
                                let same = snap.app_config.clash_rs_source == source
                                    && source_gen_ref.load(Ordering::Acquire) == source_gen;
                                if same {
                                    snap.core_update.clash_rs_tags_loading = false;
                                    snap.core_update.status_message = None;
                                    snap.core_update.last_error = Some(msg.clone());
                                    snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                                }
                                same
                            };
                            if still_current {
                                push_toast_and_notify(
                                    &snap_clone,
                                    &notify_clone,
                                    ToastLevel::Warning,
                                    if is_en {
                                        format!("Failed to fetch {repo} release tags: {msg}")
                                    } else {
                                        format!("拉取 {repo} 历史版本失败: {msg}")
                                    },
                                );
                            } else {
                                notify_clone();
                            }
                        }
                    }
                });
            }

            CoreCommand::InstallClashRsCore => {
                if self.process_mgr.is_attached_external() {
                    self.toast(
                        ToastLevel::Warning,
                        "当前已附着到外部运行中的内核，请先停止外部内核或重启后再安装 Clash RS",
                    );
                    return true;
                }
                let source = self.app_cfg.clash_rs_source;
                let source_gen = self.clash_rs_source_gen.load(Ordering::Acquire);
                let is_en = self.app_cfg.language == AppLanguage::EnUs;
                let active_clash_rs_ver = {
                    let mut snap = self.snapshot.write();
                    if snap.core_update.installing_clash_rs
                        || snap.core_update.installing_tag.is_some()
                        || snap.core_update.clash_rs_installing_tag.is_some()
                        || snap.core_update.upgrading
                    {
                        return true;
                    }
                    snap.core_update.installing_clash_rs = true;
                    snap.core_update.last_error = None;
                    snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                    snap.core_update.status_message = Some(if is_en {
                        format!(
                            "Checking latest Clash RS release from {}...",
                            source.repo_slug()
                        )
                    } else {
                        format!("正在检查 {} 的 Clash RS 最新版本...", source.repo_slug())
                    });
                    if self.app_cfg.core.is_clash_rs()
                        && snap.core_running
                        && !snap.core_version.trim().is_empty()
                    {
                        Some(snap.core_version.clone())
                    } else {
                        None
                    }
                };
                (self.repaint_notify)();
                let data_dir = self.data_dir.clone();
                let net = self.updater_network_config();
                let snap_for_cb = Arc::clone(&self.snapshot);
                let notify_for_cb = Arc::clone(&self.repaint_notify);
                let source_gen_for_cb = Arc::clone(&self.clash_rs_source_gen);
                let tx = self.internal_tx.clone();
                let tx_err = tx.clone();
                let handle = tokio::spawn(async move {
                    let result = updater::stage_clash_rs_core_checked(
                        &data_dir,
                        &net,
                        source,
                        active_clash_rs_ver.as_deref(),
                        |remote_tag| {
                            {
                                let mut snap = snap_for_cb.write();
                                if snap.app_config.clash_rs_source == source
                                    && source_gen_for_cb.load(Ordering::Acquire) == source_gen
                                    && !remote_tag.eq_ignore_ascii_case("latest")
                                {
                                    snap.core_update.latest_clash_rs = Some(remote_tag.to_string());
                                }
                                snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                                snap.core_update.status_message = Some(if is_en {
                                    format!(
                                        "Downloading & verifying Clash RS {remote_tag} from {}...",
                                        source.repo_slug()
                                    )
                                } else {
                                    format!(
                                        "发现版本 {remote_tag}，正在从 {} 下载并校验 Clash RS...",
                                        source.repo_slug()
                                    )
                                });
                            }
                            (notify_for_cb)();
                        },
                    )
                    .await;
                    let _ = tx.send(InternalEvent::ClashRsCoreStaged {
                        source,
                        source_gen,
                        pinned_tag: None,
                        result,
                    });
                });
                tokio::spawn(async move {
                    if let Err(join_err) = handle.await {
                        let _ = tx_err.send(InternalEvent::ClashRsCoreStaged {
                            source,
                            source_gen,
                            pinned_tag: None,
                            result: Err(anyhow::anyhow!("下载任务异常退出: {join_err}")),
                        });
                    }
                });
            }

            CoreCommand::InstallClashRsTag { source, tag } => {
                let is_en = self.app_cfg.language == AppLanguage::EnUs;
                if self.process_mgr.is_attached_external() {
                    self.toast(
                        ToastLevel::Warning,
                        if is_en {
                            "Currently attached to an external core; stop it or restart before installing a Clash RS version"
                        } else {
                            "当前已附着到外部运行中的内核，请先停止外部内核或重启后再安装 Clash RS 历史版本"
                        },
                    );
                    return true;
                }
                {
                    let snap = self.snapshot.read();
                    if snap.core_update.installing_clash_rs
                        || snap.core_update.installing_tag.is_some()
                        || snap.core_update.clash_rs_installing_tag.is_some()
                        || snap.core_update.upgrading
                    {
                        return true;
                    }
                }
                let clean_tag = match updater::validate_clash_rs_tag(&tag) {
                    Ok(t) => t,
                    Err(err) => {
                        self.toast(ToastLevel::Error, format!("{err:#}"));
                        return true;
                    }
                };
                if self.app_cfg.clash_rs_source != source {
                    let prev_source = self.app_cfg.clash_rs_source;
                    self.app_cfg.clash_rs_source = source;
                    if let Err(err) = dirs::save_app_config(&self.data_dir, &self.app_cfg) {
                        self.app_cfg.clash_rs_source = prev_source;
                        self.toast(
                            ToastLevel::Error,
                            if is_en {
                                format!("Failed to save Clash RS source: {err:#}")
                            } else {
                                format!("保存 Clash RS 发布源失败: {err:#}")
                            },
                        );
                        return true;
                    }
                    self.clash_rs_source_gen.fetch_add(1, Ordering::AcqRel);
                    {
                        let mut snap = self.snapshot.write();
                        snap.app_config.clash_rs_source = source;
                        snap.core_update.latest_clash_rs = None;
                        if snap.core_update.clash_rs_tags_source != Some(source) {
                            snap.core_update.clash_rs_available_tags.clear();
                            snap.core_update.clash_rs_tags_source = None;
                            snap.core_update.clash_rs_tags_loading = false;
                        }
                    }
                }
                let source_gen = self.clash_rs_source_gen.load(Ordering::Acquire);
                let active_clash_rs_ver = {
                    let mut snap = self.snapshot.write();
                    snap.core_update.installing_clash_rs = true;
                    snap.core_update.clash_rs_installing_tag = Some(clean_tag.clone());
                    snap.core_update.last_error = None;
                    snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                    snap.core_update.status_message = Some(if is_en {
                        format!(
                            "Preparing Clash RS {clean_tag} from {}...",
                            source.repo_slug()
                        )
                    } else {
                        format!(
                            "正在准备从 {} 下载 Clash RS {clean_tag}...",
                            source.repo_slug()
                        )
                    });
                    if self.app_cfg.core.is_clash_rs()
                        && snap.core_running
                        && !snap.core_version.trim().is_empty()
                    {
                        Some(snap.core_version.clone())
                    } else {
                        None
                    }
                };
                (self.repaint_notify)();
                let data_dir = self.data_dir.clone();
                let net = self.updater_network_config();
                let snap_for_cb = Arc::clone(&self.snapshot);
                let notify_for_cb = Arc::clone(&self.repaint_notify);
                let tx = self.internal_tx.clone();
                let tx_err = tx.clone();
                let tag_for_err = clean_tag.clone();
                let handle = tokio::spawn(async move {
                    let result = updater::stage_clash_rs_core_tag_checked(
                        &data_dir,
                        &net,
                        source,
                        Some(&clean_tag),
                        active_clash_rs_ver.as_deref(),
                        |remote_tag| {
                            {
                                let mut snap = snap_for_cb.write();
                                snap.core_update.status_channel = Some(CoreVariant::ClashRs);
                                snap.core_update.status_message = Some(if is_en {
                                    format!(
                                        "Downloading & verifying Clash RS {remote_tag} from {}...",
                                        source.repo_slug()
                                    )
                                } else {
                                    format!(
                                        "正在从 {} 下载并校验 Clash RS {remote_tag}...",
                                        source.repo_slug()
                                    )
                                });
                            }
                            (notify_for_cb)();
                        },
                    )
                    .await;
                    let _ = tx.send(InternalEvent::ClashRsCoreStaged {
                        source,
                        source_gen,
                        pinned_tag: Some(clean_tag),
                        result,
                    });
                });
                tokio::spawn(async move {
                    if let Err(join_err) = handle.await {
                        let _ = tx_err.send(InternalEvent::ClashRsCoreStaged {
                            source,
                            source_gen,
                            pinned_tag: Some(tag_for_err),
                            result: Err(anyhow::anyhow!("下载任务异常退出: {join_err}")),
                        });
                    }
                });
            }

            CoreCommand::FlushSmartCache => {
                if !self.app_cfg.core.supports_smart_features() {
                    self.toast(
                        ToastLevel::Warning,
                        "仅 Mihomo Smart 内核支持清空 Smart 缓存",
                    );
                    return true;
                }
                let Some(client) = self.process_mgr.client().cloned() else {
                    self.toast(
                        ToastLevel::Warning,
                        "Mihomo 内核未运行，无法清空 Smart 缓存",
                    );
                    return true;
                };
                match client.flush_smart_cache().await {
                    Ok(()) => {
                        self.toast(ToastLevel::Success, "已清空 Smart 内核权重与连接历史缓存")
                    }
                    Err(err) => {
                        self.toast(ToastLevel::Error, format!("清空 Smart 缓存失败: {err:#}"));
                    }
                }
            }

            CoreCommand::AddRemoteProfile { mut name, mut url } => {
                if let Some((dl_name, real_url)) = cp_types::parse_subscription_deep_link(&url) {
                    url = real_url;
                    let trimmed_name = name.trim();
                    let is_placeholder_name = trimmed_name.is_empty()
                        || trimmed_name.eq_ignore_ascii_case("install-config")
                        || trimmed_name.eq_ignore_ascii_case("Imported Subscription")
                        || trimmed_name.eq_ignore_ascii_case("Remote Profile");
                    if is_placeholder_name {
                        if let Some(extracted_name) = dl_name {
                            name = extracted_name;
                        }
                    }
                }
                self.toast(ToastLevel::Info, "正在拉取并校验远程订阅配置...");
                let upstream_ver = self.upstream_version.clone();
                let display_ver = self.display_version.clone();
                let timeout_ms = self.app_cfg.subscription_timeout;
                let mixed_port = self
                    .active_system_proxy_port()
                    .unwrap_or(self.mihomo_cfg.mixed_port);
                let global_ua = self
                    .app_cfg
                    .extra
                    .get("userAgent")
                    .and_then(serde_yaml_ng::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let tx = self.internal_tx.clone();

                tokio::spawn(async move {
                    let params = profile::SubscriptionFetchParams {
                        upstream_version: &upstream_ver,
                        display_version: &display_ver,
                        timeout_ms,
                        mixed_port,
                        auth_token: None,
                        user_agent_override: global_ua.as_deref(),
                        prefer_proxy: false,
                        request_headers: &[],
                    };
                    let result = profile::fetch_remote_subscription(&url, &params).await;
                    let _ = tx.send(InternalEvent::RemoteAdd { name, url, result });
                });
            }

            CoreCommand::ImportLocalProfile { name, source_path } => {
                let candidate_yaml =
                    match profile::read_and_validate_local_profile_file(&source_path) {
                        Ok(yaml) => yaml,
                        Err(err) => {
                            self.toast(ToastLevel::Error, format!("导入本地配置失败: {err:#}"));
                            return true;
                        }
                    };
                if let Err(err) = self
                    .preflight_candidate_profile_yaml("_local_new", &candidate_yaml)
                    .await
                {
                    self.toast(
                        ToastLevel::Error,
                        format!("本地配置文件未通过内核校验，已拒绝导入: {err:#}"),
                    );
                    return true;
                }
                let prev_current = self.profile_cfg.current.clone();
                match profile::import_local_profile(
                    &self.data_dir,
                    &mut self.profile_cfg,
                    &name,
                    &source_path,
                ) {
                    Ok(item) => {
                        let is_active =
                            self.profile_cfg.current.as_deref() == Some(item.id.as_str());
                        if is_active && self.process_mgr.client().is_some() {
                            if let Err(err) = self.apply_compiled_config(false).await {
                                self.profile_cfg.current = prev_current;
                                self.profile_cfg.items.retain(|p| p.id != item.id);
                                let _ = fs::remove_file(dirs::profile_file_path(
                                    &self.data_dir,
                                    &item.id,
                                ));
                                let _ =
                                    dirs::save_profile_config(&self.data_dir, &self.profile_cfg);
                                let _ = self.compile_work_config();
                                self.sync_configs_to_snapshot();
                                self.toast(
                                    ToastLevel::Error,
                                    format!("本地配置热重载未通过，已回滚导入: {err:#}"),
                                );
                                return true;
                            }
                        }
                        self.sync_configs_to_snapshot();
                        self.toast(
                            ToastLevel::Success,
                            format!("成功导入本地订阅「{}」", item.name),
                        );
                    }
                    Err(err) => {
                        self.toast(ToastLevel::Error, format!("导入本地配置失败: {err:#}"));
                    }
                }
            }

            CoreCommand::ActivateProfile { id } => {
                let safe_id = match dirs::validate_safe_id(&id) {
                    Ok(s) => s.to_string(),
                    Err(err) => {
                        self.toast(ToastLevel::Error, format!("非法订阅 ID: {err:#}"));
                        return true;
                    }
                };
                let Some(profile_name) = self
                    .profile_cfg
                    .items
                    .iter()
                    .find(|p| p.id == safe_id)
                    .map(|p| p.name.clone())
                else {
                    self.toast(ToastLevel::Error, format!("未找到订阅 ID: {safe_id}"));
                    return true;
                };

                // Pre-flight target profile BEFORE writing `profile.yaml` so cancellation during
                // shutdown can never leave `current` pointing at an unvalidated profile.
                let raw_yaml = match profile::load_profile_raw_yaml(&self.data_dir, &safe_id) {
                    Ok(y) => y,
                    Err(err) => {
                        self.toast(
                            ToastLevel::Error,
                            format!("读取订阅「{profile_name}」失败: {err:#}"),
                        );
                        return true;
                    }
                };
                if let Err(err) = self
                    .preflight_candidate_profile_yaml(&safe_id, &raw_yaml)
                    .await
                {
                    self.toast(
                        ToastLevel::Error,
                        format!("订阅「{profile_name}」校验未通过，已保持原订阅: {err:#}"),
                    );
                    return true;
                }

                let prev_current = self.profile_cfg.current.clone();
                self.profile_cfg.current = Some(safe_id);
                if let Err(err) = dirs::save_profile_config(&self.data_dir, &self.profile_cfg) {
                    self.profile_cfg.current = prev_current;
                    self.toast(ToastLevel::Error, format!("保存订阅切换状态失败: {err:#}"));
                    return true;
                }
                self.sync_configs_to_snapshot();

                if self.process_mgr.client().is_some() {
                    let prev_epoch = self.snapshot.read().groups_structure_epoch;
                    match self.apply_compiled_config(false).await {
                        Ok(()) => {
                            {
                                let mut snap = self.snapshot.write();
                                if snap.groups_structure_epoch == prev_epoch {
                                    snap.groups_structure_epoch =
                                        snap.groups_structure_epoch.wrapping_add(1);
                                }
                            }
                            (self.repaint_notify)();
                            if self.app_cfg.auto_close_connection {
                                if let Some(cli) = self.process_mgr.client() {
                                    let _ = cli.close_all_connections().await;
                                }
                            }
                            self.toast(
                                ToastLevel::Success,
                                format!("已切换并激活订阅「{profile_name}」"),
                            );
                        }
                        Err(err) => {
                            self.profile_cfg.current = prev_current;
                            let _ = dirs::save_profile_config(&self.data_dir, &self.profile_cfg);
                            let _ = self.compile_work_config();
                            self.sync_configs_to_snapshot();
                            self.toast(
                                ToastLevel::Error,
                                format!("订阅「{profile_name}」校验或热重载未通过，已保持原订阅: {err:#}"),
                            );
                        }
                    }
                } else {
                    match self.compile_work_config() {
                        Ok(_) => {
                            {
                                let mut snap = self.snapshot.write();
                                snap.groups_structure_epoch =
                                    snap.groups_structure_epoch.wrapping_add(1);
                            }
                            (self.repaint_notify)();
                            self.toast(
                                ToastLevel::Success,
                                format!("已设为当前订阅「{profile_name}」"),
                            );
                        }
                        Err(err) => {
                            self.profile_cfg.current = prev_current;
                            let _ = dirs::save_profile_config(&self.data_dir, &self.profile_cfg);
                            let _ = self.compile_work_config();
                            self.sync_configs_to_snapshot();
                            self.toast(
                                ToastLevel::Error,
                                format!(
                                    "订阅「{profile_name}」配置无效，已回退原激活订阅: {err:#}"
                                ),
                            );
                        }
                    }
                }
            }

            CoreCommand::UpdateProfile { id } => {
                let global_ua = self
                    .app_cfg
                    .extra
                    .get("userAgent")
                    .and_then(serde_yaml_ng::Value::as_str);
                let target = match profile::resolve_remote_fetch_target_with_data_dir(
                    &self.profile_cfg,
                    global_ua,
                    Some(&self.data_dir),
                    &id,
                ) {
                    Ok(t) => t,
                    Err(err) => {
                        self.toast(ToastLevel::Error, format!("更新订阅失败: {err:#}"));
                        return true;
                    }
                };

                self.toast(ToastLevel::Info, "正在更新远程订阅...");
                let upstream_ver = self.upstream_version.clone();
                let display_ver = self.display_version.clone();
                let timeout_ms = target
                    .timeout_override_ms
                    .unwrap_or(self.app_cfg.subscription_timeout);
                let mixed_port = self
                    .active_system_proxy_port()
                    .unwrap_or(self.mihomo_cfg.mixed_port);
                let tx = self.internal_tx.clone();

                tokio::spawn(async move {
                    let params = profile::SubscriptionFetchParams {
                        upstream_version: &upstream_ver,
                        display_version: &display_ver,
                        timeout_ms,
                        mixed_port,
                        auth_token: target.auth_token.as_deref(),
                        user_agent_override: target.user_agent_override.as_deref(),
                        prefer_proxy: target.prefer_proxy,
                        request_headers: &target.request_headers,
                    };
                    let result = profile::fetch_remote_subscription(&target.url, &params).await;
                    let _ = tx.send(InternalEvent::SingleUpdate {
                        id: target.id,
                        result,
                        silent: false,
                    });
                });
            }

            CoreCommand::UpdateAllProfiles => {
                let global_ua = self
                    .app_cfg
                    .extra
                    .get("userAgent")
                    .and_then(serde_yaml_ng::Value::as_str);
                let targets: Vec<profile::RemoteProfileFetchTarget> = self
                    .profile_cfg
                    .items
                    .iter()
                    .filter_map(|p| {
                        profile::extract_remote_fetch_target_with_data_dir(
                            p,
                            global_ua,
                            Some(&self.data_dir),
                        )
                    })
                    .collect();

                if targets.is_empty() {
                    self.toast(ToastLevel::Info, "当前没有可更新的远程订阅链接");
                    return true;
                }

                self.toast(
                    ToastLevel::Info,
                    format!("正在批量更新 {} 个远程订阅...", targets.len()),
                );

                let upstream_ver = self.upstream_version.clone();
                let display_ver = self.display_version.clone();
                let default_timeout_ms = self.app_cfg.subscription_timeout;
                let mixed_port = self
                    .active_system_proxy_port()
                    .unwrap_or(self.mihomo_cfg.mixed_port);
                let tx = self.internal_tx.clone();

                tokio::spawn(async move {
                    let sem = Arc::new(tokio::sync::Semaphore::new(4));
                    let mut handles = Vec::with_capacity(targets.len());
                    for target in targets {
                        let sem_clone = Arc::clone(&sem);
                        let up_v = upstream_ver.clone();
                        let disp_v = display_ver.clone();
                        handles.push(tokio::spawn(async move {
                            let _permit = sem_clone.acquire_owned().await.ok();
                            let params = profile::SubscriptionFetchParams {
                                upstream_version: &up_v,
                                display_version: &disp_v,
                                timeout_ms: target
                                    .timeout_override_ms
                                    .unwrap_or(default_timeout_ms),
                                mixed_port,
                                auth_token: target.auth_token.as_deref(),
                                user_agent_override: target.user_agent_override.as_deref(),
                                prefer_proxy: target.prefer_proxy,
                                request_headers: &target.request_headers,
                            };
                            let res =
                                profile::fetch_remote_subscription(&target.url, &params).await;
                            (target.id, res)
                        }));
                    }

                    let mut outcomes = Vec::with_capacity(handles.len());
                    for handle in handles {
                        if let Ok(pair) = handle.await {
                            outcomes.push(pair);
                        }
                    }
                    let _ = tx.send(InternalEvent::BulkUpdate { outcomes });
                });
            }

            CoreCommand::DeleteProfile { id } => {
                let safe_id = match dirs::validate_safe_id(&id) {
                    Ok(s) => s.to_string(),
                    Err(err) => {
                        self.toast(ToastLevel::Error, format!("拒绝删除非法订阅 ID: {err:#}"));
                        return true;
                    }
                };

                let removed_name = self
                    .profile_cfg
                    .items
                    .iter()
                    .find(|p| p.id == safe_id)
                    .map(|p| p.name.clone());
                let Some(removed_name) = removed_name else {
                    self.toast(ToastLevel::Warning, "要删除的订阅已不存在");
                    return true;
                };

                self.profile_cfg.items.retain(|p| p.id != safe_id);
                let _ = fs::remove_file(dirs::profile_file_path(&self.data_dir, &safe_id));
                let _ = fs::remove_file(dirs::rule_file_path(&self.data_dir, &safe_id));

                let was_current = self.profile_cfg.current.as_deref() == Some(safe_id.as_str());
                if was_current {
                    self.profile_cfg.current = self.profile_cfg.items.first().map(|p| p.id.clone());
                }

                if let Err(err) = dirs::save_profile_config(&self.data_dir, &self.profile_cfg) {
                    self.toast(ToastLevel::Error, format!("保存订阅删除结果失败: {err:#}"));
                    return true;
                }

                {
                    let mut snap = self.snapshot.write();
                    if snap.editing_profile_id.as_deref() == Some(safe_id.as_str()) {
                        snap.editing_profile_id = None;
                        snap.editing_profile_yaml = Arc::new(String::new());
                        snap.editing_profile_loading = false;
                        snap.editing_profile_saving = false;
                        snap.editing_profile_revision =
                            snap.editing_profile_revision.wrapping_add(1);
                    }
                    if snap.custom_rules_profile_id.as_deref() == Some(safe_id.as_str()) {
                        snap.custom_rules_profile_id = None;
                        snap.custom_rules = ProfileCustomRules::default();
                        snap.custom_rules_revision = snap.custom_rules_revision.wrapping_add(1);
                    }
                }
                self.reconcile_profile_auto_updaters(false);
                self.sync_configs_to_snapshot();

                if was_current && self.process_mgr.client().is_some() {
                    let _ = self.apply_compiled_config(false).await;
                }
                self.toast(ToastLevel::Success, format!("已删除订阅「{removed_name}」"));
            }

            CoreCommand::UpdateProfileMeta {
                id,
                name,
                url,
                auto_update,
                interval,
                overrides,
            } => {
                let safe_id = match dirs::validate_safe_id(&id) {
                    Ok(s) => s.to_string(),
                    Err(err) => {
                        self.toast(ToastLevel::Error, format!("非法订阅 ID: {err:#}"));
                        return true;
                    }
                };
                let prev_profile_cfg = self.profile_cfg.clone();
                let Some(item) = self.profile_cfg.items.iter_mut().find(|p| p.id == safe_id) else {
                    self.toast(ToastLevel::Warning, format!("未找到订阅 ID: {safe_id}"));
                    return true;
                };

                if !name.trim().is_empty() {
                    item.name = name.trim().to_string();
                }
                let cleaned_url = url.map(|u| u.trim().to_string()).filter(|u| !u.is_empty());
                if item.profile_type.eq_ignore_ascii_case("remote") || cleaned_url.is_some() {
                    item.url = cleaned_url;
                }
                item.unknown.insert(
                    "autoUpdate".to_string(),
                    serde_yaml_ng::Value::Bool(auto_update),
                );
                item.interval = interval;

                let clean_overrides: Vec<String> = overrides
                    .into_iter()
                    .filter_map(|oid| dirs::validate_safe_id(&oid).ok().map(str::to_string))
                    .collect();
                let overrides_changed = item.overrides != clean_overrides;
                item.overrides = clean_overrides;
                let updated_name = item.name.clone();

                if let Err(err) = dirs::save_profile_config(&self.data_dir, &self.profile_cfg) {
                    self.profile_cfg = prev_profile_cfg;
                    self.toast(ToastLevel::Error, format!("保存订阅属性失败: {err:#}"));
                    return true;
                }

                let is_current = self.profile_cfg.current.as_deref() == Some(safe_id.as_str());
                if is_current && overrides_changed {
                    if self.process_mgr.client().is_some() {
                        if let Err(err) = self.apply_compiled_config(false).await {
                            self.profile_cfg = prev_profile_cfg;
                            let _ = dirs::save_profile_config(&self.data_dir, &self.profile_cfg);
                            let _ = self.compile_work_config();
                            self.reconcile_profile_auto_updaters(false);
                            self.sync_configs_to_snapshot();
                            self.toast(
                                ToastLevel::Error,
                                format!("订阅覆写组合热重载未通过，已回滚修改: {err:#}"),
                            );
                            return true;
                        }
                    } else {
                        let _ = self.compile_work_config();
                    }
                }

                self.reconcile_profile_auto_updaters(false);
                self.sync_configs_to_snapshot();
                self.toast(
                    ToastLevel::Success,
                    format!("已更新订阅「{updated_name}」属性设置"),
                );
            }

            CoreCommand::LoadProfileRawYaml { id } => {
                {
                    let mut snap = self.snapshot.write();
                    snap.editing_profile_id = Some(id.clone());
                    snap.editing_profile_loading = true;
                    snap.editing_profile_saving = false;
                    snap.editing_profile_yaml = Arc::new(String::new());
                }
                (self.repaint_notify)();

                match profile::load_profile_raw_yaml(&self.data_dir, &id) {
                    Ok(yaml) => {
                        {
                            let mut snap = self.snapshot.write();
                            snap.editing_profile_id = Some(id);
                            snap.editing_profile_yaml = Arc::new(yaml);
                            snap.editing_profile_loading = false;
                            snap.editing_profile_revision =
                                snap.editing_profile_revision.wrapping_add(1);
                        }
                        self.toast(ToastLevel::Info, "已加载订阅原始 YAML 配置");
                    }
                    Err(err) => {
                        {
                            let mut snap = self.snapshot.write();
                            snap.editing_profile_loading = false;
                        }
                        self.toast(ToastLevel::Error, format!("加载订阅 YAML 失败: {err:#}"));
                    }
                }
            }

            CoreCommand::SaveProfileRawYaml { id, yaml_content } => {
                {
                    let mut snap = self.snapshot.write();
                    snap.editing_profile_saving = true;
                }
                (self.repaint_notify)();

                self.execute_save_profile_raw_yaml(id, yaml_content).await;

                {
                    let mut snap = self.snapshot.write();
                    snap.editing_profile_saving = false;
                }
                (self.repaint_notify)();
            }

            CoreCommand::LoadProfileCustomRules { id } => {
                {
                    let mut snap = self.snapshot.write();
                    snap.custom_rules_loading = true;
                    snap.custom_rules_profile_id = Some(id.clone());
                }
                (self.repaint_notify)();

                let effective_id = if id.trim().is_empty() {
                    "default".to_string()
                } else {
                    match dirs::validate_safe_id(&id) {
                        Ok(s) => s.to_string(),
                        Err(err) => {
                            self.snapshot.write().custom_rules_loading = false;
                            self.toast(ToastLevel::Error, format!("非法订阅 ID: {err:#}"));
                            return true;
                        }
                    }
                };

                match factory::load_profile_custom_rules(&self.data_dir, &effective_id) {
                    Ok(rules) => {
                        {
                            let mut snap = self.snapshot.write();
                            snap.custom_rules_profile_id = Some(effective_id);
                            snap.custom_rules = rules;
                            snap.custom_rules_revision = snap.custom_rules_revision.wrapping_add(1);
                            snap.custom_rules_loading = false;
                        }
                        (self.repaint_notify)();
                    }
                    Err(err) => {
                        {
                            let mut snap = self.snapshot.write();
                            snap.custom_rules_loading = false;
                        }
                        self.toast(
                            ToastLevel::Error,
                            format!("加载订阅自定义规则失败: {err:#}"),
                        );
                    }
                }
            }

            CoreCommand::SaveProfileCustomRules { id, rules } => {
                let effective_id = if id.trim().is_empty() {
                    "default".to_string()
                } else {
                    match dirs::validate_safe_id(&id) {
                        Ok(s) => s.to_string(),
                        Err(err) => {
                            self.toast(ToastLevel::Error, format!("非法订阅 ID: {err:#}"));
                            return true;
                        }
                    }
                };
                let rule_path = dirs::custom_rules_file_path(&self.data_dir, &effective_id);
                let prev_raw = fs::read_to_string(&rule_path).ok();

                match factory::save_profile_custom_rules(&self.data_dir, &effective_id, &rules) {
                    Ok(cleaned) => {
                        let current_effective = self
                            .profile_cfg
                            .current
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("default");
                        if effective_id == current_effective {
                            if !self.is_shutdown_requested() && self.process_mgr.client().is_some()
                            {
                                if let Err(err) = self.apply_compiled_config(false).await {
                                    match prev_raw {
                                        Some(prev) => {
                                            let _ = dirs::atomic_write_str(&rule_path, &prev);
                                        }
                                        None => {
                                            let _ = fs::remove_file(&rule_path);
                                        }
                                    }
                                    let _ = self.compile_work_config();
                                    self.toast(
                                        ToastLevel::Error,
                                        format!(
                                            "自定义规则热重载未通过，已回滚原规则文件: {err:#}"
                                        ),
                                    );
                                    return true;
                                }
                            } else {
                                let _ = self.compile_work_config();
                            }
                        }

                        {
                            let mut snap = self.snapshot.write();
                            snap.custom_rules_profile_id = Some(effective_id);
                            snap.custom_rules = cleaned;
                            snap.custom_rules_revision = snap.custom_rules_revision.wrapping_add(1);
                        }
                        self.toast(ToastLevel::Success, "自定义规则已保存并生效");
                    }
                    Err(err) => {
                        self.toast(ToastLevel::Error, format!("保存自定义规则失败: {err:#}"));
                    }
                }
            }

            CoreCommand::LoadRuntimeConfigYaml => {
                {
                    let mut snap = self.snapshot.write();
                    snap.runtime_config_loading = true;
                }
                (self.repaint_notify)();

                let work_cfg_path = dirs::work_config_path(&self.data_dir);
                if !work_cfg_path.exists() {
                    let _ = self.compile_work_config();
                }

                match fs::read_to_string(&work_cfg_path) {
                    Ok(yaml) => {
                        {
                            let mut snap = self.snapshot.write();
                            snap.runtime_config_yaml = Arc::new(yaml);
                            snap.runtime_config_loading = false;
                            snap.runtime_config_revision =
                                snap.runtime_config_revision.wrapping_add(1);
                        }
                        (self.repaint_notify)();
                    }
                    Err(err) => {
                        {
                            let mut snap = self.snapshot.write();
                            snap.runtime_config_loading = false;
                        }
                        self.toast(
                            ToastLevel::Error,
                            format!("读取运行时配置 work/config.yaml 失败: {err}"),
                        );
                    }
                }
            }

            CoreCommand::AddQuickRule {
                rule_type,
                payload,
                target,
            } => {
                let rule_id = self
                    .profile_cfg
                    .current
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .and_then(|s| dirs::validate_safe_id(s).ok())
                    .unwrap_or("default")
                    .to_string();
                let rule_path = dirs::rule_file_path(&self.data_dir, &rule_id);
                let prev_rule_content = fs::read_to_string(&rule_path).ok();

                let sync_open_custom_rules = |this: &Self, active_id: &str| {
                    if let Ok(loaded) =
                        factory::load_profile_custom_rules(&this.data_dir, active_id)
                    {
                        let mut changed = false;
                        {
                            let mut snap = this.snapshot.write();
                            let matches_open =
                                snap.custom_rules_profile_id
                                    .as_deref()
                                    .is_some_and(|open_id| {
                                        open_id == active_id
                                            || (active_id == "default" && open_id.trim().is_empty())
                                    });
                            if matches_open {
                                snap.custom_rules = loaded;
                                snap.custom_rules_revision =
                                    snap.custom_rules_revision.wrapping_add(1);
                                changed = true;
                            }
                        }
                        if changed {
                            (this.repaint_notify)();
                        }
                    }
                };

                match profile::add_quick_rule(
                    &self.data_dir,
                    self.profile_cfg.current.as_deref(),
                    &rule_type,
                    &payload,
                    &target,
                ) {
                    Ok(formatted) => {
                        sync_open_custom_rules(self, &rule_id);

                        if !self.is_shutdown_requested() && self.process_mgr.client().is_some() {
                            match self.apply_compiled_config(false).await {
                                Ok(()) => {
                                    self.toast(
                                        ToastLevel::Success,
                                        format!("已添加快捷规则并热重载生效: {formatted}"),
                                    );
                                }
                                Err(err) => {
                                    match prev_rule_content {
                                        Some(prev) => {
                                            let _ = dirs::atomic_write_str(&rule_path, &prev);
                                        }
                                        None => {
                                            let _ = fs::remove_file(&rule_path);
                                        }
                                    }
                                    sync_open_custom_rules(self, &rule_id);
                                    let _ = self.compile_work_config();
                                    self.toast(
                                        ToastLevel::Error,
                                        format!(
                                            "快捷规则热重载未通过，已自动回滚规则文件: {err:#}"
                                        ),
                                    );
                                }
                            }
                        } else {
                            let _ = self.compile_work_config();
                            self.toast(ToastLevel::Success, format!("已保存快捷规则: {formatted}"));
                        }
                    }
                    Err(err) => {
                        self.toast(ToastLevel::Error, format!("添加快捷规则失败: {err:#}"));
                    }
                }
            }

            CoreCommand::SetRuleDisabled { index, disabled } => {
                if !self.app_cfg.core.supports_rule_disable() {
                    let is_en = self.app_cfg.language == AppLanguage::EnUs;
                    self.toast(
                        ToastLevel::Warning,
                        if is_en {
                            "Clash RS does not support disabling individual rules"
                        } else {
                            "当前内核不支持单独禁用规则"
                        },
                    );
                    return true;
                }
                let Some(client) = self.process_mgr.client().cloned() else {
                    self.toast(
                        ToastLevel::Warning,
                        "Mihomo 内核未运行，无法切换规则启用状态",
                    );
                    return true;
                };

                {
                    let mut snap = self.snapshot.write();
                    let rules = Arc::make_mut(&mut snap.rules);
                    let pos_opt = rules
                        .iter()
                        .position(|r| r.index == index)
                        .or_else(|| (index < rules.len()).then_some(index));
                    if let Some(pos) = pos_opt {
                        rules[pos]
                            .extra
                            .get_or_insert_with(RuleExtraInfo::default)
                            .disabled = disabled;
                    }
                }
                (self.repaint_notify)();

                match abort_on_shutdown!(
                    self.shutdown_req_rx,
                    client.set_rule_disabled(index, disabled)
                ) {
                    Ok(()) => {
                        if let Ok(fresh_rules) = client.get_rules().await {
                            self.snapshot.write().rules = Arc::new(fresh_rules);
                            (self.repaint_notify)();
                        }
                        let action = if disabled {
                            "已临时禁用"
                        } else {
                            "已恢复启用"
                        };
                        self.toast(ToastLevel::Info, format!("规则 #{index} {action}"));
                    }
                    Err(err) => {
                        if let Ok(fresh_rules) = client.get_rules().await {
                            self.snapshot.write().rules = Arc::new(fresh_rules);
                            (self.repaint_notify)();
                        }
                        self.toast(
                            ToastLevel::Error,
                            format!("切换规则 #{index} 启用状态失败: {err:#}"),
                        );
                    }
                }
            }

            CoreCommand::SetFindProcessMode(mode) => {
                if !self.app_cfg.core.supports_find_process_mode() {
                    let is_en = self.app_cfg.language == AppLanguage::EnUs;
                    self.toast(
                        ToastLevel::Warning,
                        if is_en {
                            "Clash RS does not support process lookup"
                        } else {
                            "当前内核不支持进程识别"
                        },
                    );
                    return true;
                }
                let prev_mode = self.mihomo_cfg.find_process_mode;
                self.mihomo_cfg.find_process_mode = mode;
                if let Err(err) = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg) {
                    self.mihomo_cfg.find_process_mode = prev_mode;
                    self.toast(ToastLevel::Error, format!("保存进程匹配模式失败: {err:#}"));
                    return true;
                }
                let _ = self.compile_work_config();
                self.sync_configs_to_snapshot();

                if let Some(client) = self
                    .process_mgr
                    .client()
                    .cloned()
                    .filter(|_| !self.is_shutdown_requested())
                {
                    let patch = serde_json::json!({ "find-process-mode": mode.as_str() });
                    if let Err(err) =
                        abort_on_shutdown!(self.shutdown_req_rx, client.patch_configs(&patch))
                    {
                        self.mihomo_cfg.find_process_mode = prev_mode;
                        let _ = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg);
                        let _ = self.compile_work_config();
                        self.sync_configs_to_snapshot();
                        self.toast(
                            ToastLevel::Error,
                            format!("热更新内核进程匹配模式失败: {err:#}"),
                        );
                        return true;
                    }
                }
                self.toast(
                    ToastLevel::Success,
                    format!("进程查找模式已更新为 {}", mode.as_str()),
                );
            }

            CoreCommand::SetTcpConcurrent(enable) => {
                if !self.app_cfg.core.supports_tcp_concurrent() {
                    self.toast(
                        ToastLevel::Info,
                        "Clash RS 已内置 Happy Eyeballs 并发建连，无需单独配置 tcp-concurrent",
                    );
                    return true;
                }
                let prev = self.mihomo_cfg.tcp_concurrent;
                let prev_extra = self.mihomo_cfg.extra.remove("tcp-concurrent");
                self.mihomo_cfg.tcp_concurrent = enable;
                if let Err(err) = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg) {
                    self.mihomo_cfg.tcp_concurrent = prev;
                    if let Some(v) = prev_extra {
                        self.mihomo_cfg
                            .extra
                            .insert("tcp-concurrent".to_string(), v);
                    }
                    self.toast(
                        ToastLevel::Error,
                        format!("保存 TCP 并发拨号设置失败: {err:#}"),
                    );
                    return true;
                }
                let _ = self.compile_work_config();
                self.sync_configs_to_snapshot();

                if let Some(client) = self
                    .process_mgr
                    .client()
                    .cloned()
                    .filter(|_| !self.is_shutdown_requested())
                {
                    let patch = serde_json::json!({ "tcp-concurrent": enable });
                    if let Err(err) =
                        abort_on_shutdown!(self.shutdown_req_rx, client.patch_configs(&patch))
                    {
                        self.mihomo_cfg.tcp_concurrent = prev;
                        if let Some(v) = prev_extra {
                            self.mihomo_cfg
                                .extra
                                .insert("tcp-concurrent".to_string(), v);
                        }
                        let _ = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg);
                        let _ = self.compile_work_config();
                        self.sync_configs_to_snapshot();
                        self.toast(
                            ToastLevel::Error,
                            format!("热更新内核 TCP 并发拨号失败: {err:#}"),
                        );
                        return true;
                    }
                }
                self.toast(
                    ToastLevel::Success,
                    if enable {
                        "已开启 TCP 并发拨号 (tcp-concurrent)"
                    } else {
                        "已关闭 TCP 并发拨号"
                    },
                );
            }

            CoreCommand::AddNetworkLatencyTarget(target) => {
                let parsed_url = match normalize_latency_target_url(&target.url) {
                    Ok(u) => u,
                    Err(err) => {
                        self.toast(ToastLevel::Warning, format!("{err:#}"));
                        return true;
                    }
                };
                let url_str = parsed_url.to_string();
                let name = if target.name.trim().is_empty() {
                    parsed_url.host_str().unwrap_or("Custom").to_string()
                } else {
                    target.name.trim().to_string()
                };

                if let Some(existing) = self
                    .app_cfg
                    .network_latency_targets
                    .iter_mut()
                    .find(|t| t.url.eq_ignore_ascii_case(&url_str))
                {
                    existing.name = name.clone();
                } else {
                    self.app_cfg
                        .network_latency_targets
                        .push(NetworkLatencyTarget {
                            name: name.clone(),
                            url: url_str,
                        });
                }

                if let Err(err) = dirs::save_app_config(&self.data_dir, &self.app_cfg) {
                    self.toast(
                        ToastLevel::Error,
                        format!("保存自定义测速目标失败: {err:#}"),
                    );
                    return true;
                }
                self.sync_configs_to_snapshot();
                self.toast(
                    ToastLevel::Success,
                    format!("已保存连通性测速目标「{name}」"),
                );
            }

            CoreCommand::RemoveNetworkLatencyTarget { url } => {
                let trimmed = url.trim();
                let normalized_opt = normalize_latency_target_url(trimmed)
                    .ok()
                    .map(|u| u.to_string());
                let before_len = self.app_cfg.network_latency_targets.len();
                self.app_cfg.network_latency_targets.retain(|t| {
                    !t.url.eq_ignore_ascii_case(trimmed)
                        && normalized_opt
                            .as_deref()
                            .is_none_or(|norm| !t.url.eq_ignore_ascii_case(norm))
                });
                if self.app_cfg.network_latency_targets.len() != before_len {
                    if let Err(err) = dirs::save_app_config(&self.data_dir, &self.app_cfg) {
                        self.toast(ToastLevel::Error, format!("保存测速目标列表失败: {err:#}"));
                        return true;
                    }
                    {
                        let mut snap = self.snapshot.write();
                        snap.network_probe.latency_results.remove(trimmed);
                        if let Some(ref norm) = normalized_opt {
                            snap.network_probe.latency_results.remove(norm);
                        }
                    }
                    self.sync_configs_to_snapshot();
                    self.toast(ToastLevel::Info, "已移除自定义测速目标");
                }
            }

            CoreCommand::RunNetworkLatencyProbe => {
                let mut targets = cp_types::default_builtin_latency_targets();
                let mut seen_urls: HashSet<String> =
                    targets.iter().map(|t| t.url.to_ascii_lowercase()).collect();
                for custom in &self.app_cfg.network_latency_targets {
                    if !custom.url.trim().is_empty()
                        && seen_urls.insert(custom.url.trim().to_ascii_lowercase())
                    {
                        targets.push(custom.clone());
                    }
                }

                let proxy_port = self.effective_probe_proxy_port();
                let my_seq = {
                    let mut snap = self.snapshot.write();
                    let seq = self.latency_probe_seq.fetch_add(1, Ordering::AcqRel) + 1;
                    snap.network_probe.latency_testing = true;
                    snap.network_probe.latency_results.clear();
                    seq
                };
                (self.repaint_notify)();

                let snap_clone = Arc::clone(&self.snapshot);
                let seq_clone = Arc::clone(&self.latency_probe_seq);
                let notify_clone = Arc::clone(&self.repaint_notify);
                tokio::spawn(async move {
                    let builder = reqwest::Client::builder()
                        .timeout(Duration::from_millis(5_000))
                        .user_agent("Mozilla/5.0 (compatible; ClashMacaron/2.0)");
                    let client_res = match proxy_port {
                        Some(port) => reqwest::Proxy::all(format!("http://127.0.0.1:{port}"))
                            .and_then(|p| builder.proxy(p).build()),
                        None => builder.no_proxy().build(),
                    };

                    match client_res {
                        Ok(http_cli) => {
                            let mut set = tokio::task::JoinSet::new();
                            for target in targets {
                                let cli = http_cli.clone();
                                let url = target.url.clone();
                                set.spawn(async move {
                                    let started = Instant::now();
                                    let elapsed_opt = match cli.get(&url).send().await {
                                        Ok(resp)
                                            if !matches!(resp.status().as_u16(), 502..=504) =>
                                        {
                                            Some((started.elapsed().as_millis() as u32).max(1))
                                        }
                                        _ => None,
                                    };
                                    (url, elapsed_opt)
                                });
                            }

                            while let Some(joined) = set.join_next().await {
                                if seq_clone.load(Ordering::Acquire) != my_seq {
                                    set.abort_all();
                                    return;
                                }
                                if let Ok((url, ms_opt)) = joined {
                                    let committed = {
                                        let mut snap = snap_clone.write();
                                        try_commit_single_latency_probe_result(
                                            &mut snap, &seq_clone, my_seq, url, ms_opt,
                                        )
                                    };
                                    if !committed {
                                        set.abort_all();
                                        return;
                                    }
                                    notify_clone();
                                }
                            }

                            let finished = {
                                let mut snap = snap_clone.write();
                                try_finish_latency_probe(&mut snap, &seq_clone, my_seq)
                            };
                            if finished {
                                notify_clone();
                            }
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "failed to build network latency probe client");
                            let mut failed = BTreeMap::new();
                            for target in targets {
                                failed.insert(target.url, None);
                            }
                            let committed = {
                                let mut snap = snap_clone.write();
                                try_commit_latency_probe_result(
                                    &mut snap, &seq_clone, my_seq, failed,
                                )
                            };
                            if committed {
                                notify_clone();
                            }
                        }
                    }
                });
            }

            CoreCommand::RunExitIpProbe(provider_opt) => {
                if let Some(new_provider) = provider_opt {
                    if self.app_cfg.network_ip_provider != new_provider {
                        self.app_cfg.network_ip_provider = new_provider;
                        let _ = dirs::save_app_config(&self.data_dir, &self.app_cfg);
                        self.sync_configs_to_snapshot();
                    }
                }
                let provider = self.app_cfg.network_ip_provider;
                let proxy_port = self.effective_probe_proxy_port();

                let my_seq = {
                    let mut snap = self.snapshot.write();
                    let seq = self.exit_ip_probe_seq.fetch_add(1, Ordering::AcqRel) + 1;
                    snap.network_probe.ip_loading = true;
                    snap.network_probe.ip_error = None;
                    seq
                };
                (self.repaint_notify)();

                let snap_clone = Arc::clone(&self.snapshot);
                let seq_clone = Arc::clone(&self.exit_ip_probe_seq);
                let notify_clone = Arc::clone(&self.repaint_notify);
                let widget_pub = self.widget_publisher.clone();
                tokio::spawn(async move {
                    let probe_res = async {
                        let builder = reqwest::Client::builder()
                            .timeout(Duration::from_secs(10))
                            .user_agent("curl/8.7.1");
                        let cli = match proxy_port {
                            Some(port) => {
                                let proxy = reqwest::Proxy::all(format!("http://127.0.0.1:{port}"))
                                    .context("构造本地混合端口代理失败")?;
                                builder.proxy(proxy).build()
                            }
                            None => builder.no_proxy().build(),
                        }
                        .context("初始化出口 IP 检测客户端失败")?;

                        let resp = cli
                            .get(provider.endpoint_url())
                            .header(reqwest::header::ACCEPT, "application/json")
                            .send()
                            .await
                            .with_context(|| {
                                format!("请求 {} 出口 IP 接口失败", provider.display_name())
                            })?;
                        let status = resp.status();
                        if !status.is_success() {
                            anyhow::bail!(
                                "{} 返回异常 HTTP 状态码: {status}",
                                provider.display_name()
                            );
                        }
                        let body = resp.text().await.context("读取出口 IP 响应内容失败")?;
                        parse_exit_ip_geo_json(provider, &body)
                    }
                    .await;

                    let committed = {
                        let mut snap = snap_clone.write();
                        try_commit_exit_ip_probe_result(&mut snap, &seq_clone, my_seq, probe_res)
                    };
                    if committed {
                        notify_clone();
                        widget_pub.notify_immediate();
                    }
                });
            }

            CoreCommand::PreviewRoute(query) => {
                let Some((clean_target, effective_port)) =
                    normalize_route_preview_target(&query.host_or_ip, query.dst_port)
                else {
                    {
                        let mut snap = self.snapshot.write();
                        let _ = self.route_preview_seq.fetch_add(1, Ordering::AcqRel) + 1;
                        snap.network_probe.route_preview_loading = false;
                        snap.network_probe.route_preview_error =
                            Some("请输入有效的主机域名或 IP 地址".to_string());
                    }
                    (self.repaint_notify)();
                    return true;
                };

                let my_seq = {
                    let mut snap = self.snapshot.write();
                    let seq = self.route_preview_seq.fetch_add(1, Ordering::AcqRel) + 1;
                    snap.network_probe.route_preview_loading = true;
                    snap.network_probe.route_preview_error = None;
                    seq
                };
                (self.repaint_notify)();

                let client_opt = self.process_mgr.client().cloned();
                let snap_clone = Arc::clone(&self.snapshot);
                let seq_clone = Arc::clone(&self.route_preview_seq);
                let notify_clone = Arc::clone(&self.repaint_notify);
                let data_dir = self.data_dir.clone();

                tokio::spawn(async move {
                    let mut dns_answers = Vec::new();
                    let mut resolved_ips = Vec::new();
                    let mut dns_error = None;

                    if let Ok(ip) = clean_target.parse::<IpAddr>() {
                        resolved_ips.push(ip.to_string());
                    } else if let Some(ref cli) = client_opt {
                        let (a_res, aaaa_res) = tokio::join!(
                            cli.query_dns(&clean_target, "A"),
                            cli.query_dns(&clean_target, "AAAA")
                        );
                        let mut seen_ips = HashSet::new();
                        match (&a_res, &aaaa_res) {
                            (Err(e1), Err(_)) => {
                                dns_error = Some(format!("{e1:#}"));
                            }
                            _ => {
                                for ans in a_res
                                    .unwrap_or_default()
                                    .into_iter()
                                    .chain(aaaa_res.unwrap_or_default())
                                {
                                    let trimmed_data = ans.data.trim();
                                    if let Ok(ip) = trimmed_data.parse::<IpAddr>() {
                                        let ip_s = ip.to_string();
                                        if seen_ips.insert(ip_s.clone()) {
                                            resolved_ips.push(ip_s);
                                        }
                                    }
                                    dns_answers.push(ans);
                                }
                            }
                        }
                    }

                    let (mode, rules_arc, groups_arc, rule_providers_arc) = {
                        let snap = snap_clone.read();
                        (
                            snap.mihomo_config.mode,
                            Arc::clone(&snap.rules),
                            Arc::clone(&snap.groups),
                            Arc::clone(&snap.rule_providers),
                        )
                    };

                    let rule_provider_behaviors: HashMap<String, String> = rule_providers_arc
                        .iter()
                        .map(|rp| (rp.name.clone(), rp.behavior.clone()))
                        .collect();
                    let match_ctx = RouteMatchContext {
                        data_dir: Some(data_dir),
                        mmdb_override: None,
                        rule_provider_behaviors,
                        src_port: None,
                    };

                    let outcome = evaluate_route_preview_with_context(
                        &query,
                        &clean_target,
                        effective_port,
                        mode,
                        &rules_arc,
                        &groups_arc,
                        dns_answers,
                        resolved_ips,
                        dns_error,
                        &match_ctx,
                    );

                    let committed = {
                        let mut snap = snap_clone.write();
                        try_commit_route_preview_result(&mut snap, &seq_clone, my_seq, outcome)
                    };
                    if committed {
                        notify_clone();
                    }
                });
            }

            CoreCommand::AddLocalOverride { name, content } => {
                if let Err(err) = factory::validate_override_yaml(&content) {
                    self.toast(ToastLevel::Error, format!("本地覆写语法无效: {err:#}"));
                    return true;
                }
                let id = profile::generate_profile_id();
                let display_name = if name.trim().is_empty() {
                    format!("本地覆写 {id}")
                } else {
                    name.trim().to_string()
                };
                let path = dirs::override_file_path(&self.data_dir, &id, "yaml");
                if let Err(err) = dirs::atomic_write_str(&path, &content) {
                    self.toast(ToastLevel::Error, format!("写入本地覆写文件失败: {err:#}"));
                    return true;
                }
                self.override_cfg.items.push(OverrideItem {
                    id,
                    name: display_name.clone(),
                    override_type: "local".to_string(),
                    url: None,
                    ext: "yaml".to_string(),
                    global: false,
                    updated: Some(profile::now_unix_ms()),
                    extra: BTreeMap::new(),
                });
                if let Err(err) = dirs::save_override_config(&self.data_dir, &self.override_cfg) {
                    self.toast(ToastLevel::Error, format!("保存覆写配置失败: {err:#}"));
                    return true;
                }
                self.sync_configs_to_snapshot();
                self.toast(
                    ToastLevel::Success,
                    format!("已新建本地覆写「{display_name}」"),
                );
            }

            CoreCommand::AddRemoteOverride { name, url } => {
                self.toast(ToastLevel::Info, "正在拉取远程覆写配置...");
                let upstream_ver = self.upstream_version.clone();
                let display_ver = self.display_version.clone();
                let timeout_ms = self.app_cfg.subscription_timeout;
                let mixed_port = self
                    .active_system_proxy_port()
                    .unwrap_or(self.mihomo_cfg.mixed_port);
                let tx = self.internal_tx.clone();

                tokio::spawn(async move {
                    let params = profile::SubscriptionFetchParams {
                        upstream_version: &upstream_ver,
                        display_version: &display_ver,
                        timeout_ms,
                        mixed_port,
                        auth_token: None,
                        user_agent_override: None,
                        prefer_proxy: false,
                        request_headers: &[],
                    };
                    let result = profile::fetch_remote_override(&url, None, &params).await;
                    let _ = tx.send(InternalEvent::RemoteOverrideAdd { name, url, result });
                });
            }

            CoreCommand::UpdateRemoteOverride { id } => {
                let safe_id = match dirs::validate_safe_id(&id) {
                    Ok(s) => s.to_string(),
                    Err(err) => {
                        self.toast(ToastLevel::Error, format!("非法覆写 ID: {err:#}"));
                        return true;
                    }
                };
                let Some(item) = self.override_cfg.items.iter().find(|i| i.id == safe_id) else {
                    self.toast(ToastLevel::Warning, "未找到对应的远程覆写项");
                    return true;
                };
                let Some(url) = item
                    .url
                    .as_deref()
                    .map(str::trim)
                    .filter(|u| !u.is_empty())
                    .map(str::to_string)
                else {
                    self.toast(ToastLevel::Warning, "该覆写项为本地文件，无远程更新链接");
                    return true;
                };
                let ext_hint = item.ext.clone();

                self.toast(
                    ToastLevel::Info,
                    format!("正在更新远程覆写「{}」...", item.name),
                );
                let upstream_ver = self.upstream_version.clone();
                let display_ver = self.display_version.clone();
                let timeout_ms = self.app_cfg.subscription_timeout;
                let mixed_port = self
                    .active_system_proxy_port()
                    .unwrap_or(self.mihomo_cfg.mixed_port);
                let tx = self.internal_tx.clone();

                tokio::spawn(async move {
                    let params = profile::SubscriptionFetchParams {
                        upstream_version: &upstream_ver,
                        display_version: &display_ver,
                        timeout_ms,
                        mixed_port,
                        auth_token: None,
                        user_agent_override: None,
                        prefer_proxy: false,
                        request_headers: &[],
                    };
                    let result =
                        profile::fetch_remote_override(&url, Some(&ext_hint), &params).await;
                    let _ = tx.send(InternalEvent::RemoteOverrideUpdate {
                        id: safe_id,
                        result,
                    });
                });
            }

            CoreCommand::ToggleGlobalOverride { id, global } => {
                let safe_id = match dirs::validate_safe_id(&id) {
                    Ok(s) => s.to_string(),
                    Err(err) => {
                        self.toast(ToastLevel::Error, format!("非法覆写 ID: {err:#}"));
                        return true;
                    }
                };
                let Some(idx) = self.override_cfg.items.iter().position(|i| i.id == safe_id) else {
                    self.toast(ToastLevel::Warning, "未找到对应的覆写项");
                    return true;
                };

                let prev_global = self.override_cfg.items[idx].global;
                self.override_cfg.items[idx].global = global;
                let ov_name = self.override_cfg.items[idx].name.clone();
                if let Err(err) = dirs::save_override_config(&self.data_dir, &self.override_cfg) {
                    self.override_cfg.items[idx].global = prev_global;
                    self.toast(ToastLevel::Error, format!("保存全局覆写状态失败: {err:#}"));
                    return true;
                }
                self.sync_configs_to_snapshot();

                if self.process_mgr.client().is_some() {
                    if let Err(err) = self.apply_compiled_config(false).await {
                        self.override_cfg.items[idx].global = prev_global;
                        let _ = dirs::save_override_config(&self.data_dir, &self.override_cfg);
                        let _ = self.compile_work_config();
                        self.sync_configs_to_snapshot();
                        self.toast(
                            ToastLevel::Error,
                            format!("全局覆写「{ov_name}」热重载失败，已自动回退: {err:#}"),
                        );
                        return true;
                    }
                } else {
                    let _ = self.compile_work_config();
                }

                let state_str = if global {
                    "已开启全局生效"
                } else {
                    "已关闭全局生效"
                };
                self.toast(ToastLevel::Success, format!("覆写「{ov_name}」{state_str}"));
            }

            CoreCommand::DeleteOverride { id } => {
                let safe_id = match dirs::validate_safe_id(&id) {
                    Ok(s) => s.to_string(),
                    Err(err) => {
                        self.toast(ToastLevel::Error, format!("非法覆写 ID: {err:#}"));
                        return true;
                    }
                };
                let was_active = self.is_override_active_for_current(&safe_id);
                let Some(pos) = self.override_cfg.items.iter().position(|i| i.id == safe_id) else {
                    self.toast(ToastLevel::Warning, "要删除的覆写项已不存在");
                    return true;
                };
                let removed = self.override_cfg.items.remove(pos);

                let resolved_path =
                    dirs::resolve_existing_override_path(&self.data_dir, &safe_id, &removed.ext);
                let _ = fs::remove_file(resolved_path);
                for ext in [&removed.ext as &str, "yaml", "yml", "js", "log"] {
                    let _ =
                        fs::remove_file(dirs::override_file_path(&self.data_dir, &safe_id, ext));
                }

                let mut profiles_touched = false;
                for prof in &mut self.profile_cfg.items {
                    let before = prof.overrides.len();
                    prof.overrides.retain(|oid| oid != &safe_id);
                    if prof.overrides.len() != before {
                        profiles_touched = true;
                    }
                }
                if profiles_touched {
                    let _ = dirs::save_profile_config(&self.data_dir, &self.profile_cfg);
                }
                let _ = dirs::save_override_config(&self.data_dir, &self.override_cfg);

                {
                    let mut snap = self.snapshot.write();
                    if snap.editing_override_id.as_deref() == Some(safe_id.as_str()) {
                        snap.editing_override_id = None;
                        snap.editing_override_yaml = Arc::new(String::new());
                        snap.editing_override_loading = false;
                        snap.editing_override_saving = false;
                        snap.editing_override_revision =
                            snap.editing_override_revision.wrapping_add(1);
                    }
                }
                self.sync_configs_to_snapshot();

                if was_active {
                    if self.process_mgr.client().is_some() {
                        let _ = self.apply_compiled_config(false).await;
                    } else {
                        let _ = self.compile_work_config();
                    }
                }
                self.toast(
                    ToastLevel::Success,
                    format!("已删除覆写「{}」", removed.name),
                );
            }

            CoreCommand::LoadOverrideContent { id } => {
                {
                    let mut snap = self.snapshot.write();
                    snap.editing_override_id = Some(id.clone());
                    snap.editing_override_loading = true;
                    snap.editing_override_saving = false;
                    snap.editing_override_yaml = Arc::new(String::new());
                }
                (self.repaint_notify)();

                let safe_id = match dirs::validate_safe_id(&id) {
                    Ok(s) => s.to_string(),
                    Err(err) => {
                        self.snapshot.write().editing_override_loading = false;
                        self.toast(ToastLevel::Error, format!("非法覆写 ID: {err:#}"));
                        return true;
                    }
                };
                let ext = self
                    .override_cfg
                    .items
                    .iter()
                    .find(|i| i.id == safe_id)
                    .map(|i| i.ext.as_str())
                    .unwrap_or("yaml");
                let target_path =
                    dirs::resolve_existing_override_path(&self.data_dir, &safe_id, ext);

                let read_res = if target_path.exists() {
                    fs::read_to_string(&target_path)
                } else {
                    Ok(String::new())
                };

                match read_res {
                    Ok(content) => {
                        {
                            let mut snap = self.snapshot.write();
                            snap.editing_override_id = Some(safe_id);
                            snap.editing_override_yaml = Arc::new(content);
                            snap.editing_override_loading = false;
                            snap.editing_override_revision =
                                snap.editing_override_revision.wrapping_add(1);
                        }
                        (self.repaint_notify)();
                    }
                    Err(err) => {
                        self.snapshot.write().editing_override_loading = false;
                        self.toast(
                            ToastLevel::Error,
                            format!("读取覆写文件 {} 失败: {err}", target_path.display()),
                        );
                    }
                }
            }

            CoreCommand::SaveOverrideContent { id, content } => {
                {
                    let mut snap = self.snapshot.write();
                    snap.editing_override_saving = true;
                }
                (self.repaint_notify)();

                let safe_id = match dirs::validate_safe_id(&id) {
                    Ok(s) => s.to_string(),
                    Err(err) => {
                        self.snapshot.write().editing_override_saving = false;
                        self.toast(ToastLevel::Error, format!("非法覆写 ID: {err:#}"));
                        return true;
                    }
                };
                let ext = self
                    .override_cfg
                    .items
                    .iter()
                    .find(|i| i.id == safe_id)
                    .map(|i| dirs::sanitize_override_ext(&i.ext))
                    .unwrap_or("yaml");

                if ext == "yaml" || ext == "yml" {
                    if let Err(err) = factory::validate_override_yaml(&content) {
                        self.snapshot.write().editing_override_saving = false;
                        self.toast(ToastLevel::Error, format!("保存覆写失败: {err:#}"));
                        return true;
                    }
                }

                let path = dirs::resolve_existing_override_path(&self.data_dir, &safe_id, ext);
                let prev_content = fs::read_to_string(&path).ok();
                if let Err(err) = dirs::atomic_write_str(&path, &content) {
                    self.snapshot.write().editing_override_saving = false;
                    self.toast(ToastLevel::Error, format!("写入覆写文件失败: {err:#}"));
                    return true;
                }

                if let Some(item) = self.override_cfg.items.iter_mut().find(|i| i.id == safe_id) {
                    item.updated = Some(profile::now_unix_ms());
                    let _ = dirs::save_override_config(&self.data_dir, &self.override_cfg);
                }

                if self.is_override_active_for_current(&safe_id) {
                    if !self.is_shutdown_requested() && self.process_mgr.client().is_some() {
                        if let Err(err) = self.apply_compiled_config(false).await {
                            match prev_content {
                                Some(prev) => {
                                    let _ = dirs::atomic_write_str(&path, &prev);
                                }
                                None => {
                                    let _ = fs::remove_file(&path);
                                }
                            }
                            let _ = self.compile_work_config();
                            self.snapshot.write().editing_override_saving = false;
                            self.toast(
                                ToastLevel::Error,
                                format!("覆写配置热重载被内核拒绝，已自动回滚原文件: {err:#}"),
                            );
                            return true;
                        }
                    } else {
                        let _ = self.compile_work_config();
                    }
                }

                {
                    let mut snap = self.snapshot.write();
                    snap.editing_override_id = Some(safe_id);
                    snap.editing_override_yaml = Arc::new(content);
                    snap.editing_override_saving = false;
                    snap.editing_override_revision = snap.editing_override_revision.wrapping_add(1);
                }
                self.sync_configs_to_snapshot();
                self.toast(ToastLevel::Success, "覆写内容已保存生效");
            }

            CoreCommand::UpdateProxyProvider { name } => {
                let Some(client) = self.process_mgr.client().cloned() else {
                    self.toast(ToastLevel::Warning, "Mihomo 内核未运行，无法更新代理提供者");
                    return true;
                };
                {
                    let mut snap = self.snapshot.write();
                    if let Some(p) = Arc::make_mut(&mut snap.proxy_providers)
                        .iter_mut()
                        .find(|p| p.name == name)
                    {
                        if p.updating {
                            return true;
                        }
                        p.updating = true;
                    }
                }
                (self.repaint_notify)();

                let group_order = configured_group_order_from_work_config(&self.data_dir);
                let mode = self.snapshot.read().mihomo_config.mode;
                let snap_clone = Arc::clone(&self.snapshot);
                let notify_clone = Arc::clone(&self.repaint_notify);

                tokio::spawn(async move {
                    let upd_res = client.update_proxy_provider(&name).await;
                    let (groups_res, provs_res) = client
                        .get_proxies_and_providers_with_context(mode, &group_order, true)
                        .await;
                    {
                        let mut snap = snap_clone.write();
                        if let Ok(provs) = provs_res {
                            snap.proxy_providers = Arc::new(provs);
                        } else if let Some(p) = Arc::make_mut(&mut snap.proxy_providers)
                            .iter_mut()
                            .find(|p| p.name == name)
                        {
                            p.updating = false;
                        }
                        if let Ok(groups) = groups_res {
                            apply_refreshed_groups(&mut snap, groups, false);
                        }
                    }
                    match upd_res {
                        Ok(()) => push_toast_and_notify(
                            &snap_clone,
                            &notify_clone,
                            ToastLevel::Success,
                            format!("代理集合「{name}」已更新"),
                        ),
                        Err(err) => push_toast_and_notify(
                            &snap_clone,
                            &notify_clone,
                            ToastLevel::Error,
                            format!("更新代理集合「{name}」失败: {err:#}"),
                        ),
                    }
                });
            }

            CoreCommand::UpdateAllProxyProviders => {
                let Some(client) = self.process_mgr.client().cloned() else {
                    self.toast(ToastLevel::Warning, "Mihomo 内核未运行，无法更新代理提供者");
                    return true;
                };
                let names: Vec<String> = {
                    let mut snap = self.snapshot.write();
                    let list = Arc::make_mut(&mut snap.proxy_providers);
                    for p in list.iter_mut() {
                        p.updating = true;
                    }
                    list.iter().map(|p| p.name.clone()).collect()
                };
                if names.is_empty() {
                    self.toast(
                        ToastLevel::Info,
                        "当前订阅未配置外部代理集合 (Proxy Providers)",
                    );
                    return true;
                }
                (self.repaint_notify)();

                let group_order = configured_group_order_from_work_config(&self.data_dir);
                let mode = self.snapshot.read().mihomo_config.mode;
                let snap_clone = Arc::clone(&self.snapshot);
                let notify_clone = Arc::clone(&self.repaint_notify);

                tokio::spawn(async move {
                    let sem = Arc::new(tokio::sync::Semaphore::new(4));
                    let mut handles = Vec::with_capacity(names.len());
                    for n in names {
                        let cli = client.clone();
                        let sem_c = Arc::clone(&sem);
                        handles.push(tokio::spawn(async move {
                            let _permit = sem_c.acquire_owned().await.ok();
                            cli.update_proxy_provider(&n).await.is_ok()
                        }));
                    }
                    let mut ok_cnt = 0usize;
                    let mut err_cnt = 0usize;
                    for h in handles {
                        if h.await.unwrap_or(false) {
                            ok_cnt += 1;
                        } else {
                            err_cnt += 1;
                        }
                    }
                    let (groups_res, provs_res) = client
                        .get_proxies_and_providers_with_context(mode, &group_order, true)
                        .await;
                    {
                        let mut snap = snap_clone.write();
                        if let Ok(provs) = provs_res {
                            snap.proxy_providers = Arc::new(provs);
                        } else {
                            for p in Arc::make_mut(&mut snap.proxy_providers).iter_mut() {
                                p.updating = false;
                            }
                        }
                        if let Ok(groups) = groups_res {
                            apply_refreshed_groups(&mut snap, groups, false);
                        }
                    }
                    if err_cnt == 0 {
                        push_toast_and_notify(
                            &snap_clone,
                            &notify_clone,
                            ToastLevel::Success,
                            format!("全部 {ok_cnt} 个代理集合已更新完成"),
                        );
                    } else {
                        push_toast_and_notify(
                            &snap_clone,
                            &notify_clone,
                            ToastLevel::Warning,
                            format!("代理集合更新完成: 成功 {ok_cnt} 个，失败 {err_cnt} 个"),
                        );
                    }
                });
            }

            CoreCommand::UpdateRuleProvider { name } => {
                let Some(client) = self.process_mgr.client().cloned() else {
                    self.toast(ToastLevel::Warning, "Mihomo 内核未运行，无法更新规则提供者");
                    return true;
                };
                {
                    let mut snap = self.snapshot.write();
                    if let Some(rp) = Arc::make_mut(&mut snap.rule_providers)
                        .iter_mut()
                        .find(|p| p.name == name)
                    {
                        if rp.updating {
                            return true;
                        }
                        rp.updating = true;
                    }
                }
                (self.repaint_notify)();

                let snap_clone = Arc::clone(&self.snapshot);
                let notify_clone = Arc::clone(&self.repaint_notify);
                tokio::spawn(async move {
                    let upd_res = client.update_rule_provider(&name).await;
                    let (provs_res, rules_res) =
                        tokio::join!(client.get_rule_providers(), client.get_rules());
                    {
                        let mut snap = snap_clone.write();
                        if let Ok(provs) = provs_res {
                            snap.rule_providers = Arc::new(provs);
                        } else if let Some(rp) = Arc::make_mut(&mut snap.rule_providers)
                            .iter_mut()
                            .find(|p| p.name == name)
                        {
                            rp.updating = false;
                        }
                        if let Ok(rules) = rules_res {
                            snap.rules = Arc::new(rules);
                        }
                    }
                    match upd_res {
                        Ok(()) => push_toast_and_notify(
                            &snap_clone,
                            &notify_clone,
                            ToastLevel::Success,
                            format!("规则集合「{name}」已更新"),
                        ),
                        Err(err) => push_toast_and_notify(
                            &snap_clone,
                            &notify_clone,
                            ToastLevel::Error,
                            format!("更新规则集合「{name}」失败: {err:#}"),
                        ),
                    }
                });
            }

            CoreCommand::UpdateAllRuleProviders => {
                let Some(client) = self.process_mgr.client().cloned() else {
                    self.toast(ToastLevel::Warning, "Mihomo 内核未运行，无法更新规则提供者");
                    return true;
                };
                let names: Vec<String> = {
                    let mut snap = self.snapshot.write();
                    let list = Arc::make_mut(&mut snap.rule_providers);
                    for rp in list.iter_mut() {
                        rp.updating = true;
                    }
                    list.iter().map(|p| p.name.clone()).collect()
                };
                if names.is_empty() {
                    self.toast(
                        ToastLevel::Info,
                        "当前订阅未配置外部规则集合 (Rule Providers)",
                    );
                    return true;
                }
                (self.repaint_notify)();

                let snap_clone = Arc::clone(&self.snapshot);
                let notify_clone = Arc::clone(&self.repaint_notify);
                tokio::spawn(async move {
                    let sem = Arc::new(tokio::sync::Semaphore::new(4));
                    let mut handles = Vec::with_capacity(names.len());
                    for n in names {
                        let cli = client.clone();
                        let sem_c = Arc::clone(&sem);
                        handles.push(tokio::spawn(async move {
                            let _permit = sem_c.acquire_owned().await.ok();
                            cli.update_rule_provider(&n).await.is_ok()
                        }));
                    }
                    let mut ok_cnt = 0usize;
                    let mut err_cnt = 0usize;
                    for h in handles {
                        if h.await.unwrap_or(false) {
                            ok_cnt += 1;
                        } else {
                            err_cnt += 1;
                        }
                    }
                    let (provs_res, rules_res) =
                        tokio::join!(client.get_rule_providers(), client.get_rules());
                    {
                        let mut snap = snap_clone.write();
                        if let Ok(provs) = provs_res {
                            snap.rule_providers = Arc::new(provs);
                        } else {
                            for rp in Arc::make_mut(&mut snap.rule_providers).iter_mut() {
                                rp.updating = false;
                            }
                        }
                        if let Ok(rules) = rules_res {
                            snap.rules = Arc::new(rules);
                        }
                    }
                    if err_cnt == 0 {
                        push_toast_and_notify(
                            &snap_clone,
                            &notify_clone,
                            ToastLevel::Success,
                            format!("全部 {ok_cnt} 个规则集合已更新完成"),
                        );
                    } else {
                        push_toast_and_notify(
                            &snap_clone,
                            &notify_clone,
                            ToastLevel::Warning,
                            format!("规则集合更新完成: 成功 {ok_cnt} 个，失败 {err_cnt} 个"),
                        );
                    }
                });
            }

            CoreCommand::UpdateGeoData => {
                let Some(client) = self.process_mgr.client().cloned() else {
                    self.toast(
                        ToastLevel::Warning,
                        "Mihomo 内核未运行，无法在线更新 Geo 数据库",
                    );
                    return true;
                };
                self.toast(ToastLevel::Info, "正在后台更新 GeoIP / GeoSite 数据库...");
                let snap_clone = Arc::clone(&self.snapshot);
                let notify_clone = Arc::clone(&self.repaint_notify);
                tokio::spawn(async move {
                    match client.update_geo_data().await {
                        Ok(()) => push_toast_and_notify(
                            &snap_clone,
                            &notify_clone,
                            ToastLevel::Success,
                            "GeoIP / GeoSite 数据库更新完成",
                        ),
                        Err(err) => push_toast_and_notify(
                            &snap_clone,
                            &notify_clone,
                            ToastLevel::Error,
                            format!("更新 Geo 数据库失败: {err:#}"),
                        ),
                    }
                });
            }

            CoreCommand::CloseConnection(conn_id) => {
                let Some(client) = self.process_mgr.client().cloned() else {
                    self.toast(ToastLevel::Warning, "Mihomo 内核未运行，无法断开连接");
                    return true;
                };
                match abort_on_shutdown!(self.shutdown_req_rx, client.close_connection(&conn_id)) {
                    Ok(()) => {
                        {
                            let mut snap = self.snapshot.write();
                            Arc::make_mut(&mut snap.connections)
                                .connections
                                .retain(|c| c.id != conn_id);
                        }
                        self.toast(ToastLevel::Info, "已断开指定连接");
                    }
                    Err(err) => {
                        self.toast(ToastLevel::Error, format!("断开连接失败: {err:#}"));
                    }
                }
            }

            CoreCommand::CloseAllConnections => {
                let Some(client) = self.process_mgr.client().cloned() else {
                    self.toast(ToastLevel::Warning, "Mihomo 内核未运行，无法清理连接");
                    return true;
                };
                match abort_on_shutdown!(self.shutdown_req_rx, client.close_all_connections()) {
                    Ok(()) => {
                        {
                            let mut snap = self.snapshot.write();
                            Arc::make_mut(&mut snap.connections).connections.clear();
                        }
                        self.toast(ToastLevel::Success, "已关闭全部活跃代理连接");
                    }
                    Err(err) => {
                        self.toast(ToastLevel::Error, format!("关闭全部连接失败: {err:#}"));
                    }
                }
            }

            CoreCommand::UpdatePorts {
                mixed_port,
                socks_port,
                http_port,
                allow_lan,
            } => {
                if mixed_port == 0 && socks_port == 0 && http_port == 0 {
                    self.toast(
                        ToastLevel::Warning,
                        "混合端口、SOCKS 端口与 HTTP 端口不能同时为 0",
                    );
                    return true;
                }
                let non_zero: Vec<u16> = [mixed_port, socks_port, http_port]
                    .into_iter()
                    .filter(|&p| p > 0)
                    .collect();
                let unique_cnt = non_zero
                    .iter()
                    .collect::<std::collections::HashSet<_>>()
                    .len();
                if unique_cnt != non_zero.len() {
                    self.toast(
                        ToastLevel::Warning,
                        "混合端口、SOCKS 端口与 HTTP 端口不能重复冲突",
                    );
                    return true;
                }

                let prev_mihomo = self.mihomo_cfg.clone();
                let prev_live_ports = self.live_listener_ports;
                let prev_sys_port = self.active_system_proxy_port();
                self.mihomo_cfg.mixed_port = mixed_port;
                self.mihomo_cfg.socks_port = socks_port;
                self.mihomo_cfg.port = http_port;
                self.mihomo_cfg.allow_lan = allow_lan;

                if let Err(err) = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg) {
                    self.mihomo_cfg = prev_mihomo;
                    self.toast(ToastLevel::Error, format!("保存端口设置失败: {err:#}"));
                    return true;
                }

                let mut reconciled_by_reload = false;
                if let Some(client) = self
                    .process_mgr
                    .client()
                    .cloned()
                    .filter(|_| !self.is_shutdown_requested())
                {
                    if self.app_cfg.core.is_clash_rs() {
                        if self.process_mgr.is_attached_external() {
                            self.mihomo_cfg = prev_mihomo;
                            self.live_listener_ports = prev_live_ports;
                            let _ = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg);
                            let _ = self.compile_work_config();
                            self.sync_configs_to_snapshot();
                            self.toast(
                                ToastLevel::Warning,
                                "外部运行的 Clash RS 不支持通过 PUT /configs 覆盖端口设置，请停止外部内核或修改外部配置后重启",
                            );
                            return true;
                        }
                        // `clash-rs` treats `port: 0` as ephemeral bind and may tighten `bind-address` to
                        // `127.0.0.1`; reload via compiled YAML (`PUT /configs`) instead of `PATCH /configs`,
                        // forwarding the pre-mutation `prev_sys_port` so OS system proxy updates even if
                        // live ports were unset.
                        let auto_disabled = match self
                            .apply_compiled_config_with_prev_port(false, Some(prev_sys_port))
                            .await
                        {
                            Ok(disabled) => disabled,
                            Err(err) => {
                                self.mihomo_cfg = prev_mihomo;
                                self.live_listener_ports = prev_live_ports;
                                let _ = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg);
                                let _ = self.compile_work_config();
                                self.sync_configs_to_snapshot();
                                self.toast(
                                    ToastLevel::Error,
                                    format!("应用新端口到内核失败: {err:#}"),
                                );
                                return true;
                            }
                        };
                        if auto_disabled {
                            self.sync_configs_to_snapshot();
                            return true;
                        }
                        reconciled_by_reload = true;
                    } else {
                        let _ = self.compile_work_config();
                        let patch = serde_json::json!({
                            "mixed-port": mixed_port,
                            "socks-port": socks_port,
                            "port": http_port,
                            "allow-lan": allow_lan,
                        });
                        if let Err(err) =
                            abort_on_shutdown!(self.shutdown_req_rx, client.patch_configs(&patch))
                        {
                            self.mihomo_cfg = prev_mihomo;
                            self.live_listener_ports = prev_live_ports;
                            let _ = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg);
                            let _ = self.compile_work_config();
                            self.sync_configs_to_snapshot();
                            self.toast(ToastLevel::Error, format!("应用新端口到内核失败: {err:#}"));
                            return true;
                        }
                        self.live_listener_ports = Some((mixed_port, http_port, socks_port));
                    }
                } else {
                    let _ = self.compile_work_config();
                    self.live_listener_ports = None;
                }
                self.sync_configs_to_snapshot();

                if !reconciled_by_reload
                    && self
                        .reconcile_enabled_system_proxy(prev_sys_port, false)
                        .await
                {
                    return true;
                }

                self.toast(
                    ToastLevel::Success,
                    format!("端口与局域网设置已生效 (Mixed: {mixed_port}, HTTP: {http_port})"),
                );
            }

            CoreCommand::UpdateSysProxySettings {
                enable,
                mode,
                host,
                bypass,
                pac_script,
            } => {
                let resolved_port = self.active_system_proxy_port();
                if enable && resolved_port.is_none() {
                    self.toast(
                        ToastLevel::Warning,
                        "开启系统代理需要先启用 Mixed 混合端口或 HTTP 端口",
                    );
                    return true;
                }

                let mut next_sys_cfg = self.app_cfg.sys_proxy.clone();
                next_sys_cfg.enable = enable;
                next_sys_cfg.mode = if mode.trim().eq_ignore_ascii_case("auto") {
                    "auto".to_string()
                } else {
                    "manual".to_string()
                };
                next_sys_cfg.host = host.map(|h| h.trim().to_string()).filter(|h| !h.is_empty());
                next_sys_cfg.bypass = bypass
                    .into_iter()
                    .map(|b| b.trim().to_string())
                    .filter(|b| !b.is_empty())
                    .collect();
                next_sys_cfg.pac_script = pac_script.filter(|s| !s.trim().is_empty());
                next_sys_cfg.extra.remove("pacScript");

                let was_enabled = self.app_cfg.sys_proxy.enable;
                if enable || was_enabled {
                    let port = resolved_port.unwrap_or(7890);
                    match self
                        .run_system_proxy_op(enable, port, next_sys_cfg.clone())
                        .await
                    {
                        Ok(Ok(())) => {}
                        Ok(Err(err)) => {
                            self.toast(ToastLevel::Error, format!("应用系统代理设置失败: {err:#}"));
                            return true;
                        }
                        Err(join_err) => {
                            self.toast(
                                ToastLevel::Error,
                                format!("应用系统代理后台任务异常: {join_err}"),
                            );
                            return true;
                        }
                    }
                }

                self.app_cfg.sys_proxy = next_sys_cfg;
                if let Err(err) = dirs::save_app_config(&self.data_dir, &self.app_cfg) {
                    self.toast(ToastLevel::Error, format!("保存系统代理设置失败: {err:#}"));
                    return true;
                }
                self.sync_configs_to_snapshot();
                self.toast(ToastLevel::Success, "系统代理与 PAC 设置已保存生效");
            }

            CoreCommand::UpdateTunSettings {
                enable,
                stack,
                mtu,
                auto_route,
                strict_route,
                auto_detect_interface,
                dns_hijack,
                route_exclude_address,
            } => {
                {
                    let snap = self.snapshot.read();
                    if snap.core_update.upgrading
                        || snap.core_update.installing_clash_rs
                        || snap.core_update.installing_tag.is_some()
                        || snap.core_update.clash_rs_installing_tag.is_some()
                    {
                        drop(snap);
                        self.toast(
                            ToastLevel::Warning,
                            "内核正在下载、校验或升级中，请等待完成后再应用 TUN 设置",
                        );
                        return true;
                    }
                }
                #[cfg(target_os = "macos")]
                let mut macos_core_just_authorized = false;
                #[cfg(target_os = "macos")]
                if enable
                    && (!platform::is_core_tun_authorized(&self.data_dir, self.app_cfg.core)
                        || self.config_permission_fallback)
                    && !self.process_mgr.is_attached_external()
                {
                    self.toast(
                        ToastLevel::Info,
                        "正在请求一次性授予 Mihomo 内核 TUN 权限（授权后永久默认生效）...",
                    );
                    let dir_for_grant = self.data_dir.clone();
                    let variant = self.app_cfg.core;
                    match tokio::task::spawn_blocking(move || {
                        platform::grant_macos_core_privileges(&dir_for_grant, variant)
                    })
                    .await
                    {
                        Ok(Ok(granted)) => {
                            let _ = self.reload_healed_configs_after_macos_auth();
                            self.sync_active_core_path_to_snapshot();
                            macos_core_just_authorized = granted;
                        }
                        Ok(Err(err)) => {
                            self.toast(ToastLevel::Warning, format!("{err:#}"));
                            return true;
                        }
                        Err(join_err) => {
                            self.toast(
                                ToastLevel::Error,
                                format!("执行 macOS 内核权限授权任务异常: {join_err}"),
                            );
                            return true;
                        }
                    }
                }

                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                if enable
                    && !platform::is_process_elevated()
                    && !self.process_mgr.is_attached_external()
                {
                    self.toast(
                        ToastLevel::Warning,
                        "启用 TUN 虚拟网卡需要管理员/Root 权限，请先点击「以管理员重启」",
                    );
                    return true;
                }

                let prev_tun = self.mihomo_cfg.tun.clone();
                let prev_live_tun = self.live_tun_enabled;

                let mut normalized_excludes = Vec::new();
                let mut seen_excludes = std::collections::HashSet::new();
                for raw in route_exclude_address {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let Some(cidr) = cp_types::normalize_route_exclude_cidr(trimmed) else {
                        self.toast(
                            ToastLevel::Warning,
                            format!(
                                "无效的排除网段（请使用 CIDR 格式，例如 172.16.0.0/12）: {trimmed}"
                            ),
                        );
                        return true;
                    };
                    if seen_excludes.insert(cidr.to_ascii_lowercase()) {
                        normalized_excludes.push(cidr);
                    }
                }

                self.mihomo_cfg.tun.enable = enable;
                if self.app_cfg.core.supports_tun_stack_selection() {
                    self.mihomo_cfg.tun.stack = if stack.trim().is_empty() {
                        "mixed".to_string()
                    } else {
                        stack.trim().to_string()
                    };
                }
                self.mihomo_cfg.tun.mtu = mtu.clamp(576, 65535);
                self.mihomo_cfg.tun.auto_route = auto_route;
                self.mihomo_cfg.tun.strict_route = strict_route;
                self.mihomo_cfg.tun.auto_detect_interface = auto_detect_interface;
                self.mihomo_cfg.tun.dns_hijack = dns_hijack
                    .into_iter()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                self.mihomo_cfg.tun.route_exclude_address = normalized_excludes;
                self.mihomo_cfg.tun.extra.remove("route-exclude-address");

                if self.app_cfg.core.is_clash_rs() && self.process_mgr.is_attached_external() {
                    self.mihomo_cfg.tun = prev_tun;
                    self.live_tun_enabled = prev_live_tun;
                    self.sync_configs_to_snapshot();
                    self.toast(
                        ToastLevel::Warning,
                        "外部运行的 Clash RS 不支持热重载应用 TUN 高级设置，请停止外部内核或修改外部配置后重启",
                    );
                    return true;
                }
                if let Err(err) = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg) {
                    self.mihomo_cfg.tun = prev_tun;
                    self.toast(ToastLevel::Error, format!("保存 TUN 设置失败: {err:#}"));
                    return true;
                }
                if self.process_mgr.is_attached_external() {
                    self.live_tun_enabled = Some(enable);
                }
                if !enable {
                    self.cancel_macos_boot_route_watcher();
                }
                self.sync_configs_to_snapshot();

                #[cfg(target_os = "macos")]
                let force_restart_tun = macos_core_just_authorized;
                #[cfg(not(target_os = "macos"))]
                let force_restart_tun = false;

                if !self.is_shutdown_requested() && self.process_mgr.client().is_some() {
                    if let Err(err) = self.apply_compiled_config(force_restart_tun).await {
                        self.mihomo_cfg.tun = prev_tun;
                        self.live_tun_enabled = prev_live_tun;
                        let _ = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg);
                        let _ = self.compile_work_config();
                        self.sync_configs_to_snapshot();
                        self.toast(ToastLevel::Error, format!("重载 TUN 配置失败: {err:#}"));
                        return true;
                    }
                    self.live_tun_enabled = Some(enable);
                } else {
                    let _ = self.compile_work_config();
                }
                if enable
                    && self.app_cfg.core.is_clash_rs()
                    && !self.process_mgr.is_attached_external()
                {
                    self.warn_clash_rs_runtime_compat();
                }
                self.toast(ToastLevel::Success, "TUN 虚拟网卡高级设置已保存生效");
            }

            CoreCommand::UpdateDnsSnifferSettings {
                control_dns,
                use_nameserver_policy,
                dns_fake_ip_bypass,
                mut dns,
                control_sniff,
                sniffer,
            } => {
                if self.app_cfg.core.is_clash_rs() && self.process_mgr.is_attached_external() {
                    self.toast(
                        ToastLevel::Warning,
                        "外部运行的 Clash RS 不支持热重载应用 DNS 设置，请停止外部内核或修改外部配置后重启",
                    );
                    return true;
                }
                let prev_app = self.app_cfg.clone();
                let prev_mihomo = self.mihomo_cfg.clone();

                let mut seen_bypass = HashSet::new();
                let cleaned_bypass: Vec<String> = dns_fake_ip_bypass
                    .into_iter()
                    .map(|s| s.trim().to_string())
                    .filter(|s| {
                        !s.is_empty()
                            && !cp_types::is_wildcard_all_dns_token(s)
                            && seen_bypass.insert(s.to_ascii_lowercase())
                    })
                    .collect();

                self.app_cfg.control_dns = control_dns;
                self.app_cfg.extra.remove("controlDns");
                self.app_cfg.use_nameserver_policy = use_nameserver_policy;
                self.app_cfg.extra.remove("useNameserverPolicy");
                self.app_cfg.dns_fake_ip_bypass = cleaned_bypass;
                self.app_cfg.extra.remove("dnsFakeIpBypass");
                if self.app_cfg.core.supports_sniffer() {
                    self.app_cfg.control_sniff = control_sniff;
                    self.app_cfg.extra.remove("controlSniff");
                }

                dns.extra.remove("nameserver-policy");
                self.mihomo_cfg.dns = Some(*dns);
                self.mihomo_cfg.extra.remove("dns");
                if self.app_cfg.core.supports_sniffer() {
                    self.mihomo_cfg.sniffer = Some(sniffer);
                    self.mihomo_cfg.extra.remove("sniffer");
                }

                if let Err(err) = dirs::save_app_config(&self.data_dir, &self.app_cfg)
                    .and_then(|()| dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg))
                {
                    self.app_cfg = prev_app;
                    self.mihomo_cfg = prev_mihomo;
                    self.toast(
                        ToastLevel::Error,
                        format!("保存 DNS 与域名嗅探设置失败: {err:#}"),
                    );
                    return true;
                }
                self.sync_configs_to_snapshot();

                if !self.is_shutdown_requested() && self.process_mgr.client().is_some() {
                    if let Err(err) = self.apply_compiled_config(false).await {
                        self.app_cfg = prev_app;
                        self.mihomo_cfg = prev_mihomo;
                        let _ = dirs::save_app_config(&self.data_dir, &self.app_cfg);
                        let _ = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg);
                        let _ = self.compile_work_config();
                        self.sync_configs_to_snapshot();
                        self.toast(
                            ToastLevel::Error,
                            format!("重载 DNS / 嗅探配置失败，已自动回滚: {err:#}"),
                        );
                        return true;
                    }
                } else {
                    let _ = self.compile_work_config();
                }
                if self.app_cfg.core.is_clash_rs() && !self.process_mgr.is_attached_external() {
                    self.warn_clash_rs_runtime_compat();
                }
                let additive_dns_requested = !control_dns
                    && (!self.app_cfg.dns_fake_ip_bypass.is_empty() || use_nameserver_policy);
                if additive_dns_requested && !compiled_work_config_dns_enabled(&self.data_dir) {
                    let is_en = self.app_cfg.language == AppLanguage::EnUs;
                    self.toast(
                        ToastLevel::Warning,
                        if is_en {
                            "Settings saved, but the active profile has DNS disabled so Fake-IP bypass / intranet DNS policy cannot take effect yet. Enable \"Override Subscription Primary DNS (Advanced)\" to apply them."
                        } else {
                            "设置已保存，但当前订阅未启用 DNS，附加的 Fake-IP 豁免与内网分流策略暂未生效；如需生效请开启「覆写订阅主 DNS (高级)」"
                        },
                    );
                } else {
                    self.toast(
                        ToastLevel::Success,
                        if self.app_cfg.core.supports_sniffer() {
                            "DNS 与域名嗅探设置已保存生效"
                        } else {
                            "DNS 设置已保存生效"
                        },
                    );
                }
            }

            CoreCommand::ResetWindowsFirewall => {
                let data_dir = self.data_dir.clone();
                match tokio::task::spawn_blocking(move || {
                    platform::reset_windows_firewall_for_cores(&data_dir)
                })
                .await
                {
                    Ok(Ok(())) => {
                        self.toast(
                            ToastLevel::Success,
                            "已重置 Mihomo 内核 Windows 防火墙入站放行规则",
                        );
                    }
                    Ok(Err(err)) => {
                        self.toast(ToastLevel::Warning, format!("{err:#}"));
                    }
                    Err(join_err) => {
                        self.toast(
                            ToastLevel::Error,
                            format!("执行防火墙重置后台任务异常: {join_err}"),
                        );
                    }
                }
            }

            CoreCommand::UpdateAppPreferences {
                theme,
                language,
                silent_start,
                use_window_frame,
                show_floating_window,
                spin_floating_icon,
                show_desktop_widget,
                desktop_widget_size,
                desktop_widget_pin_desktop,
                desktop_widget_locked,
                release_window_on_close,
                hide_unavailable_proxies,
                disable_animations,
                auto_check_update,
                github_proxy,
                enable_smart_override,
                smart_use_light_gbm,
                smart_collect_data,
                smart_strategy,
                delay_test_url,
                delay_test_timeout,
                delay_test_concurrency,
            } => {
                let prev_silent_start = self.app_cfg.silent_start;
                let smart_changed = self.app_cfg.enable_smart_override != enable_smart_override
                    || self.app_cfg.smart_core_use_light_gbm != smart_use_light_gbm
                    || self.app_cfg.smart_core_collect_data != smart_collect_data
                    || self.app_cfg.smart_core_strategy != smart_strategy;

                self.app_cfg.app_theme = theme;
                self.app_cfg.language = language;
                self.app_cfg.silent_start = silent_start;
                self.app_cfg.use_window_frame = use_window_frame;
                self.app_cfg.show_floating_window = show_floating_window;
                self.app_cfg.spin_floating_icon = spin_floating_icon;
                self.app_cfg.show_desktop_widget = show_desktop_widget;
                self.app_cfg.desktop_widget_size = desktop_widget_size;
                self.app_cfg.desktop_widget_pin_desktop = desktop_widget_pin_desktop;
                self.app_cfg.desktop_widget_locked = desktop_widget_locked;
                self.app_cfg.release_window_on_close = release_window_on_close;
                self.app_cfg.hide_unavailable_proxies = hide_unavailable_proxies;
                self.app_cfg.disable_animations = disable_animations;
                let prev_auto_check = self.app_cfg.auto_check_update;
                self.app_cfg.auto_check_update = auto_check_update;
                if auto_check_update
                    && self.app_cfg.update_check_interval == UpdateCheckInterval::Never
                {
                    self.app_cfg.update_check_interval = UpdateCheckInterval::Hourly;
                }
                self.app_cfg.github_proxy = github_proxy.trim().to_string();
                self.app_cfg.enable_smart_override = enable_smart_override;
                self.app_cfg.smart_core_use_light_gbm = smart_use_light_gbm;
                self.app_cfg.smart_core_collect_data = smart_collect_data;
                self.app_cfg.smart_core_strategy = smart_strategy;
                if !delay_test_url.trim().is_empty() {
                    self.app_cfg.delay_test_url = delay_test_url.trim().to_string();
                }
                self.app_cfg.delay_test_timeout = delay_test_timeout.clamp(500, 30_000);
                self.app_cfg.delay_test_concurrency = delay_test_concurrency.clamp(1, 64);

                if let Err(err) = dirs::save_app_config(&self.data_dir, &self.app_cfg) {
                    self.toast(ToastLevel::Error, format!("保存应用偏好设置失败: {err:#}"));
                    return true;
                }
                self.sync_configs_to_snapshot();
                if auto_check_update != prev_auto_check {
                    self.reconcile_app_update_scheduler(false);
                }

                if silent_start != prev_silent_start
                    && !self.is_shutdown_requested()
                    && self.snapshot.read().auto_launch_enabled
                {
                    let is_en = self.app_cfg.language == AppLanguage::EnUs;
                    let sync_res = tokio::task::spawn_blocking(move || {
                        platform::set_auto_launch(true, silent_start)
                    })
                    .await;
                    let err_detail = match sync_res {
                        Ok(Ok(())) => None,
                        Ok(Err(err)) => Some(format!("{err:#}")),
                        Err(join_err) => Some(format!("autostart sync task failed: {join_err}")),
                    };
                    if let Some(detail) = err_detail {
                        tracing::warn!(
                            silent_start,
                            error = %detail,
                            "failed to sync auto-launch silent_start argument after preference change"
                        );
                        let msg = if is_en {
                            format!(
                                "Preferences saved, but failed to sync launch-at-login silent flag: {detail}"
                            )
                        } else {
                            format!("偏好已保存，但同步开机自启静默参数失败: {detail}")
                        };
                        self.toast(ToastLevel::Warning, msg);
                    }
                }

                if smart_changed
                    && !self.is_shutdown_requested()
                    && self.app_cfg.core == CoreVariant::MihomoSmart
                    && self.process_mgr.client().is_some()
                {
                    if let Err(err) = self.apply_compiled_config(false).await {
                        self.toast(
                            ToastLevel::Warning,
                            format!("偏好已保存，但重载 Smart 策略失败: {err:#}"),
                        );
                        return true;
                    }
                }
                self.toast(ToastLevel::Success, "偏好设置已保存");
            }

            CoreCommand::ExecuteWidgetAction(action) => {
                match action {
                    WidgetAction::TogglePrimaryProxy => {
                        let sys_enabled = self.app_cfg.sys_proxy.enable;
                        let tun_enabled = self.effective_tun_enabled();
                        if sys_enabled || tun_enabled {
                            if sys_enabled {
                                self.toggle_system_proxy(false).await;
                            }
                            if tun_enabled {
                                self.toggle_tun(false).await;
                            }
                        } else {
                            self.toggle_system_proxy(true).await;
                        }
                    }
                    WidgetAction::ToggleSysProxy => {
                        let next_enable = !self.app_cfg.sys_proxy.enable;
                        self.toggle_system_proxy(next_enable).await;
                    }
                    WidgetAction::ToggleTun => {
                        let next_enable = !self.effective_tun_enabled();
                        self.toggle_tun(next_enable).await;
                    }
                    WidgetAction::SetMode { mode } => {
                        self.set_outbound_mode(mode).await;
                    }
                    WidgetAction::SelectProxy { group, proxy } => {
                        self.select_proxy(group, proxy).await;
                    }
                    WidgetAction::TestGroupDelay { group } => {
                        self.test_group_delay(group);
                    }
                    WidgetAction::TestNodeDelay { group, node } => {
                        self.test_single_proxy_delay(group, node);
                    }
                    WidgetAction::OpenMainWindow => {
                        self.snapshot.write().show_window_requested = true;
                        (self.repaint_notify)();
                    }
                }
                self.widget_publisher.notify_immediate();
            }

            CoreCommand::ClearLogs => {
                {
                    let mut snap = self.snapshot.write();
                    Arc::make_mut(&mut snap.logs).clear();
                }
                self.toast(ToastLevel::Info, "实时日志列表已清空");
            }

            CoreCommand::DismissToast(toast_id) => {
                {
                    let mut snap = self.snapshot.write();
                    snap.toasts.retain(|t| t.id != toast_id);
                }
                (self.repaint_notify)();
            }

            CoreCommand::OpenDataDir => {
                let dir = self.data_dir.clone();
                let snap_clone = Arc::clone(&self.snapshot);
                let notify_clone = Arc::clone(&self.repaint_notify);
                tokio::task::spawn_blocking(move || match open::that(&dir) {
                    Ok(()) => push_toast_and_notify(
                        &snap_clone,
                        &notify_clone,
                        ToastLevel::Info,
                        format!("已打开数据目录: {}", dir.display()),
                    ),
                    Err(err) => push_toast_and_notify(
                        &snap_clone,
                        &notify_clone,
                        ToastLevel::Error,
                        format!("打开数据目录失败 ({}): {err}", dir.display()),
                    ),
                });
            }

            CoreCommand::OpenDirectory(target) => {
                let (label, dir) = match target {
                    OpenDirTarget::Data => ("数据目录", self.data_dir.clone()),
                    OpenDirTarget::Work => ("运行工作目录", dirs::work_dir(&self.data_dir)),
                    OpenDirTarget::Core => (
                        "内核目录",
                        crate::manager::resolve_active_core_dir(&self.data_dir, self.app_cfg.core),
                    ),
                    OpenDirTarget::Logs => ("日志目录", dirs::logs_dir(&self.data_dir)),
                };
                if !dir.is_dir() {
                    let _ = fs::create_dir_all(&dir);
                }
                let snap_clone = Arc::clone(&self.snapshot);
                let notify_clone = Arc::clone(&self.repaint_notify);
                tokio::task::spawn_blocking(move || match open::that(&dir) {
                    Ok(()) => push_toast_and_notify(
                        &snap_clone,
                        &notify_clone,
                        ToastLevel::Info,
                        format!("已打开{label}: {}", dir.display()),
                    ),
                    Err(err) => push_toast_and_notify(
                        &snap_clone,
                        &notify_clone,
                        ToastLevel::Error,
                        format!("打开{label}失败 ({}): {err}", dir.display()),
                    ),
                });
            }

            CoreCommand::QuitWithoutCore => {
                self.process_mgr.detach_core_on_exit_with_tun_suppressed(
                    &self.data_dir,
                    Some(self.clash_rs_tun_suppressed),
                );
                self.sync_active_core_pid_and_sample_mem();
                self.sync_exit_cleanup_state();
                return false;
            }

            CoreCommand::RestartApp => {
                self.relaunch_after_shutdown = true;
                return false;
            }

            CoreCommand::Shutdown => {
                return false;
            }
        }

        true
    }

    async fn execute_shutdown(&mut self) {
        self.cancel_macos_boot_route_watcher();
        if let Some((_, handle)) = self.app_update_scheduler.take() {
            handle.abort();
        }
        for (_, (_, handle)) in self.profile_updaters.drain() {
            handle.abort();
        }
        if let Some(guard) = self.streams_guard.take() {
            guard.stop();
        }
        if let Some(inflight) = self.inflight_sys_proxy_task.take() {
            if tokio::time::timeout(Duration::from_secs(3), inflight)
                .await
                .is_err()
            {
                tracing::warn!(
                    "timed out waiting for inflight system proxy task during shutdown; continuing exit"
                );
            }
        }

        if !self.elevated_handoff_exit {
            let already_cleaned = self.exit_cleanup.inner.lock().cleaned_up;
            if !already_cleaned {
                if self.process_mgr.is_attached_external() {
                    if platform::has_owned_pac_server() {
                        let active_port = self.active_system_proxy_port();
                        let sys_cfg = self.app_cfg.sys_proxy.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            platform::cleanup_owned_pac_on_attached_exit(active_port, &sys_cfg)
                        })
                        .await;
                    }
                    self.exit_cleanup.inner.lock().cleaned_up = true;
                } else if self.app_cfg.sys_proxy.enable || self.sys_proxy_touched_enable {
                    let port = self.active_system_proxy_port().unwrap_or(7890);
                    let sys_cfg = self.app_cfg.sys_proxy.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        platform::apply_system_proxy(false, port, &sys_cfg)
                    })
                    .await;
                    self.exit_cleanup.inner.lock().cleaned_up = true;
                } else {
                    self.exit_cleanup.inner.lock().cleaned_up = true;
                }
            }
        } else {
            let _ = tokio::task::spawn_blocking(platform::stop_owned_pac_server_only).await;
            self.exit_cleanup.inner.lock().cleaned_up = true;
        }

        self.live_listener_ports = None;
        self.live_tun_enabled = None;
        self.live_outbound_mode = None;
        self.process_mgr.stop_managed().await;
        self.sync_active_core_pid_and_sample_mem();

        if self.relaunch_after_shutdown {
            let dir_for_relaunch = self.data_dir.clone();
            let is_portable = self.snapshot.read().metrics.is_portable;
            if let Err(err) = platform::spawn_relaunch_process(&dir_for_relaunch, is_portable) {
                tracing::error!(error = %err, "failed to spawn replacement process during RestartApp");
            }
        }

        {
            let mut snap = self.snapshot.write();
            snap.core_running = false;
            snap.editing_profile_saving = false;
            snap.editing_override_saving = false;
            snap.custom_rules_loading = false;
            snap.quit_requested = true;
        }
        self.widget_publisher.flush_final().await;
        (self.repaint_notify)();
        self.shutdown_done_tx.send_replace(true);
    }
}

/// Starts the asynchronous `cp-core` runtime engine:
/// - Synchronously loads local configs in single-digit milliseconds so `UiSnapshot` is ready for frame 0
/// - Spawns a 2-second GUI RSS memory sampler & toast TTL sweeper
/// - Connects to or launches Mihomo in the background and processes all `CoreCommand` events
pub async fn start_core_runtime(
    opts: CoreInitOptions,
    repaint_notify: Arc<dyn Fn() + Send + Sync>,
) -> Result<CoreHandle> {
    let (data_dir, is_portable) = match opts.data_dir_override {
        Some(override_dir) => {
            let abs_dir = if override_dir.is_relative() {
                std::env::current_dir()
                    .map(|cwd| cwd.join(&override_dir))
                    .unwrap_or(override_dir)
            } else {
                override_dir
            };
            (abs_dir, opts.force_portable)
        }
        None => dirs::resolve_data_dir(opts.force_portable),
    };
    dirs::ensure_data_subdirs(&data_dir)?;
    dirs::sync_bundled_geo_files(&data_dir);

    let mut init_warnings = Vec::new();
    let mut config_permission_fallback = false;
    let app_cfg = load_config_with_backup(
        || dirs::load_or_init_app_config(&data_dir),
        &dirs::app_config_path(&data_dir),
        "应用配置 (config.yaml) ",
        &mut init_warnings,
        &mut config_permission_fallback,
    );
    let mihomo_cfg = load_config_with_backup(
        || dirs::load_or_init_mihomo_config(&data_dir),
        &dirs::mihomo_config_path(&data_dir),
        "内核配置 (mihomo.yaml) ",
        &mut init_warnings,
        &mut config_permission_fallback,
    );
    let profile_cfg = load_config_with_backup(
        || dirs::load_or_init_profile_config(&data_dir),
        &dirs::profile_config_path(&data_dir),
        "订阅列表 (profile.yaml) ",
        &mut init_warnings,
        &mut config_permission_fallback,
    );
    let override_cfg = load_config_with_backup(
        || dirs::load_or_init_override_config(&data_dir),
        &dirs::override_config_path(&data_dir),
        "覆写配置 (override.yaml) ",
        &mut init_warnings,
        &mut config_permission_fallback,
    );
    let selected_nodes = dirs::load_selected_nodes(&data_dir);

    let is_elevated =
        platform::is_core_tun_authorized(&data_dir, app_cfg.core) && !config_permission_fallback;
    let auto_launch_enabled = tokio::task::spawn_blocking(platform::check_auto_launch)
        .await
        .unwrap_or(false);
    let gui_rss_bytes = platform::current_process_rss_bytes();
    let gui_private_bytes = platform::current_process_private_bytes();
    let startup_ms = opts.startup_instant.elapsed().as_millis() as u64;
    let release_repo = if opts.release_repo.trim().is_empty() {
        updater::DEFAULT_RELEASE_REPO.to_string()
    } else {
        opts.release_repo.trim().to_string()
    };
    let ui_hibernating = opts.ui_hibernating;

    let active_core_path = crate::manager::locate_core_binary(&data_dir, app_cfg.core);
    let mut initial_snapshot = UiSnapshot {
        display_version: opts.display_version.clone(),
        upstream_version: opts.upstream_version.clone(),
        release_repo: release_repo.clone(),
        core_version: String::new(),
        core_running: false,
        active_core_path,
        auto_launch_enabled,
        data_dir: data_dir.clone(),
        app_config: app_cfg.clone(),
        mihomo_config: mihomo_cfg.clone(),
        profiles: profile_cfg.clone(),
        overrides: override_cfg.clone(),
        metrics: ResourceMetrics {
            gui_rss_bytes,
            gui_private_bytes,
            core_inuse_bytes: 0,
            startup_ms,
            is_portable,
            is_elevated,
            attached_external: false,
            ipc_endpoint: String::new(),
        },
        ..UiSnapshot::default()
    };
    initial_snapshot.core_update.clash_rs_installed =
        crate::manager::has_installed_clash_rs_core(&data_dir);
    initial_snapshot.core_update.clash_rs_pinned_version =
        if initial_snapshot.core_update.clash_rs_installed {
            app_cfg.clash_rs_pinned_version.clone()
        } else {
            None
        };
    initial_snapshot.core_update.specific_version =
        if crate::manager::has_installed_specific_core(&data_dir) {
            app_cfg.specific_core_version.clone()
        } else {
            None
        };

    let snapshot = Arc::new(RwLock::new(initial_snapshot));
    for warn_msg in init_warnings {
        push_toast_and_notify(&snapshot, &repaint_notify, ToastLevel::Warning, warn_msg);
    }

    let (cmd_tx, mut ingress_rx) = mpsc::unbounded_channel::<CoreCommand>();
    let (worker_cmd_tx, mut worker_cmd_rx) = mpsc::unbounded_channel::<CoreCommand>();
    let (internal_tx, mut internal_rx) = mpsc::unbounded_channel::<InternalEvent>();
    let (shutdown_req_tx, shutdown_req_rx) = watch::channel(false);
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let (shutdown_done_tx, shutdown_done_rx) = watch::channel(false);

    let widget_publisher = WidgetSnapshotPublisher::spawn(
        data_dir.clone(),
        Arc::clone(&snapshot),
        shutdown_rx.clone(),
    );
    widget_publisher.notify_immediate();

    let initial_proxy_port = ControllerState::resolve_active_sys_proxy_port(None, &mihomo_cfg);
    let emergency_cleanup = EmergencyExitCleanup::new(
        app_cfg.sys_proxy.enable,
        initial_proxy_port,
        app_cfg.sys_proxy.clone(),
    );

    // Non-blocking command ingress router: immediately raises `shutdown_req_tx` when
    // `CoreCommand::Shutdown` arrives (preempting any 10-20s subprocess or IPC wait via
    // `abort_on_shutdown!`) while forwarding `Shutdown` in FIFO order so preceding fast
    // config-save commands still complete deterministically.
    {
        let shutdown_req_tx = shutdown_req_tx.clone();
        tokio::spawn(async move {
            while let Some(cmd) = ingress_rx.recv().await {
                let is_shutdown = matches!(
                    cmd,
                    CoreCommand::Shutdown | CoreCommand::QuitWithoutCore | CoreCommand::RestartApp
                );
                if is_shutdown {
                    shutdown_req_tx.send_replace(true);
                }
                if worker_cmd_tx.send(cmd).is_err() || is_shutdown {
                    break;
                }
            }
            shutdown_req_tx.send_replace(true);
        });
    }

    let active_core_pid = Arc::new(AtomicU32::new(0));
    let core_os_mem_active = Arc::new(AtomicBool::new(false));

    // 2-second GUI + managed core OS Private Working Set sampler & expired toast sweeper
    // (completely skipped while `ui_hibernating` is true to keep background RAM minimal)
    {
        let snap_metrics = Arc::clone(&snapshot);
        let notify_metrics = Arc::clone(&repaint_notify);
        let hibernating_metrics = Arc::clone(&ui_hibernating);
        let core_pid_metrics = Arc::clone(&active_core_pid);
        let core_os_mem_metrics = Arc::clone(&core_os_mem_active);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(2));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        if hibernating_metrics.load(Ordering::Relaxed) {
                            continue;
                        }
                        let rss = platform::current_process_rss_bytes();
                        let private_bytes = platform::current_process_private_bytes();
                        let core_pid = core_pid_metrics.load(Ordering::Relaxed);
                        let core_os_mem = if core_pid > 0 {
                            platform::process_private_bytes(core_pid)
                        } else {
                            None
                        };
                        core_os_mem_metrics.store(core_os_mem.is_some(), Ordering::Relaxed);
                        let now_ms = profile::now_unix_ms();
                        let changed = {
                            let mut snap = snap_metrics.write();
                            let prev_rss = snap.metrics.gui_rss_bytes;
                            let prev_priv = snap.metrics.gui_private_bytes;
                            let prev_core = snap.metrics.core_inuse_bytes;
                            snap.metrics.gui_rss_bytes = rss;
                            snap.metrics.gui_private_bytes = private_bytes;
                            if let Some(core_bytes) = core_os_mem {
                                snap.metrics.core_inuse_bytes = core_bytes;
                            } else if core_pid == 0 && !snap.core_running {
                                snap.metrics.core_inuse_bytes = 0;
                            }
                            let before_toasts = snap.toasts.len();
                            snap.toasts.retain(|t| now_ms.saturating_sub(t.created_unix_ms) < TOAST_TTL_MS);
                            prev_rss != rss
                                || prev_priv != private_bytes
                                || prev_core != snap.metrics.core_inuse_bytes
                                || snap.toasts.len() != before_toasts
                        };
                        if changed {
                            notify_metrics();
                        }
                    }
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                }
            }
        });
    }

    // Main controller event loop (startup + periodic app update checks are scheduled inside `state`)
    {
        let snap_loop = Arc::clone(&snapshot);
        let notify_loop = Arc::clone(&repaint_notify);
        let mut state = ControllerState {
            data_dir,
            display_version: opts.display_version,
            upstream_version: opts.upstream_version,
            release_repo,
            allow_external_attach: opts.allow_external_attach,
            ui_hibernating,
            app_cfg,
            mihomo_cfg,
            live_listener_ports: None,
            live_tun_enabled: None,
            clash_rs_tun_suppressed: false,
            clash_rs_source_gen: Arc::new(AtomicU64::new(0)),
            live_outbound_mode: None,
            profile_cfg,
            override_cfg,
            config_permission_fallback,
            selected_nodes,
            managed_selections_reconciled: false,
            last_observed_selector_nows: BTreeMap::new(),
            selection_generation: 0,
            process_mgr: CoreProcessManager::with_allow_attach(opts.allow_external_attach),
            active_core_pid,
            core_os_mem_active,
            streams_guard: None,
            conn_tracker: Arc::new(Mutex::new(ConnectionTracker::default())),
            snapshot: snap_loop,
            repaint_notify: notify_loop,
            internal_tx,
            shutdown_req_rx,
            shutdown_done_tx,
            inflight_sys_proxy_task: None,
            sys_proxy_touched_enable: false,
            elevated_handoff_exit: false,
            relaunch_after_shutdown: false,
            exit_cleanup: emergency_cleanup.clone(),
            profile_updaters: HashMap::new(),
            app_update_scheduler: None,
            macos_boot_route_watcher: None,
            macos_boot_route_watcher_gen: 0,
            inflight_scheduled_updates: Arc::new(Mutex::new(HashSet::new())),
            route_preview_seq: Arc::new(AtomicU64::new(0)),
            exit_ip_probe_seq: Arc::new(AtomicU64::new(0)),
            latency_probe_seq: Arc::new(AtomicU64::new(0)),
            pending_app_update: None,
            installer_open_inflight: Arc::new(AtomicBool::new(false)),
            widget_publisher,
        };

        tokio::spawn(async move {
            // One-shot startup housekeeping only: `initial_connect_or_start` is also re-run on
            // refresh / admin-restart paths, where deleting staging temp files could race with an
            // in-flight core update.
            crate::manager::cleanup_stale_user_cores(&state.data_dir);
            {
                let cleanup_data_dir = state.data_dir.clone();
                let cleanup_app_version = state.display_version.clone();
                tokio::spawn(async move {
                    let _ = updater::cleanup_historical_update_packages_with_retry(
                        &cleanup_data_dir,
                        Some(&cleanup_app_version),
                    )
                    .await;
                });
            }
            state.initial_connect_or_start().await;
            state.reconcile_profile_auto_updaters(true);
            state.reconcile_app_update_scheduler(true);
            loop {
                if state.is_shutdown_requested() {
                    // Drain remaining fast commands up to `CoreCommand::Shutdown`, skipping background fetch results
                    let Some(cmd) = worker_cmd_rx.recv().await else {
                        break;
                    };
                    if !state.handle_command(cmd).await {
                        break;
                    }
                    continue;
                }

                tokio::select! {
                    biased;
                    cmd_opt = worker_cmd_rx.recv() => {
                        let Some(cmd) = cmd_opt else {
                            break;
                        };
                        if !state.handle_command(cmd).await {
                            break;
                        }
                    }
                    ev_opt = internal_rx.recv() => {
                        if let Some(ev) = ev_opt {
                            if !state.handle_internal_event(ev).await {
                                break;
                            }
                        }
                    }
                }
            }

            state.execute_shutdown().await;
            let _ = shutdown_tx.send(true);
        });
    }

    Ok(CoreHandle {
        cmd_tx,
        snapshot,
        shutdown_done_rx,
        emergency_cleanup,
    })
}

#[allow(clippy::too_many_arguments)]
async fn run_single_proxy_delay_test(
    client: MihomoClient,
    group: String,
    proxy: String,
    provider_opt: Option<String>,
    test_url: String,
    timeout_ms: u32,
    snap_clone: Arc<RwLock<UiSnapshot>>,
    notify_clone: Arc<dyn Fn() + Send + Sync>,
    widget_pub: WidgetSnapshotPublisher,
) {
    match client
        .test_proxy_delay_with_provider(&proxy, provider_opt.as_deref(), &test_url, timeout_ms)
        .await
    {
        Ok(ms) => {
            {
                let mut snap = snap_clone.write();
                snap.delay_update_seq = snap.delay_update_seq.wrapping_add(1);
                for g in Arc::make_mut(&mut snap.groups).iter_mut() {
                    for node in &mut g.all {
                        if node.name == proxy {
                            node.delay_ms = Some(ms);
                            node.alive = true;
                        }
                    }
                }
            }
            widget_pub.notify_immediate();
            push_toast_and_notify(
                &snap_clone,
                &notify_clone,
                ToastLevel::Success,
                format!("[{group}] {proxy}: {ms} ms"),
            );
        }
        Err(err) => {
            {
                let mut snap = snap_clone.write();
                snap.delay_update_seq = snap.delay_update_seq.wrapping_add(1);
                for g in Arc::make_mut(&mut snap.groups).iter_mut() {
                    for node in &mut g.all {
                        if node.name == proxy {
                            node.delay_ms = None;
                            node.alive = false;
                        }
                    }
                }
            }
            widget_pub.notify_immediate();
            push_toast_and_notify(
                &snap_clone,
                &notify_clone,
                ToastLevel::Warning,
                format!("[{group}] {proxy} 测速不可用: {err}"),
            );
        }
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use cp_types::ProxyNodeView;

    fn sample_group(name: &str, hidden: bool, now: &str, delay: Option<u32>) -> ProxyGroupView {
        ProxyGroupView {
            name: name.to_string(),
            group_type: "Selector".to_string(),
            now: now.to_string(),
            all: vec![ProxyNodeView {
                name: "HK-01".to_string(),
                proxy_type: "Shadowsocks".to_string(),
                alive: delay.is_some(),
                delay_ms: delay,
                udp: true,
                smart_weight: None,
                provider_name: None,
            }],
            hidden,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        }
    }

    #[test]
    fn groups_structure_epoch_ignores_delay_and_selection_but_bumps_on_structure_change() {
        let mut snap = UiSnapshot::default();
        assert_eq!(snap.groups_structure_epoch, 0);

        // Initial non-empty population changes structure (len 0 -> 2)
        apply_refreshed_groups(
            &mut snap,
            vec![
                sample_group("Proxy", false, "HK-01", None),
                sample_group("GLOBAL", true, "Proxy", None),
            ],
            false,
        );
        assert_eq!(snap.groups_structure_epoch, 1);

        // Delay update or proxy selection (`now` change) MUST NOT bump epoch
        apply_refreshed_groups(
            &mut snap,
            vec![
                sample_group("Proxy", false, "JP-01", Some(48)),
                sample_group("GLOBAL", true, "Proxy", Some(48)),
            ],
            false,
        );
        assert_eq!(snap.groups_structure_epoch, 1);

        // Visibility flip (`hidden` true -> false) MUST bump epoch
        apply_refreshed_groups(
            &mut snap,
            vec![
                sample_group("Proxy", false, "JP-01", Some(48)),
                sample_group("GLOBAL", false, "Proxy", Some(48)),
            ],
            false,
        );
        assert_eq!(snap.groups_structure_epoch, 2);

        // Group rename MUST bump epoch
        apply_refreshed_groups(
            &mut snap,
            vec![
                sample_group("AutoSelect", false, "JP-01", Some(48)),
                sample_group("GLOBAL", false, "AutoSelect", Some(48)),
            ],
            false,
        );
        assert_eq!(snap.groups_structure_epoch, 3);

        // Explicit force bump (e.g. profile activation with identical group names) MUST bump epoch
        apply_refreshed_groups(
            &mut snap,
            vec![
                sample_group("AutoSelect", false, "JP-01", Some(48)),
                sample_group("GLOBAL", false, "AutoSelect", Some(48)),
            ],
            true,
        );
        assert_eq!(snap.groups_structure_epoch, 4);
    }

    #[tokio::test]
    async fn streaming_delay_coalescer_updates_counts_and_keeps_structure_epoch_stable() {
        let mut initial = UiSnapshot::default();
        let nodes: Vec<ProxyNodeView> = (0..8)
            .map(|i| ProxyNodeView {
                name: format!("N-{i}"),
                proxy_type: "VMess".to_string(),
                alive: true,
                delay_ms: None,
                udp: true,
                smart_weight: None,
                provider_name: None,
            })
            .collect();
        apply_refreshed_groups(
            &mut initial,
            vec![ProxyGroupView {
                name: "Proxy".to_string(),
                group_type: "Selector".to_string(),
                now: "N-0".to_string(),
                all: nodes,
                hidden: false,
                testing: true,
                tested_count: 0,
                total_test_count: 8,
            }],
            false,
        );
        let initial_epoch = initial.groups_structure_epoch;
        let snap = Arc::new(RwLock::new(initial));
        let repaints = Arc::new(AtomicU64::new(0));
        let repaints_c = Arc::clone(&repaints);
        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            repaints_c.fetch_add(1, Ordering::Relaxed);
        });

        let (tx, rx) = mpsc::unbounded_channel();
        // Push 6 items (triggers immediate 6-item micro-batch flush) then 2 more after a short delay
        let sender = tokio::spawn(async move {
            for i in 0..6u32 {
                tx.send((format!("N-{i}"), Some(20 + i * 10))).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(55)).await;
            tx.send(("N-6".to_string(), None)).unwrap();
            tx.send(("N-7".to_string(), Some(15))).unwrap();
        });

        let (total, ok, best) = consume_streaming_group_delays("Proxy", rx, &snap, &notify).await;
        sender.await.unwrap();

        assert_eq!(total, 8);
        assert_eq!(ok, 7);
        assert_eq!(best, Some(("N-7".to_string(), 15)));
        assert!(repaints.load(Ordering::Relaxed) >= 2);

        let guard = snap.read();
        assert_eq!(guard.groups_structure_epoch, initial_epoch);
        assert!(guard.delay_update_seq >= 2);
        let g = &guard.groups[0];
        assert!(!g.testing);
        assert_eq!(g.tested_count, 8);
        assert_eq!(g.total_test_count, 8);
        assert_eq!(g.all[6].delay_ms, None);
        assert!(!g.all[6].alive);
        assert_eq!(g.all[7].delay_ms, Some(15));
        assert!(g.all[7].alive);
    }

    #[test]
    fn streaming_network_latency_probe_discards_stale_generation_items() {
        let mut snap = UiSnapshot::default();
        let seq = AtomicU64::new(0);
        let run1 = seq.fetch_add(1, Ordering::AcqRel) + 1;
        snap.network_probe.latency_testing = true;

        assert!(try_commit_single_latency_probe_result(
            &mut snap,
            &seq,
            run1,
            "https://fast.test".to_string(),
            Some(25),
        ));
        assert_eq!(
            snap.network_probe.latency_results.get("https://fast.test"),
            Some(&Some(25))
        );
        assert!(snap.network_probe.latency_testing);

        // Start newer run2; late results & finish from run1 must be ignored
        let run2 = seq.fetch_add(1, Ordering::AcqRel) + 1;
        assert!(!try_commit_single_latency_probe_result(
            &mut snap,
            &seq,
            run1,
            "https://slow.test".to_string(),
            Some(999),
        ));
        assert!(!try_finish_latency_probe(&mut snap, &seq, run1));
        assert!(snap.network_probe.latency_testing);
        assert!(!snap
            .network_probe
            .latency_results
            .contains_key("https://slow.test"));

        assert!(try_commit_single_latency_probe_result(
            &mut snap,
            &seq,
            run2,
            "https://slow.test".to_string(),
            Some(64),
        ));
        assert!(try_finish_latency_probe(&mut snap, &seq, run2));
        assert!(!snap.network_probe.latency_testing);
        assert_eq!(
            snap.network_probe.latency_results.get("https://slow.test"),
            Some(&Some(64))
        );
    }

    #[tokio::test]
    async fn single_proxy_delay_test_pings_only_target_node_and_leaves_group_untouched() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen_paths = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
        let seen_paths_srv = Arc::clone(&seen_paths);

        let srv = tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut buf = vec![0u8; 4096];
            let Ok(n) = socket.read(&mut buf).await else {
                return;
            };
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("")
                .to_string();
            seen_paths_srv.lock().push(path);
            let body = r#"{"delay":88}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(resp.as_bytes()).await;
        });

        let client = MihomoClient::new(crate::ipc::IpcEndpoint::Http {
            base_url: format!("http://{addr}"),
            secret: None,
        });
        let mut initial = UiSnapshot {
            core_running: true,
            ..UiSnapshot::default()
        };
        Arc::make_mut(&mut initial.groups).push(ProxyGroupView {
            name: "MESL".to_string(),
            group_type: "Selector".to_string(),
            now: "QA 卡塔尔".to_string(),
            all: vec![
                ProxyNodeView {
                    name: "QA 卡塔尔".to_string(),
                    proxy_type: "Trojan".to_string(),
                    alive: true,
                    delay_ms: Some(170),
                    udp: true,
                    smart_weight: None,
                    provider_name: None,
                },
                ProxyNodeView {
                    name: "HK 01".to_string(),
                    proxy_type: "VLESS".to_string(),
                    alive: true,
                    delay_ms: Some(32),
                    udp: true,
                    smart_weight: None,
                    provider_name: None,
                },
            ],
            hidden: false,
            testing: false,
            tested_count: 0,
            total_test_count: 0,
        });
        let snap = Arc::new(RwLock::new(initial));
        let repaints = Arc::new(AtomicU64::new(0));
        let repaints_c = Arc::clone(&repaints);
        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            repaints_c.fetch_add(1, Ordering::Relaxed);
        });
        let tmp_dir =
            std::env::temp_dir().join(format!("cp_single_node_delay_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let widget_pub =
            WidgetSnapshotPublisher::spawn(tmp_dir.clone(), Arc::clone(&snap), shutdown_rx);

        run_single_proxy_delay_test(
            client,
            "MESL".to_string(),
            "QA 卡塔尔".to_string(),
            None,
            "https://www.gstatic.com/generate_204".to_string(),
            3000,
            Arc::clone(&snap),
            notify,
            widget_pub,
        )
        .await;
        let _ = tokio::time::timeout(Duration::from_secs(2), srv).await;

        let paths = seen_paths.lock().clone();
        assert_eq!(
            paths.len(),
            1,
            "TestNodeDelay must issue exactly 1 HTTP delay request, got {paths:?}"
        );
        assert!(
            paths[0].starts_with("/proxies/QA%20%E5%8D%A1%E5%A1%94%E5%B0%94/delay?"),
            "unexpected delay endpoint path: {}",
            paths[0]
        );
        let guard = snap.read();
        assert_eq!(guard.delay_update_seq, 1);
        assert!(!guard.groups[0].testing, "group.testing must remain false");
        assert_eq!(guard.groups[0].all[0].delay_ms, Some(88));
        assert!(guard.groups[0].all[0].alive);
        assert_eq!(
            guard.groups[0].all[1].delay_ms,
            Some(32),
            "sibling node latency must remain untouched"
        );
        assert!(repaints.load(Ordering::Relaxed) >= 1);
        let _ = shutdown_tx.send(true);
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn suppress_clash_rs_tun_and_pending_auth_cover_all_platforms() {
        // macOS / Windows (`enforces_tun_auth = true`): suppress only unauthorized managed clash-rs with TUN enabled
        assert!(should_suppress_clash_rs_tun_for_os(
            true, true, false, false, true
        ));
        assert!(!should_suppress_clash_rs_tun_for_os(
            true, true, false, true, true
        ));
        assert!(!should_suppress_clash_rs_tun_for_os(
            true, true, true, false, true
        ));
        assert!(!should_suppress_clash_rs_tun_for_os(
            true, false, false, false, true
        ));
        assert!(!should_suppress_clash_rs_tun_for_os(
            false, true, false, false, true
        ));
        // Linux (`enforces_tun_auth = false` because `setcap` is not checked via euid)
        assert!(!should_suppress_clash_rs_tun_for_os(
            true, true, false, false, false
        ));

        let mut snap = UiSnapshot::default();
        snap.mihomo_config.tun.enable = true;
        snap.metrics.is_elevated = false;
        snap.metrics.attached_external = false;
        assert!(snap.tun_pending_auth_for_os(true));
        assert!(!snap.tun_pending_auth_for_os(false));

        snap.metrics.attached_external = true;
        assert!(!snap.tun_pending_auth_for_os(true));

        snap.metrics.attached_external = false;
        snap.metrics.is_elevated = true;
        assert!(!snap.tun_pending_auth_for_os(true));
    }

    #[test]
    fn clash_rs_custom_doh_path_version_gating() {
        assert!(clash_rs_supports_custom_doh_path("clash-rs 0.13.0.1"));
        assert!(clash_rs_supports_custom_doh_path("clash-rs-0.13.0.1"));
        assert!(clash_rs_supports_custom_doh_path("0.13.0.2"));
        assert!(clash_rs_supports_custom_doh_path("v0.13.0.1"));
        assert!(clash_rs_supports_custom_doh_path("clash-rs 0.13.1"));
        assert!(clash_rs_supports_custom_doh_path("1.0.0"));
        assert!(!clash_rs_supports_custom_doh_path("clash-rs 0.13.0"));
        assert!(!clash_rs_supports_custom_doh_path(
            "0.13.0-alpha+sha.07f2781"
        ));
        assert!(!clash_rs_supports_custom_doh_path(
            "0.13.1-alpha+sha.abcdef0"
        ));
        assert!(!clash_rs_supports_custom_doh_path(
            "0.13.0.1-alpha+sha.abcdef0"
        ));
        assert!(!clash_rs_supports_custom_doh_path("0.13.0.0"));
        assert!(!clash_rs_supports_custom_doh_path("0.12.2"));
        assert!(!clash_rs_supports_custom_doh_path(""));
        assert!(!clash_rs_supports_custom_doh_path("unknown"));
    }

    #[test]
    fn clash_rs_win_ipv4_only_tun_udp_version_gating_and_warning_conditions() {
        assert!(!clash_rs_supports_win_ipv4_only_tun_udp("0.13.0"));
        assert!(!clash_rs_supports_win_ipv4_only_tun_udp("clash-rs 0.13.0"));
        assert!(!clash_rs_supports_win_ipv4_only_tun_udp("0.13.0.3"));
        assert!(!clash_rs_supports_win_ipv4_only_tun_udp("v0.13.0.3"));
        assert!(clash_rs_supports_win_ipv4_only_tun_udp("0.13.0.4"));
        assert!(clash_rs_supports_win_ipv4_only_tun_udp("v0.13.0.4"));
        assert!(clash_rs_supports_win_ipv4_only_tun_udp("clash-rs 0.13.0.4"));
        assert!(clash_rs_supports_win_ipv4_only_tun_udp("0.13.1"));
        assert!(clash_rs_supports_win_ipv4_only_tun_udp("1.0.0"));
        assert!(!clash_rs_supports_win_ipv4_only_tun_udp("0.13.1-beta.1"));
        assert!(!clash_rs_supports_win_ipv4_only_tun_udp("0.13.0.4-alpha.1"));
        assert!(!clash_rs_supports_win_ipv4_only_tun_udp(""));
        assert!(!clash_rs_supports_win_ipv4_only_tun_udp("unknown"));

        let parse_root = |yaml: &str| -> serde_yaml_ng::Mapping {
            match serde_yaml_ng::from_str::<serde_yaml_ng::Value>(yaml).unwrap() {
                serde_yaml_ng::Value::Mapping(m) => m,
                other => panic!("expected YAML mapping, got {other:?}"),
            }
        };

        let tun_auto_default = parse_root("tun:\n  enable: true\n");
        let tun_auto_true = parse_root("tun:\n  enable: true\n  auto-detect-interface: true\n");
        let tun_auto_false = parse_root("tun:\n  enable: true\n  auto-detect-interface: false\n");
        let tun_disabled = parse_root("tun:\n  enable: false\n  auto-detect-interface: true\n");

        // Windows + TUN enabled + auto-detect-interface != false + old version -> warn
        assert!(should_warn_clash_rs_win_ipv4_only_tun(
            &tun_auto_default,
            "clash-rs 0.13.0.3",
            true
        ));
        assert!(should_warn_clash_rs_win_ipv4_only_tun(
            &tun_auto_true,
            "0.13.0",
            true
        ));
        assert!(should_warn_clash_rs_win_ipv4_only_tun(
            &tun_auto_true,
            "0.13.1-beta.1",
            true
        ));

        // Non-Windows -> never warn
        assert!(!should_warn_clash_rs_win_ipv4_only_tun(
            &tun_auto_true,
            "0.13.0.3",
            false
        ));

        // Fixed versions -> never warn
        assert!(!should_warn_clash_rs_win_ipv4_only_tun(
            &tun_auto_true,
            "0.13.0.4",
            true
        ));
        assert!(!should_warn_clash_rs_win_ipv4_only_tun(
            &tun_auto_true,
            "0.13.1",
            true
        ));

        // Missing/unknown version -> never warn
        assert!(!should_warn_clash_rs_win_ipv4_only_tun(
            &tun_auto_true,
            "",
            true
        ));
        assert!(!should_warn_clash_rs_win_ipv4_only_tun(
            &tun_auto_true,
            "unknown",
            true
        ));

        // TUN disabled or auto-detect-interface explicitly false -> never warn
        assert!(!should_warn_clash_rs_win_ipv4_only_tun(
            &tun_disabled,
            "0.13.0.3",
            true
        ));
        assert!(!should_warn_clash_rs_win_ipv4_only_tun(
            &tun_auto_false,
            "0.13.0.3",
            true
        ));
    }
}
