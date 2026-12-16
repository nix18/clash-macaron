use crate::dirs;
use crate::factory;
use crate::ipc::{
    push_log_entry_bounded, spawn_realtime_streams, MihomoClient, RealtimeStreamsGuard,
};
use crate::manager::CoreProcessManager;
use crate::platform;
use crate::profile;
use anyhow::Result;
use cp_types::{
    AppConfig, ControledMihomoConfig, CoreCommand, CoreVariant, LogEntry, LogLevel, OutboundMode,
    OverrideConfig, ProfileConfig, ResourceMetrics, SysProxyConfig, ToastLevel, ToastMessage,
    UiSnapshot,
};
use parking_lot::{Mutex, RwLock};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};

static NEXT_TOAST_ID: AtomicU64 = AtomicU64::new(1);
const MAX_ACTIVE_TOASTS: usize = 6;
const TOAST_TTL_MS: u64 = 6_000;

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
    pub display_version: String,
    pub upstream_version: String,
    pub force_portable: bool,
    pub startup_instant: Instant,
    pub data_dir_override: Option<PathBuf>,
    pub allow_external_attach: bool,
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
}

fn load_config_with_backup<T, F>(
    loader: F,
    path: &Path,
    label: &str,
    warnings: &mut Vec<String>,
) -> T
where
    T: Default,
    F: FnOnce() -> Result<T>,
{
    match loader() {
        Ok(cfg) => cfg,
        Err(err) => {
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
                payload: format!("[Clash Party] {msg}"),
            },
        );
    }
    repaint_notify();
}

fn configured_group_order_from_work_config(data_dir: &Path) -> Vec<String> {
    let path = dirs::work_config_path(data_dir);
    let Ok(raw) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(doc) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&raw) else {
        return Vec::new();
    };
    doc.as_mapping()
        .and_then(|m| m.get("proxy-groups"))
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
        .unwrap_or_default()
}

pub(crate) struct ControllerState {
    data_dir: PathBuf,
    display_version: String,
    upstream_version: String,
    allow_external_attach: bool,
    app_cfg: AppConfig,
    mihomo_cfg: ControledMihomoConfig,
    live_listener_ports: Option<(u16, u16, u16)>,
    live_tun_enabled: Option<bool>,
    live_outbound_mode: Option<OutboundMode>,
    profile_cfg: ProfileConfig,
    override_cfg: OverrideConfig,
    process_mgr: CoreProcessManager,
    streams_guard: Option<RealtimeStreamsGuard>,
    snapshot: Arc<RwLock<UiSnapshot>>,
    repaint_notify: Arc<dyn Fn() + Send + Sync>,
    internal_tx: mpsc::UnboundedSender<InternalEvent>,
    shutdown_req_rx: watch::Receiver<bool>,
    shutdown_done_tx: watch::Sender<bool>,
    inflight_sys_proxy_task: Option<tokio::task::JoinHandle<Result<()>>>,
    sys_proxy_touched_enable: bool,
    elevated_handoff_exit: bool,
    exit_cleanup: EmergencyExitCleanup,
    profile_updaters: HashMap<String, (String, tokio::task::JoinHandle<()>)>,
    inflight_scheduled_updates: Arc<Mutex<HashSet<String>>>,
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
                let _ = dirs::save_app_config(&self.data_dir, &self.app_cfg);
                self.sync_configs_to_snapshot();
                self.toast(
                    ToastLevel::Warning,
                    "因 Mixed 与 HTTP 端口均已关闭，已自动关闭系统代理以避免系统断网",
                );
                true
            }
        }
    }

    fn sync_configs_to_snapshot(&self) {
        self.sync_exit_cleanup_state();
        {
            let mut snap = self.snapshot.write();
            snap.app_config = self.app_cfg.clone();
            let mut view_mihomo = self.mihomo_cfg.clone();
            if self.process_mgr.is_attached_external() {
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
    }

    fn toast(&self, level: ToastLevel, text: impl Into<String>) {
        push_toast_and_notify(&self.snapshot, &self.repaint_notify, level, text);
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

    fn compile_work_config(&self) -> Result<PathBuf> {
        factory::compile_runtime_config(
            &self.data_dir,
            &self.app_cfg,
            &self.mihomo_cfg,
            &self.profile_cfg,
            &self.override_cfg,
        )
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
                    snap.editing_profile_yaml = yaml_content;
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

    fn restart_realtime_streams(&mut self, client: &MihomoClient) {
        if let Some(old) = self.streams_guard.take() {
            old.stop();
        }
        let guard = spawn_realtime_streams(
            client.clone(),
            self.mihomo_cfg.log_level.clone(),
            Arc::clone(&self.snapshot),
            Arc::clone(&self.repaint_notify),
        );
        self.streams_guard = Some(guard);
    }

    async fn initial_connect_or_start(&mut self) {
        if self.is_shutdown_requested() {
            return;
        }
        let compiled_path = match self.compile_work_config() {
            Ok(p) => p,
            Err(err) => {
                self.toast(
                    ToastLevel::Error,
                    format!("合成初始运行时配置失败: {err:#}"),
                );
                return;
            }
        };

        let connect_res = abort_on_shutdown!(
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

        match connect_res {
            Ok((client, version)) => {
                let ep_name = client.endpoint().display_name();
                let was_attached = self.process_mgr.is_attached_external();
                {
                    let mut snap = self.snapshot.write();
                    snap.core_running = true;
                    snap.core_version = version.clone();
                    snap.metrics.ipc_endpoint = ep_name.clone();
                }
                self.live_listener_ports = None;
                self.live_tun_enabled = None;
                self.live_outbound_mode = None;
                self.restart_realtime_streams(&client);
                self.refresh_core_views(&client).await;
                self.sync_exit_cleanup_state();

                if !was_attached {
                    let _ = self.reconcile_enabled_system_proxy(None, true).await;
                }

                let mode_note = if was_attached {
                    format!("已安全连接运行中的 Mihomo 内核 ({version})")
                } else {
                    format!("Mihomo 内核已就绪 ({version})")
                };
                self.toast(ToastLevel::Success, mode_note);
            }
            Err(err) => {
                self.live_listener_ports = None;
                self.live_tun_enabled = None;
                self.live_outbound_mode = None;
                {
                    let mut snap = self.snapshot.write();
                    snap.core_running = false;
                    snap.metrics.ipc_endpoint.clear();
                }
                self.toast(
                    ToastLevel::Warning,
                    format!("暂未连接 Mihomo 内核（离线配置模式可用）: {err}"),
                );
            }
        }
    }

    async fn apply_compiled_config(&mut self, force_process_restart: bool) -> Result<()> {
        let prev_sys_port = self.active_system_proxy_port();
        let compiled_path = self.compile_work_config()?;
        let (client, version) = abort_on_shutdown!(
            self.shutdown_req_rx,
            self.process_mgr.reload_or_restart(
                &self.data_dir,
                &self.app_cfg,
                &self.mihomo_cfg,
                &compiled_path,
                force_process_restart,
            )
        )?;

        {
            let mut snap = self.snapshot.write();
            snap.core_running = true;
            snap.core_version = version;
            snap.metrics.ipc_endpoint = client.endpoint().display_name();
        }
        self.live_listener_ports = None;
        self.live_tun_enabled = None;
        self.live_outbound_mode = None;
        self.restart_realtime_streams(&client);
        self.refresh_core_views(&client).await;
        self.sync_exit_cleanup_state();
        let _ = self
            .reconcile_enabled_system_proxy(prev_sys_port, false)
            .await;
        Ok(())
    }

    async fn refresh_core_views(&mut self, client: &MihomoClient) {
        if self.is_shutdown_requested() {
            return;
        }
        let group_order = configured_group_order_from_work_config(&self.data_dir);
        let fallback_mode = self
            .live_outbound_mode
            .filter(|_| self.process_mgr.is_attached_external())
            .unwrap_or(self.mihomo_cfg.mode);

        // Resolve live `/configs` BEFORE requesting mode-dependent proxy groups so attaching to a
        // core running `rule`/`global` while local `mihomo.yaml` says `direct` never filters out groups.
        let Ok((ver_res, rules_res, conns_res, (cfg_res, proxies_res))) =
            abort_on_shutdown!(self.shutdown_req_rx, async {
                Ok::<_, anyhow::Error>(tokio::join!(
                    client.get_version(),
                    client.get_rules(),
                    client.get_connections(),
                    async {
                        let cfg_res = client.get_configs().await;
                        let effective_mode = cfg_res
                            .as_ref()
                            .ok()
                            .and_then(parse_live_outbound_mode)
                            .unwrap_or(fallback_mode);
                        let proxies_res = client
                            .get_proxies_with_context(effective_mode, &group_order)
                            .await;
                        (cfg_res, proxies_res)
                    },
                ))
            })
        else {
            return;
        };

        {
            let mut snap = self.snapshot.write();
            if let Ok(ver) = ver_res {
                snap.core_running = true;
                snap.core_version = ver;
                snap.metrics.ipc_endpoint = client.endpoint().display_name();
            }
            if let Ok(groups) = proxies_res {
                snap.groups = groups;
            }
            if let Ok(rules) = rules_res {
                snap.rules = rules;
            }
            if let Ok(conns) = conns_res {
                snap.connections = conns;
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
        (self.repaint_notify)();
    }

    fn reload_configs_from_disk(&mut self) {
        let mut warnings = Vec::new();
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
                );
            }
        }

        for warn_msg in warnings {
            self.toast(ToastLevel::Warning, warn_msg);
        }
    }

    async fn handle_internal_event(&mut self, event: InternalEvent) {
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
                        return;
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
                                    return;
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
                            return;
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
                        return;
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
                                return;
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
                                    return;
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
                    return;
                }
                let is_auto_enabled = self
                    .profile_cfg
                    .items
                    .iter()
                    .find(|p| p.id == id)
                    .is_some_and(|p| p.auto_update_enabled());
                if !is_auto_enabled {
                    return;
                }
                let global_ua = self
                    .app_cfg
                    .extra
                    .get("userAgent")
                    .and_then(serde_yaml_ng::Value::as_str);
                let Ok(target) =
                    profile::resolve_remote_fetch_target(&self.profile_cfg, global_ua, &id)
                else {
                    return;
                };
                if !self
                    .inflight_scheduled_updates
                    .lock()
                    .insert(target.id.clone())
                {
                    return;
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
                    };
                    let result = profile::fetch_remote_subscription(&target.url, &params).await;
                    let _ = tx.send(InternalEvent::SingleUpdate {
                        id: target.id,
                        result,
                        silent: true,
                    });
                });
            }
        }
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

            CoreCommand::RestartCore => match self.apply_compiled_config(true).await {
                Ok(()) => self.toast(ToastLevel::Success, "Mihomo 内核已完成配置重载与重启"),
                Err(err) => {
                    self.snapshot.write().core_running = false;
                    self.toast(ToastLevel::Error, format!("重启 Mihomo 内核失败: {err:#}"));
                }
            },

            CoreCommand::SetOutboundMode(mode) => {
                let prev_mode = self.mihomo_cfg.mode;
                let prev_live_mode = self.live_outbound_mode;
                self.mihomo_cfg.mode = mode;
                if let Err(err) = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg) {
                    self.mihomo_cfg.mode = prev_mode;
                    self.toast(ToastLevel::Error, format!("保存出站模式失败: {err:#}"));
                    return true;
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

            CoreCommand::SelectProxy { group, proxy } => {
                let Some(client) = self.process_mgr.client().cloned() else {
                    self.toast(ToastLevel::Warning, "Mihomo 内核未运行，无法切换代理节点");
                    return true;
                };
                match abort_on_shutdown!(self.shutdown_req_rx, client.select_proxy(&group, &proxy))
                {
                    Ok(()) => {
                        {
                            let mut snap = self.snapshot.write();
                            if let Some(g) = snap.groups.iter_mut().find(|g| g.name == group) {
                                g.now = proxy.clone();
                            }
                        }
                        if self.app_cfg.auto_close_connection {
                            let _ = abort_on_shutdown!(
                                self.shutdown_req_rx,
                                client.close_all_connections()
                            );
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

            CoreCommand::UnfixProxy { group } => {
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
                let Some(client) = self.process_mgr.client().cloned() else {
                    self.toast(ToastLevel::Warning, "Mihomo 内核未运行，无法执行组测速");
                    return true;
                };

                let node_names: Vec<String> = {
                    let mut snap = self.snapshot.write();
                    if let Some(g) = snap.groups.iter_mut().find(|g| g.name == group) {
                        if g.testing {
                            return true;
                        }
                        g.testing = true;
                        g.all.iter().map(|n| n.name.clone()).collect()
                    } else {
                        Vec::new()
                    }
                };
                (self.repaint_notify)();

                if node_names.is_empty() {
                    self.toast(
                        ToastLevel::Warning,
                        format!("策略组 [{group}] 为空或不存在"),
                    );
                    return true;
                }

                let test_url = self.app_cfg.delay_test_url.clone();
                let timeout_ms = self.app_cfg.delay_test_timeout;
                let concurrency = self.app_cfg.delay_test_concurrency;
                let snap_clone = Arc::clone(&self.snapshot);
                let notify_clone = Arc::clone(&self.repaint_notify);

                tokio::spawn(async move {
                    let results = client
                        .test_group_delays_concurrent(
                            node_names,
                            &test_url,
                            timeout_ms,
                            concurrency,
                        )
                        .await;
                    let mut ok_count = 0usize;
                    let mut best: Option<(String, u32)> = None;
                    for (name, delay_opt) in &results {
                        if let Some(d) = *delay_opt {
                            ok_count += 1;
                            if best.as_ref().is_none_or(|(_, b)| d < *b) {
                                best = Some((name.clone(), d));
                            }
                        }
                    }
                    {
                        let mut snap = snap_clone.write();
                        for g in &mut snap.groups {
                            if g.name == group {
                                g.testing = false;
                            }
                            for node in &mut g.all {
                                if let Some(measured) = results.get(&node.name) {
                                    node.delay_ms = *measured;
                                    node.alive = measured.is_some();
                                }
                            }
                        }
                    }
                    let summary = match best {
                        Some((best_name, best_ms)) => format!(
                            "[{group}] 测速完成: {ok_count}/{} 可用，最快 {best_name} ({best_ms} ms)",
                            results.len()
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

            CoreCommand::AutoSelectBestInGroup { group } => {
                let Some(client) = self.process_mgr.client().cloned() else {
                    self.toast(ToastLevel::Warning, "Mihomo 内核未运行，无法自动优选节点");
                    return true;
                };

                let (existing_best, node_names) = {
                    let mut snap = self.snapshot.write();
                    if let Some(g) = snap.groups.iter_mut().find(|g| g.name == group) {
                        let best = g
                            .all
                            .iter()
                            .filter_map(|n| {
                                n.delay_ms.filter(|&d| d > 0).map(|d| (n.name.clone(), d))
                            })
                            .min_by_key(|(_, d)| *d);
                        let names: Vec<String> = g.all.iter().map(|n| n.name.clone()).collect();
                        if best.is_none() {
                            g.testing = true;
                        }
                        (best, names)
                    } else {
                        (None, Vec::new())
                    }
                };
                (self.repaint_notify)();

                if node_names.is_empty() {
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
                let snap_clone = Arc::clone(&self.snapshot);
                let notify_clone = Arc::clone(&self.repaint_notify);

                tokio::spawn(async move {
                    let chosen = if let Some(pair) = existing_best {
                        Some(pair)
                    } else {
                        let results = client
                            .test_group_delays_concurrent(
                                node_names,
                                &test_url,
                                timeout_ms,
                                concurrency,
                            )
                            .await;
                        {
                            let mut snap = snap_clone.write();
                            for g in &mut snap.groups {
                                if g.name == group {
                                    g.testing = false;
                                }
                                for node in &mut g.all {
                                    if let Some(measured) = results.get(&node.name) {
                                        node.delay_ms = *measured;
                                        node.alive = measured.is_some();
                                    }
                                }
                            }
                        }
                        results
                            .into_iter()
                            .filter_map(|(k, v)| v.filter(|&d| d > 0).map(|d| (k, d)))
                            .min_by_key(|(_, d)| *d)
                    };

                    match chosen {
                        Some((best_node, best_ms)) => {
                            match client.select_proxy(&group, &best_node).await {
                                Ok(()) => {
                                    if auto_close {
                                        let _ = client.close_all_connections().await;
                                    }
                                    {
                                        let mut snap = snap_clone.write();
                                        if let Some(g) =
                                            snap.groups.iter_mut().find(|g| g.name == group)
                                        {
                                            g.now = best_node.clone();
                                        }
                                    }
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
                let Some(client) = self.process_mgr.client().cloned() else {
                    self.toast(ToastLevel::Warning, "Mihomo 内核未运行，无法测试节点延迟");
                    return true;
                };

                let test_url = self.app_cfg.delay_test_url.clone();
                let timeout_ms = self.app_cfg.delay_test_timeout;
                let snap_clone = Arc::clone(&self.snapshot);
                let notify_clone = Arc::clone(&self.repaint_notify);

                tokio::spawn(async move {
                    match client.test_proxy_delay(&proxy, &test_url, timeout_ms).await {
                        Ok(ms) => {
                            {
                                let mut snap = snap_clone.write();
                                for g in &mut snap.groups {
                                    for node in &mut g.all {
                                        if node.name == proxy {
                                            node.delay_ms = Some(ms);
                                            node.alive = true;
                                        }
                                    }
                                }
                            }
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
                                for g in &mut snap.groups {
                                    for node in &mut g.all {
                                        if node.name == proxy {
                                            node.delay_ms = None;
                                            node.alive = false;
                                        }
                                    }
                                }
                            }
                            push_toast_and_notify(
                                &snap_clone,
                                &notify_clone,
                                ToastLevel::Warning,
                                format!("[{group}] {proxy} 测速不可用: {err}"),
                            );
                        }
                    }
                });
            }

            CoreCommand::ToggleSystemProxy(enable) => {
                let resolved_port = self.active_system_proxy_port();
                if enable && resolved_port.is_none() {
                    self.toast(
                        ToastLevel::Warning,
                        "开启系统代理需要先启用 Mixed 混合端口或 HTTP 端口",
                    );
                    return true;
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

            CoreCommand::ToggleTun(enable) => {
                #[cfg(not(target_os = "linux"))]
                if enable
                    && !platform::is_process_elevated()
                    && !self.process_mgr.is_attached_external()
                {
                    self.toast(
                        ToastLevel::Warning,
                        "开启 TUN 虚拟网卡需要管理员/Root 权限，请先点击「以管理员重启」",
                    );
                    return true;
                }

                let prev = self.mihomo_cfg.tun.enable;
                let prev_live_tun = self.live_tun_enabled;
                self.mihomo_cfg.tun.enable = enable;
                if let Err(err) = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg) {
                    self.mihomo_cfg.tun.enable = prev;
                    self.toast(ToastLevel::Error, format!("写入 TUN 配置失败: {err:#}"));
                    return true;
                }
                if self.process_mgr.is_attached_external() {
                    self.live_tun_enabled = Some(enable);
                }
                self.sync_configs_to_snapshot();

                if let Some(client) = self
                    .process_mgr
                    .client()
                    .cloned()
                    .filter(|_| !self.is_shutdown_requested())
                {
                    let prev_sys_port = self.active_system_proxy_port();
                    let compiled_opt = self.compile_work_config().ok();
                    let is_full_reload = !self.process_mgr.is_attached_external()
                        && compiled_opt.is_some()
                        && enable
                        && self.app_cfg.core == CoreVariant::MihomoSmart
                        && self.app_cfg.enable_smart_override;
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
                                self.live_outbound_mode = None;
                                self.refresh_core_views(&client).await;
                                let _ = self
                                    .reconcile_enabled_system_proxy(prev_sys_port, false)
                                    .await;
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

            CoreCommand::RequestAdminRestart => {
                #[cfg(target_os = "linux")]
                {
                    if platform::is_process_elevated() {
                        self.toast(ToastLevel::Info, "当前进程已具备 Root 权限");
                        return true;
                    }
                    let Some(core_bin) =
                        crate::manager::locate_core_binary(&self.data_dir, self.app_cfg.core)
                    else {
                        self.toast(
                            ToastLevel::Warning,
                            "未找到本地 Mihomo 内核可执行文件，无法执行 cap_net_admin 授权",
                        );
                        return true;
                    };

                    self.toast(
                        ToastLevel::Info,
                        "正在请求为 Mihomo 内核授予网络管理权限 (cap_net_admin)...",
                    );
                    let bin_for_cap = core_bin.clone();
                    let cap_res = tokio::task::spawn_blocking(move || {
                        platform::grant_linux_core_capabilities(&bin_for_cap)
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

                #[cfg(not(target_os = "linux"))]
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
                self.sync_configs_to_snapshot();

                match self.apply_compiled_config(true).await {
                    Ok(()) => self.toast(
                        ToastLevel::Success,
                        format!("已切换至 {} 内核并完成热重载", variant.executable_stem()),
                    ),
                    Err(err) => {
                        self.toast(
                            ToastLevel::Warning,
                            format!(
                                "已记录内核偏好 {}，但启动该内核失败: {err:#}",
                                variant.executable_stem()
                            ),
                        );
                    }
                }
            }

            CoreCommand::FlushSmartCache => {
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

            CoreCommand::AddRemoteProfile { name, url } => {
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
                    match self.apply_compiled_config(false).await {
                        Ok(()) => {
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
                let target =
                    match profile::resolve_remote_fetch_target(&self.profile_cfg, global_ua, &id) {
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
                    .filter_map(|p| profile::extract_remote_fetch_target(p, global_ua))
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
                        snap.editing_profile_yaml.clear();
                        snap.editing_profile_loading = false;
                        snap.editing_profile_saving = false;
                        snap.editing_profile_revision =
                            snap.editing_profile_revision.wrapping_add(1);
                    }
                }
                self.reconcile_profile_auto_updaters(false);
                self.sync_configs_to_snapshot();

                if was_current && self.process_mgr.client().is_some() {
                    let _ = self.apply_compiled_config(false).await;
                }
                self.toast(ToastLevel::Success, format!("已删除订阅「{removed_name}」"));
            }

            CoreCommand::LoadProfileRawYaml { id } => {
                {
                    let mut snap = self.snapshot.write();
                    snap.editing_profile_id = Some(id.clone());
                    snap.editing_profile_loading = true;
                    snap.editing_profile_saving = false;
                    snap.editing_profile_yaml.clear();
                }
                (self.repaint_notify)();

                match profile::load_profile_raw_yaml(&self.data_dir, &id) {
                    Ok(yaml) => {
                        {
                            let mut snap = self.snapshot.write();
                            snap.editing_profile_id = Some(id);
                            snap.editing_profile_yaml = yaml;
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
                    .unwrap_or("default");
                let rule_path = dirs::rule_file_path(&self.data_dir, rule_id);
                let prev_rule_content = fs::read_to_string(&rule_path).ok();

                match profile::add_quick_rule(
                    &self.data_dir,
                    self.profile_cfg.current.as_deref(),
                    &rule_type,
                    &payload,
                    &target,
                ) {
                    Ok(formatted) => {
                        if !self.is_shutdown_requested() && self.process_mgr.client().is_some() {
                            match self.apply_compiled_config(false).await {
                                Ok(()) => self.toast(
                                    ToastLevel::Success,
                                    format!("已添加快捷规则并热重载生效: {formatted}"),
                                ),
                                Err(err) => {
                                    match prev_rule_content {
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

            CoreCommand::CloseConnection(conn_id) => {
                let Some(client) = self.process_mgr.client().cloned() else {
                    self.toast(ToastLevel::Warning, "Mihomo 内核未运行，无法断开连接");
                    return true;
                };
                match abort_on_shutdown!(self.shutdown_req_rx, client.close_connection(&conn_id)) {
                    Ok(()) => {
                        {
                            let mut snap = self.snapshot.write();
                            snap.connections.connections.retain(|c| c.id != conn_id);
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
                            snap.connections.connections.clear();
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

                let prev_sys_port = self.active_system_proxy_port();
                self.mihomo_cfg.mixed_port = mixed_port;
                self.mihomo_cfg.socks_port = socks_port;
                self.mihomo_cfg.port = http_port;
                self.mihomo_cfg.allow_lan = allow_lan;

                if let Err(err) = dirs::save_mihomo_config(&self.data_dir, &self.mihomo_cfg) {
                    self.toast(ToastLevel::Error, format!("保存端口设置失败: {err:#}"));
                    return true;
                }
                let _ = self.compile_work_config();

                if let Some(client) = self
                    .process_mgr
                    .client()
                    .cloned()
                    .filter(|_| !self.is_shutdown_requested())
                {
                    let patch = serde_json::json!({
                        "mixed-port": mixed_port,
                        "socks-port": socks_port,
                        "port": http_port,
                        "allow-lan": allow_lan,
                    });
                    if let Err(err) =
                        abort_on_shutdown!(self.shutdown_req_rx, client.patch_configs(&patch))
                    {
                        self.toast(ToastLevel::Error, format!("应用新端口到内核失败: {err:#}"));
                        return true;
                    }
                    self.live_listener_ports = Some((mixed_port, http_port, socks_port));
                } else {
                    self.live_listener_ports = None;
                }
                self.sync_configs_to_snapshot();

                if self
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

            CoreCommand::UpdateAppPreferences {
                theme,
                language,
                show_floating_window,
                release_window_on_close,
                hide_unavailable_proxies,
                enable_smart_override,
                smart_use_light_gbm,
                smart_collect_data,
                smart_strategy,
                delay_test_url,
                delay_test_timeout,
                delay_test_concurrency,
            } => {
                let smart_changed = self.app_cfg.enable_smart_override != enable_smart_override
                    || self.app_cfg.smart_core_use_light_gbm != smart_use_light_gbm
                    || self.app_cfg.smart_core_collect_data != smart_collect_data
                    || self.app_cfg.smart_core_strategy != smart_strategy;

                self.app_cfg.app_theme = theme;
                self.app_cfg.language = language;
                self.app_cfg.show_floating_window = show_floating_window;
                self.app_cfg.release_window_on_close = release_window_on_close;
                self.app_cfg.hide_unavailable_proxies = hide_unavailable_proxies;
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

            CoreCommand::ClearLogs => {
                {
                    let mut snap = self.snapshot.write();
                    snap.logs.clear();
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

            CoreCommand::Shutdown => {
                return false;
            }
        }

        true
    }

    async fn execute_shutdown(&mut self) {
        for (_, (_, handle)) in self.profile_updaters.drain() {
            handle.abort();
        }
        if let Some(guard) = self.streams_guard.take() {
            guard.stop();
        }
        if let Some(inflight) = self.inflight_sys_proxy_task.take() {
            let _ = inflight.await;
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
        {
            let mut snap = self.snapshot.write();
            snap.core_running = false;
            snap.editing_profile_saving = false;
            snap.quit_requested = true;
        }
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
    let app_cfg = load_config_with_backup(
        || dirs::load_or_init_app_config(&data_dir),
        &dirs::app_config_path(&data_dir),
        "应用配置 (config.yaml) ",
        &mut init_warnings,
    );
    let mihomo_cfg = load_config_with_backup(
        || dirs::load_or_init_mihomo_config(&data_dir),
        &dirs::mihomo_config_path(&data_dir),
        "内核配置 (mihomo.yaml) ",
        &mut init_warnings,
    );
    let profile_cfg = load_config_with_backup(
        || dirs::load_or_init_profile_config(&data_dir),
        &dirs::profile_config_path(&data_dir),
        "订阅列表 (profile.yaml) ",
        &mut init_warnings,
    );
    let override_cfg = load_config_with_backup(
        || dirs::load_or_init_override_config(&data_dir),
        &dirs::override_config_path(&data_dir),
        "覆写配置 (override.yaml) ",
        &mut init_warnings,
    );

    let is_elevated = platform::is_process_elevated();
    let gui_rss_bytes = platform::current_process_rss_bytes();
    let startup_ms = opts.startup_instant.elapsed().as_millis() as u64;

    let initial_snapshot = UiSnapshot {
        display_version: opts.display_version.clone(),
        upstream_version: opts.upstream_version.clone(),
        core_version: String::new(),
        core_running: false,
        data_dir: data_dir.clone(),
        app_config: app_cfg.clone(),
        mihomo_config: mihomo_cfg.clone(),
        profiles: profile_cfg.clone(),
        overrides: override_cfg.clone(),
        metrics: ResourceMetrics {
            gui_rss_bytes,
            core_inuse_bytes: 0,
            startup_ms,
            is_portable,
            is_elevated,
            ipc_endpoint: String::new(),
        },
        ..UiSnapshot::default()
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
                let is_shutdown = matches!(cmd, CoreCommand::Shutdown);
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

    // 2-second GUI process RSS sampler & expired toast sweeper
    {
        let snap_metrics = Arc::clone(&snapshot);
        let notify_metrics = Arc::clone(&repaint_notify);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(2));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        let rss = platform::current_process_rss_bytes();
                        let now_ms = profile::now_unix_ms();
                        let changed = {
                            let mut snap = snap_metrics.write();
                            let prev_rss = snap.metrics.gui_rss_bytes;
                            snap.metrics.gui_rss_bytes = rss;
                            let before_toasts = snap.toasts.len();
                            snap.toasts.retain(|t| now_ms.saturating_sub(t.created_unix_ms) < TOAST_TTL_MS);
                            prev_rss != rss || snap.toasts.len() != before_toasts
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

    // Main controller event loop
    {
        let snap_loop = Arc::clone(&snapshot);
        let notify_loop = Arc::clone(&repaint_notify);
        let mut state = ControllerState {
            data_dir,
            display_version: opts.display_version,
            upstream_version: opts.upstream_version,
            allow_external_attach: opts.allow_external_attach,
            app_cfg,
            mihomo_cfg,
            live_listener_ports: None,
            live_tun_enabled: None,
            live_outbound_mode: None,
            profile_cfg,
            override_cfg,
            process_mgr: CoreProcessManager::with_allow_attach(opts.allow_external_attach),
            streams_guard: None,
            snapshot: snap_loop,
            repaint_notify: notify_loop,
            internal_tx,
            shutdown_req_rx,
            shutdown_done_tx,
            inflight_sys_proxy_task: None,
            sys_proxy_touched_enable: false,
            elevated_handoff_exit: false,
            exit_cleanup: emergency_cleanup.clone(),
            profile_updaters: HashMap::new(),
            inflight_scheduled_updates: Arc::new(Mutex::new(HashSet::new())),
        };

        tokio::spawn(async move {
            state.initial_connect_or_start().await;
            state.reconcile_profile_auto_updaters(true);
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
                            state.handle_internal_event(ev).await;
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
