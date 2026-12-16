use anyhow::{Context, Result};
use bytes::Bytes;
use cp_types::{
    ConnectionItem, ConnectionMetadata, ConnectionSnapshot, LogEntry, LogLevel, MemorySample,
    OutboundMode, ProxyGroupView, ProxyNodeView, RuleItem, TrafficSample, UiSnapshot,
};
use futures_util::StreamExt;
use http::{HeaderValue, Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use parking_lot::RwLock;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{watch, Semaphore};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

pub const MAX_TRAFFIC_HISTORY_POINTS: usize = 60;
pub const MAX_LOG_RING_ENTRIES: usize = 500;

/// Transport endpoint supporting Windows Named Pipe, Unix Domain Socket, and cross-platform HTTP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcEndpoint {
    #[cfg(windows)]
    NamedPipe(String),
    #[cfg(unix)]
    UnixSocket(std::path::PathBuf),
    Http {
        base_url: String,
        secret: Option<String>,
    },
}

/// Normalizes a Mihomo `external-controller` value (such as `":9090"`, `"0.0.0.0:9090"`, `"127.0.0.1:9090"`,
/// or `"http://127.0.0.1:9090/"`) into a dialable `http://host:port` base URL.
pub fn normalize_http_controller_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }

    let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if let Some(port_str) = trimmed.strip_prefix(':') {
        let port: u16 = port_str.parse().ok()?;
        if port == 0 {
            return None;
        }
        format!("http://127.0.0.1:{port}")
    } else {
        format!("http://{trimmed}")
    };

    let mut parsed = url::Url::parse(&with_scheme).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?;
    if host == "0.0.0.0" || host == "::" || host == "[::]" {
        let _ = parsed.set_host(Some("127.0.0.1"));
    }
    let port = parsed.port_or_known_default()?;
    let final_host = parsed.host_str()?;
    let host_fmt = if final_host.contains(':') && !final_host.starts_with('[') {
        format!("[{final_host}]")
    } else {
        final_host.to_string()
    };
    Some(format!("{}://{}:{}", parsed.scheme(), host_fmt, port))
}

/// Percent-encodes a single URL path segment, escaping `.` as `%2E` and `..` as `%2E%2E`
/// to prevent HTTP dot-segment normalization on `/proxies/{name}` and `/connections/{id}`.
pub fn encode_path_segment(s: &str) -> String {
    match s {
        "." => "%2E".to_string(),
        ".." => "%2E%2E".to_string(),
        _ => urlencoding::encode(s).into_owned(),
    }
}

/// Builds the URL-encoded REST path for single-proxy latency testing.
pub fn build_proxy_delay_path(proxy_name: &str, test_url: &str, timeout_ms: u32) -> String {
    let encoded_proxy = encode_path_segment(proxy_name);
    let encoded_url = urlencoding::encode(test_url);
    let safe_timeout = timeout_ms.max(500);
    format!("/proxies/{encoded_proxy}/delay?url={encoded_url}&timeout={safe_timeout}")
}

impl IpcEndpoint {
    /// Parses a raw IPC specifier (Named Pipe path, Unix socket path, or `external-controller` host:port).
    pub fn parse(raw: &str, secret: Option<String>) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }

        #[cfg(windows)]
        if trimmed.starts_with(r"\\.\pipe\") {
            return Some(Self::NamedPipe(trimmed.to_string()));
        }

        #[cfg(unix)]
        if trimmed.starts_with('/') || trimmed.ends_with(".sock") {
            return Some(Self::UnixSocket(std::path::PathBuf::from(trimmed)));
        }

        normalize_http_controller_url(trimmed).map(|base_url| Self::Http {
            base_url,
            secret: secret.filter(|s| !s.trim().is_empty()),
        })
    }

    pub fn display_name(&self) -> String {
        match self {
            #[cfg(windows)]
            Self::NamedPipe(p) => p.clone(),
            #[cfg(unix)]
            Self::UnixSocket(p) => p.to_string_lossy().into_owned(),
            Self::Http { base_url, .. } => base_url.clone(),
        }
    }

    pub fn secret(&self) -> Option<&str> {
        match self {
            Self::Http { secret, .. } => secret.as_deref(),
            #[cfg(windows)]
            Self::NamedPipe(_) => None,
            #[cfg(unix)]
            Self::UnixSocket(_) => None,
        }
    }
}

#[cfg(windows)]
async fn open_named_pipe_with_retry(
    pipe_path: &str,
) -> Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    use tokio::net::windows::named_pipe::ClientOptions;

    const ERROR_PIPE_BUSY: i32 = 231;
    let mut attempts = 0u32;
    loop {
        match ClientOptions::new().open(pipe_path) {
            Ok(client) => return Ok(client),
            Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY) && attempts < 20 => {
                attempts += 1;
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("打开 Windows Named Pipe {pipe_path} 失败"));
            }
        }
    }
}

async fn hyper_http1_exchange<S>(
    stream: S,
    method: Method,
    path_and_query: &str,
    secret: Option<&str>,
    body_bytes: Option<Bytes>,
) -> Result<(StatusCode, Bytes)>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
        .await
        .context("IPC HTTP/1.1 握手失败")?;

    let conn_handle = tokio::spawn(async move {
        let _ = conn.await;
    });

    let payload = body_bytes.unwrap_or_default();
    let has_body = !payload.is_empty();

    let mut builder = Request::builder()
        .method(method)
        .uri(path_and_query)
        .header(http::header::HOST, "localhost")
        .header(http::header::CONNECTION, "close");

    if let Some(sec) = secret.filter(|s| !s.is_empty()) {
        builder = builder.header(http::header::AUTHORIZATION, format!("Bearer {sec}"));
    }
    if has_body {
        builder = builder
            .header(http::header::CONTENT_TYPE, "application/json")
            .header(http::header::CONTENT_LENGTH, payload.len());
    }

    let req = builder
        .body(Full::new(payload))
        .context("构造 IPC HTTP 请求失败")?;

    let send_res = sender.send_request(req).await;
    let resp = match send_res {
        Ok(r) => r,
        Err(err) => {
            conn_handle.abort();
            return Err(err).context("发送 IPC HTTP 请求失败");
        }
    };

    let status = resp.status();
    let collected = resp
        .into_body()
        .collect()
        .await
        .context("读取 IPC HTTP 响应数据失败")?
        .to_bytes();
    conn_handle.abort();
    Ok((status, collected))
}

#[derive(Debug, Clone)]
pub struct MihomoClient {
    endpoint: IpcEndpoint,
    http_client: reqwest::Client,
}

impl MihomoClient {
    pub fn new(endpoint: IpcEndpoint) -> Self {
        let http_client = reqwest::Client::builder()
            .no_proxy()
            .pool_idle_timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            endpoint,
            http_client,
        }
    }

    pub fn endpoint(&self) -> &IpcEndpoint {
        &self.endpoint
    }

    async fn request_bytes(
        &self,
        method: Method,
        path_and_query: &str,
        json_body: Option<&Value>,
        timeout: Duration,
    ) -> Result<Bytes> {
        let body_bytes = match json_body {
            Some(val) => Some(Bytes::from(
                serde_json::to_vec(val).context("序列化请求 JSON 失败")?,
            )),
            None => None,
        };

        let fut = async {
            match &self.endpoint {
                #[cfg(windows)]
                IpcEndpoint::NamedPipe(pipe_path) => {
                    let pipe = open_named_pipe_with_retry(pipe_path).await?;
                    hyper_http1_exchange(pipe, method.clone(), path_and_query, None, body_bytes)
                        .await
                }

                #[cfg(unix)]
                IpcEndpoint::UnixSocket(sock_path) => {
                    let stream = tokio::net::UnixStream::connect(sock_path)
                        .await
                        .with_context(|| {
                            format!("连接 Unix Socket {} 失败", sock_path.display())
                        })?;
                    hyper_http1_exchange(stream, method.clone(), path_and_query, None, body_bytes)
                        .await
                }

                IpcEndpoint::Http { base_url, secret } => {
                    let url = format!("{}{}", base_url.trim_end_matches('/'), path_and_query);
                    let mut req = self.http_client.request(method.clone(), &url);
                    if let Some(sec) = secret.as_deref().filter(|s| !s.is_empty()) {
                        req = req.bearer_auth(sec);
                    }
                    if let Some(raw_body) = body_bytes {
                        req = req
                            .header(reqwest::header::CONTENT_TYPE, "application/json")
                            .body(raw_body);
                    }
                    let resp = req
                        .send()
                        .await
                        .with_context(|| format!("请求 Mihomo HTTP 接口 {url} 失败"))?;
                    let status = resp.status();
                    let data = resp
                        .bytes()
                        .await
                        .context("读取 Mihomo HTTP 响应内容失败")?;
                    Ok((status, data))
                }
            }
        };

        let (status, bytes) = tokio::time::timeout(timeout, fut)
            .await
            .with_context(|| format!("Mihomo 接口调用超时 ({method} {path_and_query})"))??;

        if !status.is_success() {
            let detail = serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_else(|| String::from_utf8_lossy(&bytes).trim().to_string());
            anyhow::bail!("Mihomo API {method} {path_and_query} 返回错误 ({status}): {detail}");
        }

        Ok(bytes)
    }

    pub async fn get_version(&self) -> Result<String> {
        let bytes = self
            .request_bytes(Method::GET, "/version", None, Duration::from_secs(3))
            .await?;
        let val: Value = serde_json::from_slice(&bytes).context("解析 /version 响应失败")?;
        let ver = val
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        Ok(ver.to_string())
    }

    pub async fn get_configs(&self) -> Result<Value> {
        let bytes = self
            .request_bytes(Method::GET, "/configs", None, Duration::from_secs(5))
            .await?;
        serde_json::from_slice(&bytes).context("解析 /configs 响应失败")
    }

    pub async fn patch_configs(&self, patch: &Value) -> Result<()> {
        self.request_bytes(
            Method::PATCH,
            "/configs",
            Some(patch),
            Duration::from_secs(10),
        )
        .await?;
        Ok(())
    }

    pub async fn reload_configs(&self, force: bool, config_path: &Path) -> Result<()> {
        let query = if force {
            "/configs?force=true"
        } else {
            "/configs?force=false"
        };
        let payload = serde_json::json!({
            "path": config_path.to_string_lossy(),
        });
        self.request_bytes(Method::PUT, query, Some(&payload), Duration::from_secs(20))
            .await?;
        Ok(())
    }

    pub async fn get_proxies(&self) -> Result<Vec<ProxyGroupView>> {
        self.get_proxies_with_context(OutboundMode::Rule, &[]).await
    }

    pub async fn get_proxies_with_context(
        &self,
        mode: OutboundMode,
        ordered_group_names: &[String],
    ) -> Result<Vec<ProxyGroupView>> {
        if mode == OutboundMode::Direct {
            return Ok(Vec::new());
        }

        let bytes = self
            .request_bytes(Method::GET, "/proxies", None, Duration::from_secs(8))
            .await?;
        let parsed: RawProxiesEnvelope =
            serde_json::from_slice(&bytes).context("解析 /proxies JSON 失败")?;

        let mut all_entries = parsed.proxies;

        // Check whether any group references provider nodes absent from top-level `/proxies`
        let missing_any = all_entries.values().any(|entry| {
            entry
                .all
                .as_ref()
                .is_some_and(|children| children.iter().any(|c| !all_entries.contains_key(c)))
        });

        if missing_any {
            if let Ok(prov_bytes) = self
                .request_bytes(
                    Method::GET,
                    "/providers/proxies",
                    None,
                    Duration::from_secs(5),
                )
                .await
            {
                if let Ok(prov_env) = serde_json::from_slice::<RawProvidersEnvelope>(&prov_bytes) {
                    for provider in prov_env.providers.into_values() {
                        for node in provider.proxies {
                            if !node.name.is_empty() {
                                all_entries.entry(node.name.clone()).or_insert(node);
                            }
                        }
                    }
                }
            }
        }

        parse_proxy_groups_from_map(&all_entries, mode, ordered_group_names, Some(self)).await
    }

    pub async fn get_smart_group_weights(&self, group: &str) -> Result<HashMap<String, f64>> {
        let encoded = encode_path_segment(group);
        let path = format!("/group/{encoded}/weights");
        let bytes = self
            .request_bytes(Method::GET, &path, None, Duration::from_secs(3))
            .await?;
        serde_json::from_slice(&bytes).context("解析 Smart 权重失败")
    }

    pub async fn select_proxy(&self, group: &str, proxy: &str) -> Result<()> {
        let encoded = encode_path_segment(group);
        let path = format!("/proxies/{encoded}");
        let body = serde_json::json!({ "name": proxy });
        self.request_bytes(Method::PUT, &path, Some(&body), Duration::from_secs(5))
            .await?;
        Ok(())
    }

    pub async fn unfix_proxy(&self, group: &str) -> Result<()> {
        let encoded = encode_path_segment(group);
        let path = format!("/proxies/{encoded}");
        self.request_bytes(Method::DELETE, &path, None, Duration::from_secs(5))
            .await?;
        Ok(())
    }

    pub async fn test_proxy_delay(
        &self,
        proxy: &str,
        test_url: &str,
        timeout_ms: u32,
    ) -> Result<u32> {
        let effective_url = if test_url.trim().is_empty() {
            "https://www.gstatic.com/generate_204"
        } else {
            test_url.trim()
        };
        let safe_timeout = timeout_ms.clamp(500, 30_000);
        let path = build_proxy_delay_path(proxy, effective_url, safe_timeout);
        let req_timeout = Duration::from_millis(u64::from(safe_timeout) + 3_000);

        let bytes = self
            .request_bytes(Method::GET, &path, None, req_timeout)
            .await?;
        let val: Value = serde_json::from_slice(&bytes).context("解析测速结果失败")?;
        let delay = val.get("delay").and_then(Value::as_u64).unwrap_or(0) as u32;
        if delay == 0 {
            anyhow::bail!("节点 '{proxy}' 测速超时或不可用");
        }
        Ok(delay)
    }

    /// Concurrently tests delays for a list of proxy nodes bounded by a `tokio::sync::Semaphore`.
    pub async fn test_group_delays_concurrent(
        &self,
        proxies: Vec<String>,
        test_url: &str,
        timeout_ms: u32,
        concurrency: usize,
    ) -> BTreeMap<String, Option<u32>> {
        let limit = concurrency.clamp(1, 64);
        let sem = Arc::new(Semaphore::new(limit));
        let url_owned = test_url.to_string();
        let mut handles = Vec::with_capacity(proxies.len());

        let mut seen = HashSet::new();
        for proxy_name in proxies {
            if !seen.insert(proxy_name.clone()) {
                continue;
            }
            let client = self.clone();
            let sem_clone = Arc::clone(&sem);
            let url_clone = url_owned.clone();
            handles.push(tokio::spawn(async move {
                let _permit = sem_clone.acquire_owned().await.ok();
                let res = client
                    .test_proxy_delay(&proxy_name, &url_clone, timeout_ms)
                    .await
                    .ok();
                (proxy_name, res)
            }));
        }

        let mut results = BTreeMap::new();
        for handle in handles {
            if let Ok((name, delay_opt)) = handle.await {
                results.insert(name, delay_opt);
            }
        }
        results
    }

    pub async fn get_rules(&self) -> Result<Vec<RuleItem>> {
        let bytes = self
            .request_bytes(Method::GET, "/rules", None, Duration::from_secs(10))
            .await?;
        let env: RawRulesEnvelope =
            serde_json::from_slice(&bytes).context("解析 /rules JSON 失败")?;
        Ok(env.rules.unwrap_or_default())
    }

    pub async fn get_connections(&self) -> Result<ConnectionSnapshot> {
        let bytes = self
            .request_bytes(Method::GET, "/connections", None, Duration::from_secs(6))
            .await?;
        parse_connection_snapshot_bytes(&bytes)
    }

    pub async fn close_connection(&self, id: &str) -> Result<()> {
        let encoded = encode_path_segment(id);
        let path = format!("/connections/{encoded}");
        self.request_bytes(Method::DELETE, &path, None, Duration::from_secs(5))
            .await?;
        Ok(())
    }

    pub async fn close_all_connections(&self) -> Result<()> {
        self.request_bytes(Method::DELETE, "/connections", None, Duration::from_secs(8))
            .await?;
        Ok(())
    }

    pub async fn flush_smart_cache(&self) -> Result<()> {
        self.request_bytes(
            Method::POST,
            "/cache/smart/flush",
            None,
            Duration::from_secs(8),
        )
        .await?;
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
struct RawProxyEntry {
    #[serde(default)]
    name: String,
    #[serde(rename = "type", default)]
    proxy_type: String,
    #[serde(default = "default_alive")]
    alive: bool,
    #[serde(default)]
    udp: bool,
    #[serde(default)]
    now: String,
    #[serde(default)]
    all: Option<Vec<String>>,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    history: Vec<RawHistoryEntry>,
}

#[derive(Debug, Clone, Deserialize)]
struct RawHistoryEntry {
    #[serde(default)]
    delay: u32,
}

const fn default_alive() -> bool {
    true
}

impl RawProxyEntry {
    fn latest_delay(&self) -> Option<u32> {
        // Keep `RawHistoryItem` unused warning away by directly using `RawHistoryEntry`
        let d = self.history.last()?.delay;
        (d > 0).then_some(d)
    }
}

#[derive(Debug, Deserialize)]
struct RawProxiesEnvelope {
    #[serde(default)]
    proxies: HashMap<String, RawProxyEntry>,
}

#[derive(Debug, Deserialize)]
struct RawProviderItem {
    #[serde(default)]
    proxies: Vec<RawProxyEntry>,
}

#[derive(Debug, Deserialize)]
struct RawProvidersEnvelope {
    #[serde(default)]
    providers: HashMap<String, RawProviderItem>,
}

#[derive(Debug, Deserialize)]
struct RawRulesEnvelope {
    #[serde(default)]
    rules: Option<Vec<RuleItem>>,
}

async fn parse_proxy_groups_from_map(
    entries: &HashMap<String, RawProxyEntry>,
    mode: OutboundMode,
    ordered_group_names: &[String],
    client_for_weights: Option<&MihomoClient>,
) -> Result<Vec<ProxyGroupView>> {
    let mut group_keys = Vec::new();
    let mut seen = HashSet::new();

    for configured in ordered_group_names {
        if let Some(entry) = entries.get(configured) {
            if entry.all.is_some() && seen.insert(configured.clone()) {
                group_keys.push(configured.clone());
            }
        }
    }

    let mut extra_keys: Vec<String> = entries
        .iter()
        .filter(|(k, v)| v.all.is_some() && *k != "GLOBAL" && !seen.contains(*k))
        .map(|(k, _)| k.clone())
        .collect();
    extra_keys.sort();
    for k in extra_keys {
        seen.insert(k.clone());
        group_keys.push(k);
    }

    if entries.get("GLOBAL").is_some_and(|e| e.all.is_some()) && seen.insert("GLOBAL".to_string()) {
        if mode == OutboundMode::Global {
            group_keys.insert(0, "GLOBAL".to_string());
        } else {
            group_keys.push("GLOBAL".to_string());
        }
    } else if mode == OutboundMode::Global {
        if let Some(pos) = group_keys.iter().position(|k| k == "GLOBAL") {
            let g = group_keys.remove(pos);
            group_keys.insert(0, g);
        }
    }

    let mut groups = Vec::with_capacity(group_keys.len());
    for g_key in group_keys {
        let Some(g_entry) = entries.get(&g_key) else {
            continue;
        };
        let Some(children) = &g_entry.all else {
            continue;
        };

        let is_smart = g_entry.proxy_type.eq_ignore_ascii_case("smart");
        let weights = if is_smart {
            if let Some(cli) = client_for_weights {
                cli.get_smart_group_weights(&g_key).await.ok()
            } else {
                None
            }
        } else {
            None
        };

        let mut nodes = Vec::with_capacity(children.len());
        for child_name in children {
            if let Some(node_entry) = entries.get(child_name) {
                nodes.push(ProxyNodeView {
                    name: child_name.clone(),
                    proxy_type: node_entry.proxy_type.clone(),
                    alive: node_entry.alive,
                    delay_ms: node_entry.latest_delay(),
                    udp: node_entry.udp,
                    smart_weight: weights.as_ref().and_then(|w| w.get(child_name).copied()),
                });
            } else {
                nodes.push(ProxyNodeView {
                    name: child_name.clone(),
                    proxy_type: "Unknown".to_string(),
                    alive: true,
                    delay_ms: None,
                    udp: false,
                    smart_weight: None,
                });
            }
        }

        let group_name = if g_entry.name.is_empty() {
            g_key
        } else {
            g_entry.name.clone()
        };
        groups.push(ProxyGroupView {
            name: group_name,
            group_type: g_entry.proxy_type.clone(),
            now: g_entry.now.clone(),
            all: nodes,
            hidden: g_entry.hidden,
            testing: false,
        });
    }

    Ok(groups)
}

fn value_as_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// Safely parses Mihomo `/connections` JSON payload, handling `"connections": null` and numeric port fields.
pub fn parse_connection_snapshot_bytes(bytes: &[u8]) -> Result<ConnectionSnapshot> {
    let root: Value = serde_json::from_slice(bytes).context("解析 /connections JSON 失败")?;
    let download_total = root
        .get("downloadTotal")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let upload_total = root.get("uploadTotal").and_then(Value::as_u64).unwrap_or(0);

    let mut connections = Vec::new();
    if let Some(Value::Array(arr)) = root.get("connections") {
        connections.reserve(arr.len());
        for item in arr {
            let id = value_as_string(item.get("id"));
            if id.is_empty() {
                continue;
            }
            let meta_val = item.get("metadata");
            let metadata = ConnectionMetadata {
                network: value_as_string(meta_val.and_then(|m| m.get("network"))),
                conn_type: value_as_string(meta_val.and_then(|m| m.get("type"))),
                source_ip: value_as_string(meta_val.and_then(|m| m.get("sourceIP"))),
                destination_ip: value_as_string(meta_val.and_then(|m| m.get("destinationIP"))),
                source_port: value_as_string(meta_val.and_then(|m| m.get("sourcePort"))),
                destination_port: value_as_string(meta_val.and_then(|m| m.get("destinationPort"))),
                host: value_as_string(meta_val.and_then(|m| m.get("host"))),
                process: value_as_string(meta_val.and_then(|m| m.get("process"))),
                process_path: value_as_string(meta_val.and_then(|m| m.get("processPath"))),
            };
            let chains = item
                .get("chains")
                .and_then(Value::as_array)
                .map(|c| {
                    c.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();

            connections.push(ConnectionItem {
                id,
                metadata,
                upload: item.get("upload").and_then(Value::as_u64).unwrap_or(0),
                download: item.get("download").and_then(Value::as_u64).unwrap_or(0),
                start: value_as_string(item.get("start")),
                chains,
                rule: value_as_string(item.get("rule")),
                rule_payload: value_as_string(item.get("rulePayload")),
            });
        }
    }

    Ok(ConnectionSnapshot {
        download_total,
        upload_total,
        connections,
    })
}

fn build_ws_handshake_request(ws_uri: &str, secret: Option<&str>) -> Result<Request<()>> {
    let mut req = ws_uri
        .into_client_request()
        .context("构造 WebSocket 握手请求失败")?;
    if let Some(sec) = secret.filter(|s| !s.is_empty()) {
        if let Ok(hv) = HeaderValue::from_str(&format!("Bearer {sec}")) {
            req.headers_mut().insert(http::header::AUTHORIZATION, hv);
        }
    }
    Ok(req)
}

pub(crate) fn strip_ipv6_brackets(host: &str) -> &str {
    host.trim_matches(['[', ']'])
}

pub(crate) fn build_http_ws_uri(parsed: &url::Url, path_and_query: &str) -> String {
    let scheme = if parsed.scheme().eq_ignore_ascii_case("https") {
        "wss"
    } else {
        "ws"
    };
    let host = parsed.host_str().unwrap_or("127.0.0.1");
    match parsed.port() {
        Some(port) => format!("{scheme}://{host}:{port}{path_and_query}"),
        None => format!("{scheme}://{host}{path_and_query}"),
    }
}

#[allow(deprecated)]
pub(crate) fn shared_ws_tls_connector() -> &'static tokio_rustls::TlsConnector {
    static WS_TLS: std::sync::OnceLock<tokio_rustls::TlsConnector> = std::sync::OnceLock::new();
    WS_TLS.get_or_init(|| {
        let mut root_store = rustls::RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let client_cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("ring supports default TLS 1.2/1.3 protocol versions")
            .with_root_certificates(root_store)
            .with_no_client_auth();
        tokio_rustls::TlsConnector::from(Arc::new(client_cfg))
    })
}

async fn consume_ws_text_messages<S, F>(
    stream: S,
    ws_uri: &str,
    secret: Option<&str>,
    stop_rx: &mut watch::Receiver<bool>,
    mut on_text: F,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: FnMut(&str),
{
    let req = build_ws_handshake_request(ws_uri, secret)?;
    let (mut ws_stream, _) = tokio::time::timeout(
        Duration::from_secs(5),
        tokio_tungstenite::client_async(req, stream),
    )
    .await
    .context("WebSocket 握手超时")?
    .context("WebSocket 握手失败")?;

    loop {
        tokio::select! {
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() {
                    let _ = futures_util::SinkExt::close(&mut ws_stream).await;
                    return Ok(());
                }
            }
            msg_opt = ws_stream.next() => {
                match msg_opt {
                    Some(Ok(Message::Text(text))) => {
                        on_text(text.as_str());
                    }
                    Some(Ok(Message::Binary(bin))) => {
                        if let Ok(text) = std::str::from_utf8(&bin) {
                            on_text(text);
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => {
                        anyhow::bail!("WebSocket 流已关闭");
                    }
                    Some(Ok(_)) => {}
                    Some(Err(err)) => {
                        return Err(err).context("读取 WebSocket 消息帧失败");
                    }
                }
            }
        }
    }
}

async fn run_ws_stream_once<F>(
    endpoint: &IpcEndpoint,
    path_and_query: &str,
    stop_rx: &mut watch::Receiver<bool>,
    on_text: F,
) -> Result<()>
where
    F: FnMut(&str),
{
    match endpoint {
        #[cfg(windows)]
        IpcEndpoint::NamedPipe(pipe_path) => {
            let pipe = open_named_pipe_with_retry(pipe_path).await?;
            let ws_uri = format!("ws://localhost{path_and_query}");
            consume_ws_text_messages(pipe, &ws_uri, None, stop_rx, on_text).await
        }

        #[cfg(unix)]
        IpcEndpoint::UnixSocket(sock_path) => {
            let sock = tokio::net::UnixStream::connect(sock_path).await?;
            let ws_uri = format!("ws://localhost{path_and_query}");
            consume_ws_text_messages(sock, &ws_uri, None, stop_rx, on_text).await
        }

        IpcEndpoint::Http { base_url, secret } => {
            let parsed = url::Url::parse(base_url).context("无效的 HTTP 控制器 URL")?;
            let is_https = parsed.scheme().eq_ignore_ascii_case("https");
            let host = parsed.host_str().unwrap_or("127.0.0.1");
            let connect_host = strip_ipv6_brackets(host);
            let port = parsed
                .port_or_known_default()
                .unwrap_or(if is_https { 443 } else { 9090 });
            let ws_uri = build_http_ws_uri(&parsed, path_and_query);
            let tcp = tokio::time::timeout(
                Duration::from_secs(4),
                tokio::net::TcpStream::connect((connect_host, port)),
            )
            .await
            .context("连接 HTTP 控制器 TCP 超时")?
            .context("连接 HTTP 控制器 TCP 失败")?;

            if is_https {
                let server_name = rustls_pki_types::ServerName::try_from(connect_host.to_string())
                    .map_err(|_| anyhow::anyhow!("无效的 HTTPS 控制器 TLS 主机名: '{host}'"))?;
                let tls_stream = tokio::time::timeout(
                    Duration::from_secs(5),
                    shared_ws_tls_connector().connect(server_name, tcp),
                )
                .await
                .context("HTTPS 控制器 WebSocket TLS 握手超时")?
                .context("HTTPS 控制器 WebSocket TLS 握手失败")?;
                consume_ws_text_messages(tls_stream, &ws_uri, secret.as_deref(), stop_rx, on_text)
                    .await
            } else {
                consume_ws_text_messages(tcp, &ws_uri, secret.as_deref(), stop_rx, on_text).await
            }
        }
    }
}

pub fn push_traffic_sample_bounded(snap: &mut UiSnapshot, sample: TrafficSample) {
    snap.traffic_current = sample;
    while snap.traffic_history.len() >= MAX_TRAFFIC_HISTORY_POINTS {
        snap.traffic_history.pop_front();
    }
    snap.traffic_history.push_back(sample);
}

pub fn push_log_entry_bounded(snap: &mut UiSnapshot, entry: LogEntry) {
    while snap.logs.len() >= MAX_LOG_RING_ENTRIES {
        snap.logs.pop_front();
    }
    snap.logs.push_back(entry);
}

#[derive(Debug, Deserialize)]
struct RawMihomoLogFrame {
    #[serde(rename = "type", default)]
    log_type: String,
    #[serde(default)]
    payload: String,
}

/// Handle controlling the 4 background realtime synchronization tasks (`/traffic`, `/memory`, `/connections`, `/logs`).
pub struct RealtimeStreamsGuard {
    stop_tx: watch::Sender<bool>,
}

impl RealtimeStreamsGuard {
    pub fn stop(&self) {
        let _ = self.stop_tx.send(true);
    }
}

impl Drop for RealtimeStreamsGuard {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
    }
}

async fn wait_or_stopped(stop_rx: &mut watch::Receiver<bool>, delay: Duration) -> bool {
    if *stop_rx.borrow() {
        return true;
    }
    tokio::select! {
        _ = tokio::time::sleep(delay) => *stop_rx.borrow(),
        res = stop_rx.changed() => res.is_err() || *stop_rx.borrow(),
    }
}

/// Spawns resilient realtime collectors for `/traffic`, `/memory`, `/connections`, and `/logs`.
pub fn spawn_realtime_streams(
    client: MihomoClient,
    log_level: String,
    snapshot: Arc<RwLock<UiSnapshot>>,
    repaint_notify: Arc<dyn Fn() + Send + Sync>,
) -> RealtimeStreamsGuard {
    let (stop_tx, stop_rx) = watch::channel(false);

    // 1. `/traffic` stream
    {
        let endpoint = client.endpoint().clone();
        let snap = Arc::clone(&snapshot);
        let notify = Arc::clone(&repaint_notify);
        let mut rx = stop_rx.clone();
        tokio::spawn(async move {
            let mut backoff_ms = 1_000u64;
            while !*rx.borrow() {
                let started = std::time::Instant::now();
                let _ = run_ws_stream_once(&endpoint, "/traffic", &mut rx, |txt| {
                    if let Ok(sample) = serde_json::from_str::<TrafficSample>(txt) {
                        {
                            let mut guard = snap.write();
                            push_traffic_sample_bounded(&mut guard, sample);
                        }
                        notify();
                    }
                })
                .await;

                if *rx.borrow() {
                    break;
                }
                if started.elapsed() > Duration::from_secs(5) {
                    backoff_ms = 1_000;
                }
                if wait_or_stopped(&mut rx, Duration::from_millis(backoff_ms)).await {
                    break;
                }
                backoff_ms = (backoff_ms * 2).min(10_000);
            }
        });
    }

    // 2. `/memory` stream
    {
        let endpoint = client.endpoint().clone();
        let snap = Arc::clone(&snapshot);
        let notify = Arc::clone(&repaint_notify);
        let mut rx = stop_rx.clone();
        tokio::spawn(async move {
            let mut backoff_ms = 1_000u64;
            while !*rx.borrow() {
                let started = std::time::Instant::now();
                let _ = run_ws_stream_once(&endpoint, "/memory", &mut rx, |txt| {
                    if let Ok(sample) = serde_json::from_str::<MemorySample>(txt) {
                        {
                            let mut guard = snap.write();
                            guard.metrics.core_inuse_bytes = sample.inuse;
                        }
                        notify();
                    }
                })
                .await;

                if *rx.borrow() {
                    break;
                }
                if started.elapsed() > Duration::from_secs(5) {
                    backoff_ms = 1_000;
                }
                if wait_or_stopped(&mut rx, Duration::from_millis(backoff_ms)).await {
                    break;
                }
                backoff_ms = (backoff_ms * 2).min(10_000);
            }
        });
    }

    // 3. `/connections` stream with HTTP polling self-healing fallback
    {
        let cli = client.clone();
        let snap = Arc::clone(&snapshot);
        let notify = Arc::clone(&repaint_notify);
        let mut rx = stop_rx.clone();
        tokio::spawn(async move {
            let endpoint = cli.endpoint().clone();
            while !*rx.borrow() {
                let ws_res = run_ws_stream_once(&endpoint, "/connections", &mut rx, |txt| {
                    if let Ok(conn_snap) = parse_connection_snapshot_bytes(txt.as_bytes()) {
                        {
                            let mut guard = snap.write();
                            guard.connections = conn_snap;
                        }
                        notify();
                    }
                })
                .await;

                if *rx.borrow() {
                    break;
                }

                // Fallback poll once via REST before retrying WebSocket
                if ws_res.is_err() {
                    if let Ok(conn_snap) = cli.get_connections().await {
                        {
                            let mut guard = snap.write();
                            guard.connections = conn_snap;
                        }
                        notify();
                    }
                }

                if wait_or_stopped(&mut rx, Duration::from_millis(1_500)).await {
                    break;
                }
            }
        });
    }

    // 4. `/logs` stream
    {
        let endpoint = client.endpoint().clone();
        let snap = Arc::clone(&snapshot);
        let notify = Arc::clone(&repaint_notify);
        let mut rx = stop_rx;
        let normalized_level = match log_level.trim().to_ascii_lowercase().as_str() {
            "debug" => "debug",
            "warn" | "warning" => "warning",
            "err" | "error" => "error",
            _ => "info",
        };
        let path = format!("/logs?level={normalized_level}");
        tokio::spawn(async move {
            let mut backoff_ms = 1_000u64;
            while !*rx.borrow() {
                let started = std::time::Instant::now();
                let _ = run_ws_stream_once(&endpoint, &path, &mut rx, |txt| {
                    if let Ok(frame) = serde_json::from_str::<RawMihomoLogFrame>(txt) {
                        if frame.payload.is_empty() {
                            return;
                        }
                        let entry = LogEntry {
                            time: chrono::Local::now().format("%H:%M:%S").to_string(),
                            level: LogLevel::from_mihomo_str(&frame.log_type),
                            payload: frame.payload,
                        };
                        {
                            let mut guard = snap.write();
                            push_log_entry_bounded(&mut guard, entry);
                        }
                        notify();
                    }
                })
                .await;

                if *rx.borrow() {
                    break;
                }
                if started.elapsed() > Duration::from_secs(5) {
                    backoff_ms = 1_000;
                }
                if wait_or_stopped(&mut rx, Duration::from_millis(backoff_ms)).await {
                    break;
                }
                backoff_ms = (backoff_ms * 2).min(10_000);
            }
        });
    }

    RealtimeStreamsGuard { stop_tx }
}
