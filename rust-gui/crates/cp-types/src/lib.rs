use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

/// Four-part version representation tracking upstream Clash Party (`X.Y.Z`) plus Rust edition patch (`.N`).
/// Example: upstream `2.0.5` + fork patch `1` => display `2.0.5.1`, Cargo SemVer `2.0.5+1`, Windows PE `(2, 0, 5, 1)`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FourPartVersion {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
    pub fork_patch: u16,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum VersionParseError {
    #[error("invalid four-part version '{0}', expected X.Y.Z.N or X.Y.Z+N")]
    InvalidFormat(String),
}

impl FourPartVersion {
    pub const fn new(major: u16, minor: u16, patch: u16, fork_patch: u16) -> Self {
        Self {
            major,
            minor,
            patch,
            fork_patch,
        }
    }

    /// Upstream 3-part base version (e.g. `"2.0.5"`), also used for compatible subscription `User-Agent`.
    pub fn upstream_base(&self) -> String {
        format!("{}.{}.{}", self.major, self.minor, self.patch)
    }

    /// Cargo SemVer 2.0 compatible representation (`"2.0.5+1"`).
    pub fn cargo_semver(&self) -> String {
        format!(
            "{}.{}.{}+{}",
            self.major, self.minor, self.patch, self.fork_patch
        )
    }

    /// Git release tag (`"v2.0.5.1"`).
    pub fn git_tag(&self) -> String {
        format!("v{self}")
    }

    /// Packed 64-bit Windows PE `FILEVERSION` / `PRODUCTVERSION` integer.
    pub const fn windows_pe_u64(&self) -> u64 {
        ((self.major as u64) << 48)
            | ((self.minor as u64) << 32)
            | ((self.patch as u64) << 16)
            | (self.fork_patch as u64)
    }

    /// Reconcile against an upstream 3-part version:
    /// - If upstream base changed (`2.0.5` -> `2.0.6`), resets to `.1` (`2.0.6.1`).
    /// - If upstream base is unchanged and `bump_same_base` is true, increments to `.(N+1)`.
    pub fn reconcile_with_upstream(
        &self,
        upstream_three_part: &str,
        bump_same_base: bool,
    ) -> Result<Self, VersionParseError> {
        let clean = upstream_three_part
            .trim()
            .trim_start_matches('v')
            .split('-')
            .next()
            .unwrap_or_default();
        let parts: Vec<&str> = clean.split('.').collect();
        if parts.len() != 3 {
            return Err(VersionParseError::InvalidFormat(
                upstream_three_part.to_string(),
            ));
        }
        let major = parts[0]
            .parse::<u16>()
            .map_err(|_| VersionParseError::InvalidFormat(upstream_three_part.to_string()))?;
        let minor = parts[1]
            .parse::<u16>()
            .map_err(|_| VersionParseError::InvalidFormat(upstream_three_part.to_string()))?;
        let patch = parts[2]
            .parse::<u16>()
            .map_err(|_| VersionParseError::InvalidFormat(upstream_three_part.to_string()))?;

        if (major, minor, patch) != (self.major, self.minor, self.patch) {
            Ok(Self::new(major, minor, patch, 1))
        } else if bump_same_base {
            Ok(Self::new(
                major,
                minor,
                patch,
                self.fork_patch.saturating_add(1),
            ))
        } else {
            Ok(self.clone())
        }
    }
}

impl fmt::Display for FourPartVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}.{}.{}.{}",
            self.major, self.minor, self.patch, self.fork_patch
        )
    }
}

impl FromStr for FourPartVersion {
    type Err = VersionParseError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let trimmed = raw.trim().trim_start_matches('v');
        // Strip dev suffix such as `-d1216.abcdef0` if present
        let base_str = trimmed.split('-').next().unwrap_or(trimmed);
        let normalized = base_str.replace('+', ".");
        let parts: Vec<&str> = normalized.split('.').collect();
        if parts.len() != 4 {
            return Err(VersionParseError::InvalidFormat(raw.to_string()));
        }
        let major = parts[0]
            .parse::<u16>()
            .map_err(|_| VersionParseError::InvalidFormat(raw.to_string()))?;
        let minor = parts[1]
            .parse::<u16>()
            .map_err(|_| VersionParseError::InvalidFormat(raw.to_string()))?;
        let patch = parts[2]
            .parse::<u16>()
            .map_err(|_| VersionParseError::InvalidFormat(raw.to_string()))?;
        let fork_patch = parts[3]
            .parse::<u16>()
            .map_err(|_| VersionParseError::InvalidFormat(raw.to_string()))?;
        if fork_patch == 0 {
            return Err(VersionParseError::InvalidFormat(raw.to_string()));
        }
        Ok(Self::new(major, minor, patch, fork_patch))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutboundMode {
    #[default]
    Rule,
    Global,
    Direct,
}

impl OutboundMode {
    pub const fn as_api_str(self) -> &'static str {
        match self {
            Self::Rule => "rule",
            Self::Global => "global",
            Self::Direct => "direct",
        }
    }
}

impl Serialize for OutboundMode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_api_str())
    }
}

impl<'de> Deserialize<'de> for OutboundMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let opt = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
        let Some(serde_yaml_ng::Value::String(raw)) = opt else {
            return Ok(Self::default());
        };
        match raw.trim().to_ascii_lowercase().as_str() {
            "global" => Ok(Self::Global),
            "direct" => Ok(Self::Direct),
            _ => Ok(Self::Rule),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CoreVariant {
    #[default]
    Mihomo,
    MihomoAlpha,
    MihomoSmart,
    MihomoSpecific,
}

impl CoreVariant {
    pub const fn executable_stem(self) -> &'static str {
        match self {
            Self::Mihomo => "mihomo",
            Self::MihomoAlpha => "mihomo-alpha",
            Self::MihomoSmart => "mihomo-smart",
            Self::MihomoSpecific => "mihomo-specific",
        }
    }
}

impl Serialize for CoreVariant {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.executable_stem())
    }
}

impl<'de> Deserialize<'de> for CoreVariant {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let opt = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
        let Some(serde_yaml_ng::Value::String(raw)) = opt else {
            return Ok(Self::default());
        };
        match raw.trim() {
            "mihomo-alpha" => Ok(Self::MihomoAlpha),
            "mihomo-smart" => Ok(Self::MihomoSmart),
            "mihomo-specific" => Ok(Self::MihomoSpecific),
            _ => Ok(Self::Mihomo),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    System,
    Dark,
    Light,
}

impl Serialize for ThemeMode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let s = match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        };
        serializer.serialize_str(s)
    }
}

impl<'de> Deserialize<'de> for ThemeMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let opt = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
        let Some(serde_yaml_ng::Value::String(raw)) = opt else {
            return Ok(Self::default());
        };
        match raw.trim().to_ascii_lowercase().as_str() {
            "dark" => Ok(Self::Dark),
            "light" => Ok(Self::Light),
            _ => Ok(Self::System),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppLanguage {
    #[default]
    ZhCn,
    EnUs,
}

impl Serialize for AppLanguage {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let s = match self {
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
        };
        serializer.serialize_str(s)
    }
}

impl<'de> Deserialize<'de> for AppLanguage {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let opt = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
        let Some(serde_yaml_ng::Value::String(raw)) = opt else {
            return Ok(Self::default());
        };
        let lower = raw.trim().to_ascii_lowercase();
        if lower.starts_with("zh") {
            Ok(Self::ZhCn)
        } else {
            Ok(Self::EnUs)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SmartCoreStrategy {
    #[default]
    StickySessions,
    RoundRobin,
}

impl SmartCoreStrategy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StickySessions => "sticky-sessions",
            Self::RoundRobin => "round-robin",
        }
    }
}

impl Serialize for SmartCoreStrategy {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for SmartCoreStrategy {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let opt = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
        let Some(serde_yaml_ng::Value::String(raw)) = opt else {
            return Ok(Self::default());
        };
        match raw.trim().to_ascii_lowercase().as_str() {
            "round-robin" => Ok(Self::RoundRobin),
            _ => Ok(Self::StickySessions),
        }
    }
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_null_true<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<bool, D::Error> {
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(true))
}

fn deserialize_flexible_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let val = serde_yaml_ng::Value::deserialize(deserializer)?;
    match val {
        serde_yaml_ng::Value::String(s) => Ok(s),
        serde_yaml_ng::Value::Number(n) => Ok(n.to_string()),
        serde_yaml_ng::Value::Null => Ok(String::new()),
        other => Err(serde::de::Error::custom(format!(
            "invalid id value: {other:?}"
        ))),
    }
}

fn deserialize_opt_flexible_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    match val {
        None | Some(serde_yaml_ng::Value::Null) => Ok(None),
        Some(serde_yaml_ng::Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(serde_yaml_ng::Value::String(s)) => Ok(Some(s)),
        Some(serde_yaml_ng::Value::Number(n)) => Ok(Some(n.to_string())),
        Some(_) => Ok(None),
    }
}

fn deserialize_flexible_id_vec<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    let Some(serde_yaml_ng::Value::Sequence(seq)) = val else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(seq.len());
    for item in seq {
        match item {
            serde_yaml_ng::Value::String(s) if !s.trim().is_empty() => out.push(s),
            serde_yaml_ng::Value::Number(n) => {
                let s = n.to_string();
                if !s.contains("inf") && !s.contains("nan") {
                    out.push(s);
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

fn value_to_u64_lossy(val: &serde_yaml_ng::Value) -> Option<u64> {
    match val {
        serde_yaml_ng::Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                Some(u)
            } else if let Some(i) = n.as_i64() {
                Some(i.max(0) as u64)
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f >= 0.0 {
                    Some(f as u64)
                } else {
                    None
                }
            } else {
                None
            }
        }
        serde_yaml_ng::Value::String(s) => s.trim().parse::<f64>().ok().and_then(|f| {
            if f.is_finite() && f >= 0.0 {
                Some(f as u64)
            } else {
                None
            }
        }),
        _ => None,
    }
}

fn deserialize_tolerant_u64<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u64, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    Ok(val.as_ref().and_then(value_to_u64_lossy).unwrap_or(0))
}

fn deserialize_tolerant_opt_u64<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u64>, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    Ok(val.as_ref().and_then(value_to_u64_lossy).filter(|&v| v > 0))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SysProxyConfig {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub enable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(
        default = "default_sysproxy_mode",
        deserialize_with = "deserialize_sysproxy_mode"
    )]
    pub mode: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub bypass: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

pub const DEFAULT_PAC_SCRIPT: &str = "\nfunction FindProxyForURL(url, host) {\n  return \"PROXY 127.0.0.1:%mixed-port%; SOCKS5 127.0.0.1:%mixed-port%; DIRECT;\";\n}\n";

impl SysProxyConfig {
    /// Returns the configured non-empty `sysProxy.host`, defaulting to `"127.0.0.1"` when absent or blank
    /// (matching upstream Electron `src/main/sys/sysproxy.ts`).
    pub fn resolved_host(&self) -> &str {
        self.host
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("127.0.0.1")
    }

    /// Returns `true` when `sysProxy.mode` is set to `"auto"` (PAC automatic proxy configuration).
    pub fn is_auto_mode(&self) -> bool {
        self.mode.trim().eq_ignore_ascii_case("auto")
    }

    /// Renders the configured `pacScript` (or upstream default PAC template), substituting `%mixed-port%`.
    pub fn render_pac_script(&self, proxy_port: u16) -> String {
        let template = self
            .extra
            .get("pacScript")
            .and_then(serde_yaml_ng::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_PAC_SCRIPT);
        template.replace("%mixed-port%", &proxy_port.to_string())
    }
}

fn default_sysproxy_mode() -> String {
    "manual".to_string()
}

fn deserialize_sysproxy_mode<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_sysproxy_mode))
}

impl Default for SysProxyConfig {
    fn default() -> Self {
        Self {
            enable: false,
            host: None,
            mode: default_sysproxy_mode(),
            bypass: vec![
                "localhost".to_string(),
                "127.*".to_string(),
                "10.*".to_string(),
                "172.16.*".to_string(),
                "192.168.*".to_string(),
            ],
            extra: BTreeMap::new(),
        }
    }
}

/// Lossless model of `%APPDATA%/mihomo-party/config.yaml` (`IAppConfig`).
/// Unknown upstream fields are preserved via `extra` so switching between Electron and Rust never loses data.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    #[serde(default)]
    pub core: CoreVariant,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub enable_smart_core: bool,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub enable_smart_override: bool,
    #[serde(
        rename = "smartCoreUseLightGBM",
        alias = "smartCoreUseLightGbm",
        default = "default_true",
        deserialize_with = "deserialize_null_true"
    )]
    pub smart_core_use_light_gbm: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub smart_core_collect_data: bool,
    #[serde(default)]
    pub smart_core_strategy: SmartCoreStrategy,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub silent_start: bool,
    #[serde(default)]
    pub app_theme: ThemeMode,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub use_window_frame: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub show_floating_window: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub disable_tray: bool,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub auto_close_connection: bool,
    #[serde(
        default = "default_delay_test_url",
        deserialize_with = "deserialize_delay_test_url"
    )]
    pub delay_test_url: String,
    #[serde(
        default = "default_delay_test_timeout",
        deserialize_with = "deserialize_delay_test_timeout"
    )]
    pub delay_test_timeout: u32,
    #[serde(
        default = "default_delay_test_concurrency",
        deserialize_with = "deserialize_delay_test_concurrency"
    )]
    pub delay_test_concurrency: usize,
    #[serde(
        default = "default_subscription_timeout",
        deserialize_with = "deserialize_subscription_timeout"
    )]
    pub subscription_timeout: u64,
    #[serde(default)]
    pub language: AppLanguage,
    #[serde(
        default = "default_sider_width",
        deserialize_with = "deserialize_sider_width"
    )]
    pub sider_width: f32,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub hide_unavailable_proxies: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub sys_proxy: SysProxyConfig,
    /// Rust Native Edition specific option: release GPU window when hidden to tray for ~8MB idle RAM.
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub release_window_on_close: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

const fn default_true() -> bool {
    true
}
fn default_delay_test_url() -> String {
    "https://www.gstatic.com/generate_204".to_string()
}
const fn default_delay_test_timeout() -> u32 {
    5000
}
const fn default_delay_test_concurrency() -> usize {
    16
}
const fn default_subscription_timeout() -> u64 {
    30_000
}
const fn default_sider_width() -> f32 {
    220.0
}

fn deserialize_delay_test_url<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_delay_test_url))
}
fn deserialize_delay_test_timeout<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u32, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    Ok(val
        .as_ref()
        .and_then(value_to_u64_lossy)
        .filter(|&v| v > 0)
        .map(|v| v.min(u32::MAX as u64) as u32)
        .unwrap_or_else(default_delay_test_timeout))
}
fn deserialize_delay_test_concurrency<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<usize, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    Ok(val
        .as_ref()
        .and_then(value_to_u64_lossy)
        .filter(|&v| v > 0)
        .map(|v| v.min(256) as usize)
        .unwrap_or_else(default_delay_test_concurrency))
}
fn deserialize_subscription_timeout<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u64, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    Ok(val
        .as_ref()
        .and_then(value_to_u64_lossy)
        .filter(|&v| v > 0)
        .unwrap_or_else(default_subscription_timeout))
}
fn deserialize_sider_width<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<f32, D::Error> {
    let val = Option::<f32>::deserialize(deserializer).unwrap_or(None);
    Ok(val
        .filter(|v| v.is_finite() && *v >= 120.0)
        .unwrap_or_else(default_sider_width))
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            core: CoreVariant::Mihomo,
            enable_smart_core: false,
            enable_smart_override: true,
            smart_core_use_light_gbm: true,
            smart_core_collect_data: false,
            smart_core_strategy: SmartCoreStrategy::StickySessions,
            silent_start: false,
            app_theme: ThemeMode::System,
            use_window_frame: false,
            show_floating_window: false,
            disable_tray: false,
            auto_close_connection: true,
            delay_test_url: default_delay_test_url(),
            delay_test_timeout: default_delay_test_timeout(),
            delay_test_concurrency: default_delay_test_concurrency(),
            subscription_timeout: default_subscription_timeout(),
            language: AppLanguage::ZhCn,
            sider_width: default_sider_width(),
            hide_unavailable_proxies: false,
            sys_proxy: SysProxyConfig::default(),
            release_window_on_close: true,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct TunConfig {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub enable: bool,
    #[serde(
        default = "default_tun_stack",
        deserialize_with = "deserialize_tun_stack"
    )]
    pub stack: String,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub auto_route: bool,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub auto_detect_interface: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub strict_route: bool,
    #[serde(
        default = "default_dns_hijack",
        deserialize_with = "deserialize_dns_hijack"
    )]
    pub dns_hijack: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

fn default_tun_stack() -> String {
    "mixed".to_string()
}
fn default_dns_hijack() -> Vec<String> {
    vec!["any:53".to_string()]
}
fn deserialize_tun_stack<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_tun_stack))
}
fn deserialize_dns_hijack<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    Ok(Option::<Vec<String>>::deserialize(deserializer)?.unwrap_or_else(default_dns_hijack))
}

impl Default for TunConfig {
    fn default() -> Self {
        Self {
            enable: false,
            stack: default_tun_stack(),
            auto_route: true,
            auto_detect_interface: true,
            strict_route: false,
            dns_hijack: default_dns_hijack(),
            extra: BTreeMap::new(),
        }
    }
}

/// Lossless model of `%APPDATA%/mihomo-party/mihomo.yaml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ControledMihomoConfig {
    #[serde(
        default = "default_mixed_port",
        deserialize_with = "deserialize_mixed_port"
    )]
    pub mixed_port: u16,
    #[serde(default, deserialize_with = "deserialize_port_u16")]
    pub socks_port: u16,
    #[serde(default, deserialize_with = "deserialize_port_u16")]
    pub port: u16,
    #[serde(default, deserialize_with = "deserialize_port_u16")]
    pub redir_port: u16,
    #[serde(default, deserialize_with = "deserialize_port_u16")]
    pub tproxy_port: u16,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub allow_lan: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub ipv6: bool,
    #[serde(default)]
    pub mode: OutboundMode,
    #[serde(
        default = "default_log_level",
        deserialize_with = "deserialize_log_level"
    )]
    pub log_level: String,
    #[serde(default)]
    pub external_controller: Option<String>,
    #[serde(default)]
    pub secret: Option<String>,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub unified_delay: bool,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub tcp_concurrent: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub tun: TunConfig,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

const fn default_mixed_port() -> u16 {
    7890
}
fn default_log_level() -> String {
    "info".to_string()
}
fn deserialize_port_u16<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u16, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    Ok(val
        .as_ref()
        .and_then(value_to_u64_lossy)
        .and_then(|v| u16::try_from(v).ok())
        .unwrap_or(0))
}
fn deserialize_mixed_port<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u16, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    match val {
        None | Some(serde_yaml_ng::Value::Null) => Ok(default_mixed_port()),
        Some(ref v) => Ok(value_to_u64_lossy(v)
            .and_then(|n| u16::try_from(n).ok())
            .unwrap_or_else(default_mixed_port)),
    }
}
fn deserialize_log_level<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_log_level))
}

impl Default for ControledMihomoConfig {
    fn default() -> Self {
        Self {
            mixed_port: default_mixed_port(),
            socks_port: 0,
            port: 0,
            redir_port: 0,
            tproxy_port: 0,
            allow_lan: false,
            ipv6: false,
            mode: OutboundMode::Rule,
            log_level: default_log_level(),
            external_controller: None,
            secret: None,
            unified_delay: true,
            tcp_concurrent: true,
            tun: TunConfig::default(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionUserInfo {
    #[serde(default, deserialize_with = "deserialize_tolerant_u64")]
    pub upload: u64,
    #[serde(default, deserialize_with = "deserialize_tolerant_u64")]
    pub download: u64,
    #[serde(default, deserialize_with = "deserialize_tolerant_u64")]
    pub total: u64,
    #[serde(default, deserialize_with = "deserialize_tolerant_opt_u64")]
    pub expire: Option<u64>,
}

impl SubscriptionUserInfo {
    /// Parses standard Clash `subscription-userinfo` HTTP header:
    /// `upload=1234; download=5678; total=107374182400; expire=1799999999`
    pub fn parse_header(header_val: &str) -> Option<Self> {
        let mut info = Self::default();
        let mut matched_any = false;
        for segment in header_val.split(';') {
            let trimmed = segment.trim();
            if let Some((k, v)) = trimmed.split_once('=') {
                let key = k.trim().to_ascii_lowercase();
                let val_str = v.trim();
                match key.as_str() {
                    "upload" => {
                        if let Ok(n) = val_str.parse::<u64>() {
                            info.upload = n;
                            matched_any = true;
                        }
                    }
                    "download" => {
                        if let Ok(n) = val_str.parse::<u64>() {
                            info.download = n;
                            matched_any = true;
                        }
                    }
                    "total" => {
                        if let Ok(n) = val_str.parse::<u64>() {
                            info.total = n;
                            matched_any = true;
                        }
                    }
                    "expire" => {
                        if let Ok(n) = val_str.parse::<u64>() {
                            if n > 0 {
                                info.expire = Some(n);
                            }
                            matched_any = true;
                        }
                    }
                    _ => {}
                }
            }
        }
        matched_any.then_some(info)
    }
}

/// Upstream Clash Party supports either numeric minutes (`60`) or a 5-field Cron expression (`"0 */6 * * *"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ProfileInterval {
    Minutes(u64),
    Cron(String),
}

fn deserialize_opt_profile_interval<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ProfileInterval>, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    match val {
        None | Some(serde_yaml_ng::Value::Null) => Ok(None),
        Some(serde_yaml_ng::Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else if let Ok(mins) = trimmed.parse::<u64>() {
                Ok(Some(ProfileInterval::Minutes(mins)))
            } else if let Ok(f) = trimmed.parse::<f64>() {
                if f.is_finite() && f > 0.0 {
                    Ok(Some(ProfileInterval::Minutes((f.ceil() as u64).max(1))))
                } else {
                    Ok(Some(ProfileInterval::Minutes(0)))
                }
            } else {
                Ok(Some(ProfileInterval::Cron(s)))
            }
        }
        Some(serde_yaml_ng::Value::Number(ref n)) => {
            if let Some(u) = n.as_u64() {
                Ok(Some(ProfileInterval::Minutes(u)))
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f > 0.0 {
                    Ok(Some(ProfileInterval::Minutes((f.ceil() as u64).max(1))))
                } else {
                    Ok(None)
                }
            } else {
                Ok(None)
            }
        }
        Some(ref v) => Ok(value_to_u64_lossy(v).map(ProfileInterval::Minutes)),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileItem {
    #[serde(deserialize_with = "deserialize_flexible_id")]
    pub id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub name: String,
    #[serde(
        rename = "type",
        default = "default_profile_type",
        deserialize_with = "deserialize_profile_type"
    )]
    pub profile_type: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_opt_profile_interval"
    )]
    pub interval: Option<ProfileInterval>,
    #[serde(default, deserialize_with = "deserialize_tolerant_opt_u64")]
    pub updated: Option<u64>,
    #[serde(default, skip_serializing)]
    pub extra_info: Option<SubscriptionUserInfo>,
    #[serde(rename = "extra", skip_serializing_if = "Option::is_none", default)]
    pub sub_info: Option<SubscriptionUserInfo>,
    #[serde(
        rename = "override",
        default,
        deserialize_with = "deserialize_flexible_id_vec"
    )]
    pub overrides: Vec<String>,
    #[serde(flatten)]
    pub unknown: BTreeMap<String, serde_yaml_ng::Value>,
}

fn default_profile_type() -> String {
    "remote".to_string()
}

fn deserialize_profile_type<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_profile_type))
}

impl ProfileItem {
    pub fn effective_sub_info(&self) -> Option<&SubscriptionUserInfo> {
        self.sub_info.as_ref().or(self.extra_info.as_ref())
    }

    /// Reads upstream Electron `autoUpdate` flag from preserved YAML fields (`false` when absent).
    pub fn auto_update_enabled(&self) -> bool {
        match self.unknown.get("autoUpdate") {
            Some(serde_yaml_ng::Value::Bool(b)) => *b,
            Some(serde_yaml_ng::Value::String(s)) => s.trim().eq_ignore_ascii_case("true"),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileConfig {
    #[serde(default, deserialize_with = "deserialize_opt_flexible_id")]
    pub current: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub items: Vec<ProfileItem>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverrideItem {
    #[serde(deserialize_with = "deserialize_flexible_id")]
    pub id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub name: String,
    #[serde(
        default = "default_override_ext",
        deserialize_with = "deserialize_override_ext"
    )]
    pub ext: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub global: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

fn default_override_ext() -> String {
    "yaml".to_string()
}

fn deserialize_override_ext<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_override_ext))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverrideConfig {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub items: Vec<OverrideItem>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowSavedState {
    #[serde(default = "default_win_width")]
    pub width: u32,
    #[serde(default = "default_win_height")]
    pub height: u32,
    #[serde(default)]
    pub x: Option<i32>,
    #[serde(default)]
    pub y: Option<i32>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub is_maximized: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

const fn default_win_width() -> u32 {
    1080
}
const fn default_win_height() -> u32 {
    740
}

impl Default for WindowSavedState {
    fn default() -> Self {
        Self {
            width: default_win_width(),
            height: default_win_height(),
            x: None,
            y: None,
            is_maximized: false,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProxyNodeView {
    pub name: String,
    pub proxy_type: String,
    pub alive: bool,
    pub delay_ms: Option<u32>,
    pub udp: bool,
    pub smart_weight: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProxyGroupView {
    pub name: String,
    pub group_type: String,
    pub now: String,
    pub all: Vec<ProxyNodeView>,
    pub hidden: bool,
    pub testing: bool,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct TrafficSample {
    pub up: u64,
    pub down: u64,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct MemorySample {
    pub inuse: u64,
    pub oslimit: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionMetadata {
    #[serde(default)]
    pub network: String,
    #[serde(rename = "type", default)]
    pub conn_type: String,
    #[serde(default)]
    pub source_ip: String,
    #[serde(default)]
    pub destination_ip: String,
    #[serde(default)]
    pub source_port: String,
    #[serde(default)]
    pub destination_port: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub process: String,
    #[serde(default)]
    pub process_path: String,
}

impl ConnectionMetadata {
    pub fn display_target(&self) -> String {
        let host_part = if !self.host.is_empty() {
            self.host.as_str()
        } else {
            self.destination_ip.as_str()
        };
        if self.destination_port.is_empty() {
            host_part.to_string()
        } else {
            format!("{host_part}:{}", self.destination_port)
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionItem {
    pub id: String,
    #[serde(default)]
    pub metadata: ConnectionMetadata,
    #[serde(default)]
    pub upload: u64,
    #[serde(default)]
    pub download: u64,
    #[serde(default)]
    pub start: String,
    #[serde(default)]
    pub chains: Vec<String>,
    #[serde(default)]
    pub rule: String,
    #[serde(default)]
    pub rule_payload: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionSnapshot {
    #[serde(default)]
    pub download_total: u64,
    #[serde(default)]
    pub upload_total: u64,
    #[serde(default)]
    pub connections: Vec<ConnectionItem>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RuleItem {
    #[serde(rename = "type", default)]
    pub rule_type: String,
    #[serde(default)]
    pub payload: String,
    #[serde(default)]
    pub proxy: String,
    #[serde(default)]
    pub size: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
pub enum LogLevel {
    Debug,
    #[default]
    Info,
    Warning,
    Error,
}

impl LogLevel {
    pub fn from_mihomo_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "debug" => Self::Debug,
            "warn" | "warning" => Self::Warning,
            "err" | "error" | "silent" => Self::Error,
            _ => Self::Info,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub time: String,
    pub level: LogLevel,
    pub payload: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToastLevel {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToastMessage {
    pub id: u64,
    pub level: ToastLevel,
    pub text: String,
    pub created_unix_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ResourceMetrics {
    /// Current GUI process resident memory (WorkingSet / RSS) in bytes.
    pub gui_rss_bytes: u64,
    /// Mihomo core reported in-use memory in bytes.
    pub core_inuse_bytes: u64,
    /// Cold startup duration from `main()` entry to UI/tray ready in milliseconds.
    pub startup_ms: u64,
    /// Whether this binary is running in portable mode (`<exe_dir>/PORTABLE`).
    pub is_portable: bool,
    /// Whether the current process has administrative / root privileges for TUN.
    pub is_elevated: bool,
    /// Active IPC endpoint (`\\.\pipe\...`, `/tmp/...sock`, or `http://127.0.0.1:port`).
    pub ipc_endpoint: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum NavPage {
    #[default]
    Proxies,
    Profiles,
    Connections,
    Rules,
    TrafficLogs,
    Settings,
}

/// Commands dispatched asynchronously from the Native GUI / Tray / Command Palette to `cp-core`.
#[derive(Debug, Clone)]
pub enum CoreCommand {
    RefreshAll,
    RestartCore,
    SetOutboundMode(OutboundMode),
    SelectProxy {
        group: String,
        proxy: String,
    },
    UnfixProxy {
        group: String,
    },
    TestGroupDelay {
        group: String,
    },
    AutoSelectBestInGroup {
        group: String,
    },
    TestSingleProxyDelay {
        group: String,
        proxy: String,
    },
    ToggleSystemProxy(bool),
    ToggleTun(bool),
    RequestAdminRestart,
    SwitchCoreVariant(CoreVariant),
    FlushSmartCache,
    AddRemoteProfile {
        name: String,
        url: String,
    },
    ImportLocalProfile {
        name: String,
        source_path: PathBuf,
    },
    ActivateProfile {
        id: String,
    },
    UpdateProfile {
        id: String,
    },
    UpdateAllProfiles,
    DeleteProfile {
        id: String,
    },
    LoadProfileRawYaml {
        id: String,
    },
    SaveProfileRawYaml {
        id: String,
        yaml_content: String,
    },
    AddQuickRule {
        rule_type: String,
        payload: String,
        target: String,
    },
    CloseConnection(String),
    CloseAllConnections,
    UpdatePorts {
        mixed_port: u16,
        socks_port: u16,
        http_port: u16,
        allow_lan: bool,
    },
    UpdateAppPreferences {
        theme: ThemeMode,
        language: AppLanguage,
        show_floating_window: bool,
        release_window_on_close: bool,
        hide_unavailable_proxies: bool,
        enable_smart_override: bool,
        smart_use_light_gbm: bool,
        smart_collect_data: bool,
        smart_strategy: SmartCoreStrategy,
        delay_test_url: String,
        delay_test_timeout: u32,
        delay_test_concurrency: usize,
    },
    ClearLogs,
    DismissToast(u64),
    OpenDataDir,
    Shutdown,
}

/// Shared immutable-snapshot state read by `cp-ui` at 60 FPS without blocking on network/disk I/O.
#[derive(Debug, Clone)]
pub struct UiSnapshot {
    pub display_version: String,
    pub upstream_version: String,
    pub core_version: String,
    pub core_running: bool,
    pub data_dir: PathBuf,
    pub app_config: AppConfig,
    pub mihomo_config: ControledMihomoConfig,
    pub profiles: ProfileConfig,
    pub overrides: OverrideConfig,
    pub groups: Vec<ProxyGroupView>,
    pub connections: ConnectionSnapshot,
    pub rules: Vec<RuleItem>,
    pub traffic_current: TrafficSample,
    pub traffic_history: VecDeque<TrafficSample>,
    pub logs: VecDeque<LogEntry>,
    pub metrics: ResourceMetrics,
    pub editing_profile_id: Option<String>,
    pub editing_profile_yaml: String,
    pub editing_profile_revision: u64,
    pub editing_profile_loading: bool,
    pub editing_profile_saving: bool,
    pub toasts: Vec<ToastMessage>,
    pub show_window_requested: bool,
    pub open_command_palette_requested: bool,
    pub quit_requested: bool,
}

impl Default for UiSnapshot {
    fn default() -> Self {
        Self {
            display_version: "2.0.5.1".to_string(),
            upstream_version: "2.0.5".to_string(),
            core_version: String::new(),
            core_running: false,
            data_dir: PathBuf::new(),
            app_config: AppConfig::default(),
            mihomo_config: ControledMihomoConfig::default(),
            profiles: ProfileConfig::default(),
            overrides: OverrideConfig::default(),
            groups: Vec::new(),
            connections: ConnectionSnapshot::default(),
            rules: Vec::new(),
            traffic_current: TrafficSample::default(),
            traffic_history: VecDeque::with_capacity(64),
            logs: VecDeque::with_capacity(512),
            metrics: ResourceMetrics::default(),
            editing_profile_id: None,
            editing_profile_yaml: String::new(),
            editing_profile_revision: 0,
            editing_profile_loading: false,
            editing_profile_saving: false,
            toasts: Vec::new(),
            show_window_requested: false,
            open_command_palette_requested: false,
            quit_requested: false,
        }
    }
}

/// Human-readable byte formatter (`1.25 MB`, `842 KB`, `512 B`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;

    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Human-readable throughput formatter (`12.4 MB/s`, `0 B/s`).
pub fn format_speed(bytes_per_sec: u64) -> String {
    format!("{}/s", format_bytes(bytes_per_sec))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_part_version_ordering_and_mappings() {
        let v1 = FourPartVersion::from_str("2.0.5.1").expect("parse 2.0.5.1");
        let v2 = FourPartVersion::from_str("v2.0.5.2").expect("parse v2.0.5.2");
        let v_plus = FourPartVersion::from_str("2.0.5+1").expect("parse 2.0.5+1");
        let v_next = FourPartVersion::from_str("2.0.6.1").expect("parse 2.0.6.1");

        assert_eq!(v1, v_plus);
        assert!(v1 < v2);
        assert!(v2 < v_next);
        assert_eq!(v1.upstream_base(), "2.0.5");
        assert_eq!(v1.cargo_semver(), "2.0.5+1");
        assert_eq!(v1.git_tag(), "v2.0.5.1");
        assert_eq!(v1.windows_pe_u64(), (2 << 48) | (5 << 16) | 1);

        assert!(FourPartVersion::from_str("2.0.5").is_err());
        assert!(FourPartVersion::from_str("2.0.5.0").is_err());
    }

    #[test]
    fn four_part_version_reconciles_upstream_upgrades_and_patch_bumps() {
        let current = FourPartVersion::new(2, 0, 5, 2);
        let same_no_bump = current
            .reconcile_with_upstream("2.0.5", false)
            .expect("same base");
        assert_eq!(same_no_bump.to_string(), "2.0.5.2");

        let same_bumped = current
            .reconcile_with_upstream("2.0.5", true)
            .expect("bump patch");
        assert_eq!(same_bumped.to_string(), "2.0.5.3");

        let upgraded = current
            .reconcile_with_upstream("2.0.6", true)
            .expect("upstream upgrade resets to .1");
        assert_eq!(upgraded.to_string(), "2.0.6.1");
    }

    #[test]
    fn lossless_app_config_yaml_preserves_unknown_electron_fields() {
        let raw_yaml = r#"
core: mihomo-smart
enableSmartOverride: true
silentStart: true
mcpEnabled: true
customTrayIcon: "C:/icons/my.ico"
networkInfoCardOrder:
  - ip
  - dns
"#;
        let mut cfg: AppConfig = serde_yaml_ng::from_str(raw_yaml).expect("deserialize config");
        assert_eq!(cfg.core, CoreVariant::MihomoSmart);
        assert!(cfg.enable_smart_override);
        assert!(cfg.silent_start);
        assert!(cfg.extra.contains_key("mcpEnabled"));
        assert!(cfg.extra.contains_key("customTrayIcon"));

        cfg.sider_width = 240.0;
        let dumped = serde_yaml_ng::to_string(&cfg).expect("serialize config");
        let reparsed: serde_yaml_ng::Value = serde_yaml_ng::from_str(&dumped).expect("reparse");
        assert_eq!(reparsed["mcpEnabled"], serde_yaml_ng::Value::Bool(true));
        assert_eq!(
            reparsed["customTrayIcon"],
            serde_yaml_ng::Value::String("C:/icons/my.ico".to_string())
        );
    }

    #[test]
    fn parses_subscription_userinfo_header() {
        let header = "upload=1048576; download=2097152; total=10737418240; expire=1893456000";
        let info = SubscriptionUserInfo::parse_header(header).expect("valid header");
        assert_eq!(info.upload, 1_048_576);
        assert_eq!(info.download, 2_097_152);
        assert_eq!(info.total, 10_737_418_240);
        assert_eq!(info.expire, Some(1_893_456_000));
        assert!(SubscriptionUserInfo::parse_header("invalid-header").is_none());
    }

    #[test]
    fn tolerates_upstream_electron_yaml_edge_cases_without_data_loss() {
        let app_yaml = r#"
core: mihomo-specific
smartCoreUseLightGBM: false
language: zh-TW
appTheme: null
sysProxy:
  enable: null
  mode: null
  bypass: null
webdavUrl: "https://dav.example.com/clash"
"#;
        let app_cfg: AppConfig = serde_yaml_ng::from_str(app_yaml).expect("tolerant app config");
        assert_eq!(app_cfg.core, CoreVariant::MihomoSpecific);
        assert!(!app_cfg.smart_core_use_light_gbm);
        assert!(!app_cfg.extra.contains_key("smartCoreUseLightGBM"));
        let dumped_app = serde_yaml_ng::to_string(&app_cfg).expect("serialize app config");
        assert!(
            dumped_app.contains("smartCoreUseLightGBM: false"),
            "must serialize exact upstream smartCoreUseLightGBM casing: {dumped_app}"
        );
        assert_eq!(app_cfg.language, AppLanguage::ZhCn);
        assert_eq!(app_cfg.app_theme, ThemeMode::System);
        assert_eq!(app_cfg.sys_proxy.mode, "manual");
        assert!(app_cfg.sys_proxy.bypass.is_empty());
        assert!(app_cfg.extra.contains_key("webdavUrl"));

        let profile_yaml = r#"
current: 19012345678
items:
  - id: 19012345678
    name: "Cron & NaN Sub"
    type: remote
    url: "https://sub.example.com/api"
    interval: "0 */6 * * *"
    updated: 1734350000000
    override:
      - 19000000001
      - "abc_override"
    extra:
      upload: 1024.5
      download: -5
      total: 999999999
      expire: .nan
"#;
        let prof_cfg: ProfileConfig =
            serde_yaml_ng::from_str(profile_yaml).expect("tolerant profile config");
        assert_eq!(prof_cfg.current.as_deref(), Some("19012345678"));
        assert_eq!(prof_cfg.items.len(), 1);
        let item = &prof_cfg.items[0];
        assert_eq!(item.id, "19012345678");
        assert_eq!(
            item.interval,
            Some(ProfileInterval::Cron("0 */6 * * *".to_string()))
        );
        assert_eq!(item.overrides, vec!["19000000001", "abc_override"]);
        let sub = item.sub_info.as_ref().expect("sub info");
        assert_eq!(sub.upload, 1024);
        assert_eq!(sub.download, 0);
        assert_eq!(sub.expire, None);

        let serialized = serde_yaml_ng::to_string(&prof_cfg).expect("serialize profile");
        assert!(
            !serialized.contains("extraInfo"),
            "must not emit extraInfo key into profile.yaml"
        );
    }
}
