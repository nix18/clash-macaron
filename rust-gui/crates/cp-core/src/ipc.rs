use anyhow::{Context, Result};
use bytes::Bytes;
use cp_types::{
    ConnectionItem, ConnectionMetadata, ConnectionSnapshot, LogEntry, LogLevel, MemorySample,
    MihomoDnsAnswer, OutboundMode, ProxyGroupView, ProxyNodeView, ProxyProviderView, RuleExtraInfo,
    RuleItem, RuleProviderView, SubscriptionUserInfo, TrafficSample, UiSnapshot,
};
use futures_util::StreamExt;
use http::{HeaderValue, Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use parking_lot::{Mutex, RwLock};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, watch, Semaphore};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

pub const MAX_TRAFFIC_HISTORY_POINTS: usize = 60;
pub const MAX_LOG_RING_ENTRIES: usize = 500;
pub const MAX_CLOSED_CONNECTIONS: usize = 200;

/// Outcome of Mihomo's built-in online core upgrade endpoint (`POST /upgrade`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreUpgradeOutcome {
    Upgraded,
    AlreadyLatest {
        version: Option<String>,
        detail: String,
    },
}

fn is_valid_version_tail(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

fn extract_upgrade_version_token(detail: &str) -> Option<String> {
    detail
        .split(|c: char| {
            c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | '"' | '\'' | ',' | ';' | ':')
        })
        .map(|tok| tok.trim_end_matches('.'))
        .rev()
        .find(|tok| {
            let is_semver_v = tok.starts_with('v')
                && tok.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
                && tok.contains('.')
                && is_valid_version_tail(&tok[1..]);
            let is_smart_v = tok.strip_prefix("smart-v").is_some_and(|rest| {
                rest.as_bytes().first().is_some_and(u8::is_ascii_digit)
                    && is_valid_version_tail(rest)
            });
            let is_alpha = tok
                .strip_prefix("alpha-")
                .is_some_and(is_valid_version_tail);
            is_semver_v || is_smart_v || is_alpha
        })
        .map(str::to_string)
}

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

/// Builds the URL-encoded REST path for provider-backed single-proxy healthcheck latency testing.
pub fn build_provider_proxy_healthcheck_path(
    provider_name: &str,
    proxy_name: &str,
    test_url: &str,
    timeout_ms: u32,
) -> String {
    let encoded_provider = encode_path_segment(provider_name);
    let encoded_proxy = encode_path_segment(proxy_name);
    let encoded_url = urlencoding::encode(test_url);
    let safe_timeout = timeout_ms.max(500);
    format!(
        "/providers/proxies/{encoded_provider}/{encoded_proxy}/healthcheck?url={encoded_url}&timeout={safe_timeout}"
    )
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
    http_client: Option<reqwest::Client>,
}

impl MihomoClient {
    pub fn new(endpoint: IpcEndpoint) -> Self {
        let http_client = matches!(endpoint, IpcEndpoint::Http { .. }).then(|| {
            reqwest::Client::builder()
                .no_proxy()
                .pool_idle_timeout(Duration::from_secs(15))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        });
        Self {
            endpoint,
            http_client,
        }
    }

    pub fn endpoint(&self) -> &IpcEndpoint {
        &self.endpoint
    }

    async fn request_status_and_bytes(
        &self,
        method: Method,
        path_and_query: &str,
        json_body: Option<&Value>,
        timeout: Duration,
    ) -> Result<(StatusCode, Bytes)> {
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
                    let fallback_client;
                    let client = match self.http_client.as_ref() {
                        Some(c) => c,
                        None => {
                            fallback_client = reqwest::Client::builder()
                                .no_proxy()
                                .pool_idle_timeout(Duration::from_secs(15))
                                .build()
                                .unwrap_or_else(|_| reqwest::Client::new());
                            &fallback_client
                        }
                    };
                    let mut req = client.request(method.clone(), &url);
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

        tokio::time::timeout(timeout, fut)
            .await
            .with_context(|| format!("Mihomo 接口调用超时 ({method} {path_and_query})"))?
    }

    async fn request_bytes(
        &self,
        method: Method,
        path_and_query: &str,
        json_body: Option<&Value>,
        timeout: Duration,
    ) -> Result<Bytes> {
        let (status, bytes) = self
            .request_status_and_bytes(method.clone(), path_and_query, json_body, timeout)
            .await?;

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
        self.get_proxies_and_providers_with_context(mode, ordered_group_names, true)
            .await
            .0
    }

    /// Fetches proxy groups (and optionally external proxy providers) with at most one
    /// `GET /providers/proxies` request. When `fetch_providers` is `false` (for example,
    /// when the managed runtime config defines no external `proxy-providers`), the
    /// potentially multi-megabyte `/providers/proxies` endpoint is skipped completely.
    pub async fn get_proxies_and_providers_with_context(
        &self,
        mode: OutboundMode,
        ordered_group_names: &[String],
        fetch_providers: bool,
    ) -> (Result<Vec<ProxyGroupView>>, Result<Vec<ProxyProviderView>>) {
        if !fetch_providers {
            let groups = if mode == OutboundMode::Direct {
                Ok(Vec::new())
            } else {
                match self
                    .request_bytes(Method::GET, "/proxies", None, Duration::from_secs(8))
                    .await
                    .and_then(|bytes| {
                        serde_json::from_slice::<RawProxiesEnvelope>(&bytes)
                            .context("解析 /proxies JSON 失败")
                    }) {
                    Ok(parsed) => {
                        parse_proxy_groups_from_map(
                            &parsed.proxies,
                            mode,
                            ordered_group_names,
                            Some(self),
                        )
                        .await
                    }
                    Err(err) => Err(err),
                }
            };
            return (groups, Ok(Vec::new()));
        }

        if mode == OutboundMode::Direct {
            let provs = self.get_proxy_providers().await;
            return (Ok(Vec::new()), provs);
        }

        let (proxies_bytes_res, prov_bytes_res) = tokio::join!(
            self.request_bytes(Method::GET, "/proxies", None, Duration::from_secs(8)),
            self.request_bytes(
                Method::GET,
                "/providers/proxies",
                None,
                Duration::from_secs(8),
            )
        );

        let (prov_views_res, prov_map_for_enrich) = match prov_bytes_res {
            Ok(bytes) => match serde_json::from_slice::<RawProvidersEnvelope>(&bytes) {
                Ok(prov_env) => {
                    let views = extract_proxy_provider_views(&prov_env.providers);
                    (Ok(views), Some(prov_env.providers))
                }
                Err(full_err) => {
                    // Fall back to lightweight summary parsing on the same bytes so a malformed
                    // proxy entry inside one provider never breaks the Providers overview.
                    match parse_proxy_providers_bytes(&bytes) {
                        Ok(views) => (Ok(views), None),
                        Err(_) => (
                            Err(anyhow::Error::from(full_err)
                                .context("解析 /providers/proxies JSON 失败")),
                            None,
                        ),
                    }
                }
            },
            Err(err) => (Err(err), None),
        };

        let groups_res = match proxies_bytes_res.and_then(|bytes| {
            serde_json::from_slice::<RawProxiesEnvelope>(&bytes).context("解析 /proxies JSON 失败")
        }) {
            Ok(parsed) => {
                let mut all_entries = parsed.proxies;
                if let Some(providers) = prov_map_for_enrich {
                    enrich_entries_from_providers(&mut all_entries, providers);
                }
                parse_proxy_groups_from_map(&all_entries, mode, ordered_group_names, Some(self))
                    .await
            }
            Err(err) => Err(err),
        };

        (groups_res, prov_views_res)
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
        self.test_proxy_delay_with_provider(proxy, None, test_url, timeout_ms)
            .await
    }

    pub async fn test_proxy_delay_with_provider(
        &self,
        proxy: &str,
        provider_name: Option<&str>,
        test_url: &str,
        timeout_ms: u32,
    ) -> Result<u32> {
        let effective_url = if test_url.trim().is_empty() {
            "https://www.gstatic.com/generate_204"
        } else {
            test_url.trim()
        };
        let safe_timeout = timeout_ms.clamp(500, 30_000);
        let req_timeout = Duration::from_millis(u64::from(safe_timeout) + 3_000);

        if let Some(prov) = normalize_provider_tag(provider_name) {
            let hc_path =
                build_provider_proxy_healthcheck_path(prov, proxy, effective_url, safe_timeout);
            let (status, bytes) = self
                .request_status_and_bytes(Method::GET, &hc_path, None, req_timeout)
                .await?;

            if status != StatusCode::NOT_FOUND {
                if !status.is_success() {
                    let detail = serde_json::from_slice::<Value>(&bytes)
                        .ok()
                        .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_string))
                        .unwrap_or_else(|| String::from_utf8_lossy(&bytes).trim().to_string());
                    anyhow::bail!("Mihomo API GET {hc_path} 返回错误 ({status}): {detail}");
                }

                if !bytes.is_empty() {
                    if let Ok(val) = serde_json::from_slice::<Value>(&bytes) {
                        if let Some(delay_u64) = val.get("delay").and_then(Value::as_u64) {
                            let delay = delay_u64 as u32;
                            if delay == 0 {
                                anyhow::bail!("节点 '{proxy}' 测速超时或不可用");
                            }
                            return Ok(delay);
                        }
                    }
                }

                // Some Mihomo builds respond `204 No Content` to provider healthcheck after recording delay in `/proxies/{proxy}`
                let encoded_proxy = encode_path_segment(proxy);
                let inspect_path = format!("/proxies/{encoded_proxy}");
                if let Ok(inspect_bytes) = self
                    .request_bytes(Method::GET, &inspect_path, None, Duration::from_secs(3))
                    .await
                {
                    if let Ok(entry) = serde_json::from_slice::<RawProxyEntry>(&inspect_bytes) {
                        if let Some(d) = entry.latest_delay() {
                            return Ok(d);
                        }
                    }
                }
            }
        }

        let path = build_proxy_delay_path(proxy, effective_url, safe_timeout);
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

    /// Streams delay measurements for `(proxy_name, provider_name)` pairs over `tx` as each
    /// individual probe completes via `tokio::task::JoinSet` + `Arc<Semaphore>`.
    pub async fn test_group_nodes_with_providers_stream(
        &self,
        nodes: Vec<(String, Option<String>)>,
        test_url: String,
        timeout_ms: u32,
        concurrency: usize,
        tx: mpsc::UnboundedSender<(String, Option<u32>)>,
    ) {
        let limit = concurrency.clamp(1, 64);
        let sem = Arc::new(Semaphore::new(limit));
        let mut set = tokio::task::JoinSet::new();

        let mut seen = HashSet::new();
        for (proxy_name, provider_opt) in nodes {
            if !seen.insert(proxy_name.clone()) {
                continue;
            }
            let client = self.clone();
            let sem_clone = Arc::clone(&sem);
            let url_clone = test_url.clone();
            set.spawn(async move {
                let _permit = sem_clone.acquire_owned().await.ok();
                let res = client
                    .test_proxy_delay_with_provider(
                        &proxy_name,
                        provider_opt.as_deref(),
                        &url_clone,
                        timeout_ms,
                    )
                    .await
                    .ok();
                (proxy_name, res)
            });
        }

        while let Some(joined) = set.join_next().await {
            if let Ok(pair) = joined {
                if tx.send(pair).is_err() {
                    set.abort_all();
                    break;
                }
            }
        }
    }

    /// Streams delay measurements for `nodes` over `tx` the instant each node finishes.
    pub async fn test_group_nodes_stream(
        &self,
        nodes: Vec<String>,
        test_url: String,
        timeout_ms: u32,
        concurrency: usize,
        tx: mpsc::UnboundedSender<(String, Option<u32>)>,
    ) {
        let pairs = nodes.into_iter().map(|p| (p, None)).collect();
        self.test_group_nodes_with_providers_stream(pairs, test_url, timeout_ms, concurrency, tx)
            .await;
    }

    /// Concurrently tests delays for a list of `(proxy_name, provider_name)` nodes bounded by a `Semaphore`.
    pub async fn test_group_nodes_concurrent(
        &self,
        nodes: Vec<(String, Option<String>)>,
        test_url: &str,
        timeout_ms: u32,
        concurrency: usize,
    ) -> BTreeMap<String, Option<u32>> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let client = self.clone();
        let url_owned = test_url.to_string();
        let producer = tokio::spawn(async move {
            client
                .test_group_nodes_with_providers_stream(
                    nodes,
                    url_owned,
                    timeout_ms,
                    concurrency,
                    tx,
                )
                .await;
        });

        let mut results = BTreeMap::new();
        while let Some((name, delay_opt)) = rx.recv().await {
            results.insert(name, delay_opt);
        }
        let _ = producer.await;
        results
    }

    /// Concurrently tests delays for a list of proxy nodes bounded by a `tokio::sync::Semaphore`.
    pub async fn test_group_delays_concurrent(
        &self,
        proxies: Vec<String>,
        test_url: &str,
        timeout_ms: u32,
        concurrency: usize,
    ) -> BTreeMap<String, Option<u32>> {
        let pairs = proxies.into_iter().map(|p| (p, None)).collect();
        self.test_group_nodes_concurrent(pairs, test_url, timeout_ms, concurrency)
            .await
    }

    pub async fn get_rules(&self) -> Result<Vec<RuleItem>> {
        let bytes = self
            .request_bytes(Method::GET, "/rules", None, Duration::from_secs(10))
            .await?;
        parse_rules_bytes(&bytes)
    }

    pub async fn set_rule_disabled(&self, index: usize, disabled: bool) -> Result<()> {
        let mut map = serde_json::Map::new();
        map.insert(index.to_string(), Value::Bool(disabled));
        let body = Value::Object(map);
        self.request_bytes(
            Method::PATCH,
            "/rules/disable",
            Some(&body),
            Duration::from_secs(5),
        )
        .await?;
        Ok(())
    }

    pub async fn query_dns(&self, name: &str, record_type: &str) -> Result<Vec<MihomoDnsAnswer>> {
        let enc_name = urlencoding::encode(name.trim());
        let enc_type = urlencoding::encode(record_type.trim());
        let path = format!("/dns/query?name={enc_name}&type={enc_type}");
        let bytes = self
            .request_bytes(Method::GET, &path, None, Duration::from_secs(6))
            .await?;
        parse_dns_query_bytes(&bytes)
    }

    pub async fn get_proxy_providers(&self) -> Result<Vec<ProxyProviderView>> {
        let bytes = self
            .request_bytes(
                Method::GET,
                "/providers/proxies",
                None,
                Duration::from_secs(8),
            )
            .await?;
        parse_proxy_providers_bytes(&bytes)
    }

    pub async fn update_proxy_provider(&self, name: &str) -> Result<()> {
        let encoded = encode_path_segment(name);
        let path = format!("/providers/proxies/{encoded}");
        self.request_bytes(Method::PUT, &path, None, Duration::from_secs(30))
            .await?;
        Ok(())
    }

    pub async fn get_rule_providers(&self) -> Result<Vec<RuleProviderView>> {
        let bytes = self
            .request_bytes(
                Method::GET,
                "/providers/rules",
                None,
                Duration::from_secs(8),
            )
            .await?;
        parse_rule_providers_bytes(&bytes)
    }

    pub async fn update_rule_provider(&self, name: &str) -> Result<()> {
        let encoded = encode_path_segment(name);
        let path = format!("/providers/rules/{encoded}");
        self.request_bytes(Method::PUT, &path, None, Duration::from_secs(30))
            .await?;
        Ok(())
    }

    pub async fn update_geo_data(&self) -> Result<()> {
        let empty = serde_json::json!({});
        self.request_bytes(
            Method::POST,
            "/configs/geo",
            Some(&empty),
            Duration::from_secs(60),
        )
        .await?;
        Ok(())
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

    /// Triggers Mihomo built-in online core upgrade (`POST /upgrade`) with a 90-second timeout,
    /// accepting HTTP `200 OK` / `204 No Content` as upgraded and recognizing "already using latest"
    /// responses as `CoreUpgradeOutcome::AlreadyLatest`.
    pub async fn upgrade_core(&self) -> Result<CoreUpgradeOutcome> {
        let (status, bytes) = self
            .request_status_and_bytes(Method::POST, "/upgrade", None, Duration::from_secs(90))
            .await?;
        if status == StatusCode::OK || status == StatusCode::NO_CONTENT {
            return Ok(CoreUpgradeOutcome::Upgraded);
        }
        let detail = serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_else(|| String::from_utf8_lossy(&bytes).trim().to_string());
        let detail_lower = detail.to_ascii_lowercase();
        if detail_lower.contains("already using latest") || detail_lower.contains("already latest")
        {
            let version = extract_upgrade_version_token(&detail);
            return Ok(CoreUpgradeOutcome::AlreadyLatest { version, detail });
        }
        anyhow::bail!("HTTP {status}: {detail}");
    }
}

fn normalize_provider_tag(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
}

#[derive(Debug, Clone, Deserialize)]
struct RawProxyEntry {
    #[serde(default, deserialize_with = "deserialize_lossy_string")]
    name: String,
    #[serde(
        rename = "type",
        default,
        deserialize_with = "deserialize_lossy_string"
    )]
    proxy_type: String,
    #[serde(default = "default_alive", deserialize_with = "deserialize_null_alive")]
    alive: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    udp: bool,
    #[serde(default, deserialize_with = "deserialize_lossy_string")]
    now: String,
    #[serde(default)]
    all: Option<Vec<String>>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    hidden: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    history: Vec<RawHistoryEntry>,
    #[serde(rename = "provider-name", alias = "providerName", default)]
    provider_name: Option<String>,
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

fn deserialize_null_default<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_null_alive<'de, D>(deserializer: D) -> std::result::Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(true))
}

fn deserialize_lossy_string<'de, D>(deserializer: D) -> std::result::Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = Option::<Value>::deserialize(deserializer)?;
    Ok(value_as_string(val.as_ref()))
}

/// Counts elements in a JSON sequence without allocating a `Vec`, returning `0` on `null` or
/// non-sequence values (matching Go/Mihomo nil slices and legacy `Value::as_array` fallback).
fn deserialize_lossy_seq_len<'de, D>(deserializer: D) -> std::result::Result<usize, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct SeqLenVisitor;

    impl<'de> serde::de::Visitor<'de> for SeqLenVisitor {
        type Value = usize;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a sequence or null")
        }

        fn visit_seq<A>(self, mut seq: A) -> std::result::Result<usize, A::Error>
        where
            A: serde::de::SeqAccess<'de>,
        {
            let mut count = 0usize;
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                count += 1;
            }
            Ok(count)
        }

        fn visit_unit<E>(self) -> std::result::Result<usize, E> {
            Ok(0)
        }

        fn visit_none<E>(self) -> std::result::Result<usize, E> {
            Ok(0)
        }

        fn visit_bool<E>(self, _: bool) -> std::result::Result<usize, E> {
            Ok(0)
        }

        fn visit_i64<E>(self, _: i64) -> std::result::Result<usize, E> {
            Ok(0)
        }

        fn visit_u64<E>(self, _: u64) -> std::result::Result<usize, E> {
            Ok(0)
        }

        fn visit_f64<E>(self, _: f64) -> std::result::Result<usize, E> {
            Ok(0)
        }

        fn visit_str<E>(self, _: &str) -> std::result::Result<usize, E> {
            Ok(0)
        }

        fn visit_map<A>(self, mut map: A) -> std::result::Result<usize, A::Error>
        where
            A: serde::de::MapAccess<'de>,
        {
            while map
                .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                .is_some()
            {}
            Ok(0)
        }
    }

    deserializer.deserialize_any(SeqLenVisitor)
}

/// Deserializes a JSON map tolerating `null` or non-object container values as an empty map
/// (matching legacy `Value::as_object` fallback on nil Go maps).
fn deserialize_lossy_map<'de, D, V>(
    deserializer: D,
) -> std::result::Result<HashMap<String, V>, D::Error>
where
    V: Deserialize<'de> + Default,
    D: serde::Deserializer<'de>,
{
    struct LossyMapVisitor<V>(std::marker::PhantomData<V>);

    impl<'de, V> serde::de::Visitor<'de> for LossyMapVisitor<V>
    where
        V: Deserialize<'de> + Default,
    {
        type Value = HashMap<String, V>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a map or null")
        }

        fn visit_map<A>(self, mut map: A) -> std::result::Result<Self::Value, A::Error>
        where
            A: serde::de::MapAccess<'de>,
        {
            let mut out = HashMap::with_capacity(map.size_hint().unwrap_or(0));
            while let Some((k, v)) = map.next_entry::<String, Option<V>>()? {
                out.insert(k, v.unwrap_or_default());
            }
            Ok(out)
        }

        fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> {
            Ok(HashMap::new())
        }

        fn visit_none<E>(self) -> std::result::Result<Self::Value, E> {
            Ok(HashMap::new())
        }

        fn visit_bool<E>(self, _: bool) -> std::result::Result<Self::Value, E> {
            Ok(HashMap::new())
        }

        fn visit_i64<E>(self, _: i64) -> std::result::Result<Self::Value, E> {
            Ok(HashMap::new())
        }

        fn visit_u64<E>(self, _: u64) -> std::result::Result<Self::Value, E> {
            Ok(HashMap::new())
        }

        fn visit_f64<E>(self, _: f64) -> std::result::Result<Self::Value, E> {
            Ok(HashMap::new())
        }

        fn visit_str<E>(self, _: &str) -> std::result::Result<Self::Value, E> {
            Ok(HashMap::new())
        }

        fn visit_seq<A>(self, mut seq: A) -> std::result::Result<Self::Value, A::Error>
        where
            A: serde::de::SeqAccess<'de>,
        {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(HashMap::new())
        }
    }

    deserializer.deserialize_any(LossyMapVisitor(std::marker::PhantomData))
}

#[derive(Debug, Default, Deserialize)]
struct RawProviderItem {
    #[serde(default, deserialize_with = "deserialize_lossy_string")]
    name: String,
    #[serde(
        rename = "vehicleType",
        default,
        deserialize_with = "deserialize_lossy_string"
    )]
    vehicle_type: String,
    #[serde(
        rename = "updatedAt",
        default,
        deserialize_with = "deserialize_lossy_string"
    )]
    updated_at: String,
    #[serde(rename = "subscriptionInfo", default)]
    subscription_info: Option<Value>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    proxies: Vec<RawProxyEntry>,
}

#[derive(Debug, Default, Deserialize)]
struct RawProvidersEnvelope {
    #[serde(default, deserialize_with = "deserialize_lossy_map")]
    providers: HashMap<String, RawProviderItem>,
}

#[derive(Debug, Default, Deserialize)]
struct RawProviderSummaryItem {
    #[serde(default, deserialize_with = "deserialize_lossy_string")]
    name: String,
    #[serde(
        rename = "vehicleType",
        default,
        deserialize_with = "deserialize_lossy_string"
    )]
    vehicle_type: String,
    #[serde(
        rename = "updatedAt",
        default,
        deserialize_with = "deserialize_lossy_string"
    )]
    updated_at: String,
    #[serde(rename = "subscriptionInfo", default)]
    subscription_info: Option<Value>,
    #[serde(default, deserialize_with = "deserialize_lossy_seq_len")]
    proxies: usize,
}

#[derive(Debug, Default, Deserialize)]
struct RawProvidersSummaryEnvelope {
    #[serde(default, deserialize_with = "deserialize_lossy_map")]
    providers: HashMap<String, RawProviderSummaryItem>,
}

fn build_proxy_provider_view(
    key: &str,
    raw_name: &str,
    vehicle_type: &str,
    node_count: usize,
    updated_at: &str,
    subscription_info: Option<&Value>,
) -> Option<ProxyProviderView> {
    let name = if raw_name.trim().is_empty() {
        key.to_string()
    } else {
        raw_name.to_string()
    };
    if name.eq_ignore_ascii_case("default") || vehicle_type.eq_ignore_ascii_case("Compatible") {
        return None;
    }
    Some(ProxyProviderView {
        name,
        vehicle_type: vehicle_type.to_string(),
        node_count,
        updated_at: updated_at.to_string(),
        sub_info: subscription_info.and_then(parse_mihomo_sub_info_value),
        updating: false,
    })
}

fn extract_proxy_provider_views(
    providers: &HashMap<String, RawProviderItem>,
) -> Vec<ProxyProviderView> {
    let mut out = Vec::with_capacity(providers.len());
    for (key, item) in providers {
        if let Some(view) = build_proxy_provider_view(
            key,
            &item.name,
            &item.vehicle_type,
            item.proxies.len(),
            &item.updated_at,
            item.subscription_info.as_ref(),
        ) {
            out.push(view);
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn enrich_entries_from_providers(
    all_entries: &mut HashMap<String, RawProxyEntry>,
    providers: HashMap<String, RawProviderItem>,
) {
    for (prov_key, provider) in providers {
        let prov_name = if provider.name.trim().is_empty() {
            prov_key
        } else {
            provider.name
        };
        let is_external_provider = !prov_name.eq_ignore_ascii_case("default")
            && !provider.vehicle_type.eq_ignore_ascii_case("Compatible");

        for mut node in provider.proxies {
            if node.name.is_empty() {
                continue;
            }
            if is_external_provider
                && normalize_provider_tag(node.provider_name.as_deref()).is_none()
            {
                node.provider_name = Some(prov_name.clone());
            }
            match all_entries.get_mut(&node.name) {
                Some(existing) => {
                    if is_external_provider
                        && normalize_provider_tag(existing.provider_name.as_deref()).is_none()
                    {
                        existing.provider_name = Some(prov_name.clone());
                    }
                }
                None => {
                    all_entries.insert(node.name.clone(), node);
                }
            }
        }
    }
}

fn json_u64_lossy(v: Option<&Value>) -> Option<u64> {
    match v? {
        Value::Number(n) => n
            .as_u64()
            .or_else(|| n.as_i64().map(|i| i.max(0) as u64))
            .or_else(|| {
                n.as_f64()
                    .filter(|f| f.is_finite() && *f >= 0.0)
                    .map(|f| f as u64)
            }),
        Value::String(s) => s.trim().parse::<u64>().ok().or_else(|| {
            s.trim()
                .parse::<f64>()
                .ok()
                .filter(|f| f.is_finite() && *f >= 0.0)
                .map(|f| f as u64)
        }),
        _ => None,
    }
}

fn parse_mihomo_sub_info_value(val: &Value) -> Option<SubscriptionUserInfo> {
    let obj = val.as_object()?;
    let upload = json_u64_lossy(obj.get("Upload").or_else(|| obj.get("upload")));
    let download = json_u64_lossy(obj.get("Download").or_else(|| obj.get("download")));
    let total = json_u64_lossy(obj.get("Total").or_else(|| obj.get("total")));
    let expire_raw = json_u64_lossy(obj.get("Expire").or_else(|| obj.get("expire")));

    if upload.is_none() && download.is_none() && total.is_none() && expire_raw.is_none() {
        return None;
    }
    Some(SubscriptionUserInfo {
        upload: upload.unwrap_or(0),
        download: download.unwrap_or(0),
        total: total.unwrap_or(0),
        expire: expire_raw.filter(|&e| e > 0),
    })
}

/// Parses Mihomo `GET /rules` JSON, backfilling missing `index` from array position and parsing `extra` hit stats.
pub fn parse_rules_bytes(bytes: &[u8]) -> Result<Vec<RuleItem>> {
    let root: Value = serde_json::from_slice(bytes).context("解析 /rules JSON 失败")?;
    let Some(Value::Array(arr)) = root.get("rules") else {
        return Ok(Vec::new());
    };

    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let index = item
            .get("index")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(idx);
        let extra = item
            .get("extra")
            .and_then(Value::as_object)
            .map(|ext| RuleExtraInfo {
                disabled: ext
                    .get("disabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                hit_count: json_u64_lossy(ext.get("hitCount")).unwrap_or(0),
                hit_at: value_as_string(ext.get("hitAt")),
                miss_count: json_u64_lossy(ext.get("missCount")).unwrap_or(0),
                miss_at: value_as_string(ext.get("missAt")),
            });

        out.push(RuleItem {
            index,
            rule_type: value_as_string(item.get("type")),
            payload: value_as_string(item.get("payload")),
            proxy: value_as_string(item.get("proxy")),
            size: item.get("size").and_then(Value::as_i64),
            extra,
        });
    }
    Ok(out)
}

/// Parses Mihomo `GET /dns/query` DoH JSON response into `MihomoDnsAnswer` records.
pub fn parse_dns_query_bytes(bytes: &[u8]) -> Result<Vec<MihomoDnsAnswer>> {
    let root: Value = serde_json::from_slice(bytes).context("解析 /dns/query JSON 失败")?;
    let ans_val = root.get("Answer").or_else(|| root.get("answer"));
    let Some(Value::Array(arr)) = ans_val else {
        return Ok(Vec::new());
    };

    let mut answers = Vec::with_capacity(arr.len());
    for item in arr {
        let data = value_as_string(item.get("data"));
        if data.trim().is_empty() {
            continue;
        }
        answers.push(MihomoDnsAnswer {
            name: value_as_string(item.get("name")),
            record_type: json_u64_lossy(item.get("type")).unwrap_or(0) as u16,
            ttl: json_u64_lossy(item.get("TTL").or_else(|| item.get("ttl"))).unwrap_or(0) as u32,
            data,
        });
    }
    Ok(answers)
}

/// Parses Mihomo `GET /providers/proxies` JSON, excluding virtual `"default"` and `"Compatible"` entries.
/// Uses typed streaming deserialization (discarding individual proxy payloads) to avoid allocating
/// a multi-megabyte untyped JSON DOM tree on subscriptions with many proxy groups.
pub fn parse_proxy_providers_bytes(bytes: &[u8]) -> Result<Vec<ProxyProviderView>> {
    let parsed: RawProvidersSummaryEnvelope =
        serde_json::from_slice::<Option<RawProvidersSummaryEnvelope>>(bytes)
            .context("解析 /providers/proxies JSON 失败")?
            .unwrap_or_default();
    let mut out = Vec::with_capacity(parsed.providers.len());
    for (key, item) in &parsed.providers {
        if let Some(view) = build_proxy_provider_view(
            key,
            &item.name,
            &item.vehicle_type,
            item.proxies,
            &item.updated_at,
            item.subscription_info.as_ref(),
        ) {
            out.push(view);
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Parses Mihomo `GET /providers/rules` JSON into sorted `RuleProviderView` items.
pub fn parse_rule_providers_bytes(bytes: &[u8]) -> Result<Vec<RuleProviderView>> {
    let root: Value = serde_json::from_slice(bytes).context("解析 /providers/rules JSON 失败")?;
    let Some(Value::Object(providers_map)) = root.get("providers") else {
        return Ok(Vec::new());
    };

    let mut out = Vec::with_capacity(providers_map.len());
    for (key, item) in providers_map {
        let raw_name = value_as_string(item.get("name"));
        let name = if raw_name.trim().is_empty() {
            key.clone()
        } else {
            raw_name
        };
        out.push(RuleProviderView {
            name,
            behavior: value_as_string(item.get("behavior")),
            format: value_as_string(item.get("format")),
            vehicle_type: value_as_string(item.get("vehicleType")),
            rule_count: json_u64_lossy(item.get("ruleCount")).unwrap_or(0) as usize,
            updated_at: value_as_string(item.get("updatedAt")),
            updating: false,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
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
                    provider_name: normalize_provider_tag(node_entry.provider_name.as_deref())
                        .map(str::to_string),
                });
            } else {
                nodes.push(ProxyNodeView {
                    name: child_name.clone(),
                    proxy_type: "Unknown".to_string(),
                    alive: true,
                    delay_ms: None,
                    udp: false,
                    smart_weight: None,
                    provider_name: None,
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
            tested_count: 0,
            total_test_count: 0,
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

fn value_as_string_vec(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|item| match item {
                Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .collect(),
        Some(Value::String(s)) if !s.trim().is_empty() => vec![s.trim().to_string()],
        _ => Vec::new(),
    }
}

/// Safely parses Mihomo `/connections` JSON payload, handling `"connections": null`, numeric port fields,
/// SNI `sniffHost`, `remoteDestination`, `inboundName`, `destinationGeoIP`, and `destinationIPASN`.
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
                sniff_host: value_as_string(meta_val.and_then(|m| m.get("sniffHost"))),
                remote_destination: value_as_string(
                    meta_val.and_then(|m| m.get("remoteDestination")),
                ),
                process: value_as_string(meta_val.and_then(|m| m.get("process"))),
                process_path: value_as_string(meta_val.and_then(|m| m.get("processPath"))),
                inbound_name: value_as_string(meta_val.and_then(|m| m.get("inboundName"))),
                destination_geo_ip: value_as_string_vec(
                    meta_val.and_then(|m| m.get("destinationGeoIP")),
                ),
                destination_ip_asn: value_as_string(
                    meta_val.and_then(|m| m.get("destinationIPASN")),
                ),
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
                upload_speed: 0,
                download_speed: 0,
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

/// Stateful per-connection throughput calculator and closed-connection ring detector.
#[derive(Debug, Default)]
pub struct ConnectionTracker {
    prev_totals: HashMap<String, (u64, u64, Instant)>,
    prev_items: Vec<ConnectionItem>,
}

impl ConnectionTracker {
    pub fn reset(&mut self) {
        self.prev_totals.clear();
        self.prev_totals.shrink_to_fit();
        self.prev_items.clear();
        self.prev_items.shrink_to_fit();
    }

    /// Reconciles an incoming `ConnectionSnapshot` against the previous frame:
    /// 1. Computes per-connection `upload_speed` and `download_speed` (bytes/sec);
    /// 2. Collects connections present in the previous frame that disappeared in this frame.
    pub fn reconcile_frame(
        &mut self,
        mut incoming: ConnectionSnapshot,
        now: Instant,
    ) -> (ConnectionSnapshot, Vec<ConnectionItem>) {
        let prev_speeds: HashMap<&str, (u64, u64)> = self
            .prev_items
            .iter()
            .map(|c| (c.id.as_str(), (c.upload_speed, c.download_speed)))
            .collect();

        let mut next_totals = HashMap::with_capacity(incoming.connections.len());

        for conn in &mut incoming.connections {
            if let Some(&(prev_up, prev_down, prev_at)) = self.prev_totals.get(&conn.id) {
                let dt = now.saturating_duration_since(prev_at).as_secs_f64();
                if dt >= 0.05 {
                    conn.upload_speed =
                        ((conn.upload.saturating_sub(prev_up)) as f64 / dt).round() as u64;
                    conn.download_speed =
                        ((conn.download.saturating_sub(prev_down)) as f64 / dt).round() as u64;
                    next_totals.insert(conn.id.clone(), (conn.upload, conn.download, now));
                } else {
                    if let Some(&(up_spd, down_spd)) = prev_speeds.get(conn.id.as_str()) {
                        conn.upload_speed = up_spd;
                        conn.download_speed = down_spd;
                    }
                    next_totals.insert(conn.id.clone(), (prev_up, prev_down, prev_at));
                }
            } else {
                conn.upload_speed = 0;
                conn.download_speed = 0;
                next_totals.insert(conn.id.clone(), (conn.upload, conn.download, now));
            }
        }

        let mut newly_closed = Vec::new();
        for mut old_conn in self.prev_items.drain(..) {
            if !next_totals.contains_key(&old_conn.id) {
                old_conn.upload_speed = 0;
                old_conn.download_speed = 0;
                newly_closed.push(old_conn);
            }
        }

        self.prev_totals = next_totals;
        self.prev_items = incoming.connections.clone();
        (incoming, newly_closed)
    }
}

/// Applies an incoming `ConnectionSnapshot` to `UiSnapshot`, updating per-connection speeds and
/// pushing disappeared connections into `closed_connections` (bounded to [`MAX_CLOSED_CONNECTIONS`]).
pub fn apply_connection_snapshot_with_tracker(
    tracker: &Mutex<ConnectionTracker>,
    snap: &mut UiSnapshot,
    incoming: ConnectionSnapshot,
    now: Instant,
) {
    let (enriched, newly_closed) = tracker.lock().reconcile_frame(incoming, now);
    if !newly_closed.is_empty() {
        let ring = Arc::make_mut(&mut snap.closed_connections);
        for closed_item in newly_closed {
            while ring.len() >= MAX_CLOSED_CONNECTIONS {
                ring.pop_front();
            }
            ring.push_back(closed_item);
        }
    }
    snap.connections = Arc::new(enriched);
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

async fn consume_ws_text_messages<S, F, P>(
    stream: S,
    ws_uri: &str,
    secret: Option<&str>,
    stop_rx: &mut watch::Receiver<bool>,
    should_pause: &P,
    mut on_text: F,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: FnMut(&str),
    P: Fn() -> bool,
{
    let req = build_ws_handshake_request(ws_uri, secret)?;
    let (mut ws_stream, _) = tokio::time::timeout(
        Duration::from_secs(5),
        tokio_tungstenite::client_async(req, stream),
    )
    .await
    .context("WebSocket 握手超时")?
    .context("WebSocket 握手失败")?;

    let mut pause_check = tokio::time::interval(Duration::from_millis(400));
    pause_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    pause_check.tick().await;

    loop {
        tokio::select! {
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() {
                    let _ = futures_util::SinkExt::close(&mut ws_stream).await;
                    return Ok(());
                }
            }
            _ = pause_check.tick() => {
                if should_pause() {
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

async fn run_ws_stream_once<F, P>(
    endpoint: &IpcEndpoint,
    path_and_query: &str,
    stop_rx: &mut watch::Receiver<bool>,
    should_pause: &P,
    on_text: F,
) -> Result<()>
where
    F: FnMut(&str),
    P: Fn() -> bool,
{
    match endpoint {
        #[cfg(windows)]
        IpcEndpoint::NamedPipe(pipe_path) => {
            let pipe = open_named_pipe_with_retry(pipe_path).await?;
            let ws_uri = format!("ws://localhost{path_and_query}");
            consume_ws_text_messages(pipe, &ws_uri, None, stop_rx, should_pause, on_text).await
        }

        #[cfg(unix)]
        IpcEndpoint::UnixSocket(sock_path) => {
            let sock = tokio::net::UnixStream::connect(sock_path).await?;
            let ws_uri = format!("ws://localhost{path_and_query}");
            consume_ws_text_messages(sock, &ws_uri, None, stop_rx, should_pause, on_text).await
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
                consume_ws_text_messages(
                    tls_stream,
                    &ws_uri,
                    secret.as_deref(),
                    stop_rx,
                    should_pause,
                    on_text,
                )
                .await
            } else {
                consume_ws_text_messages(
                    tcp,
                    &ws_uri,
                    secret.as_deref(),
                    stop_rx,
                    should_pause,
                    on_text,
                )
                .await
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
    let logs = Arc::make_mut(&mut snap.logs);
    while logs.len() >= MAX_LOG_RING_ENTRIES {
        logs.pop_front();
    }
    logs.push_back(entry);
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
    let tracker = Arc::new(Mutex::new(ConnectionTracker::default()));
    spawn_realtime_streams_with_tracker(client, log_level, snapshot, tracker, repaint_notify)
}

/// Spawns resilient realtime collectors sharing an explicit [`ConnectionTracker`] with the controller.
pub fn spawn_realtime_streams_with_tracker(
    client: MihomoClient,
    log_level: String,
    snapshot: Arc<RwLock<UiSnapshot>>,
    conn_tracker: Arc<Mutex<ConnectionTracker>>,
    repaint_notify: Arc<dyn Fn() + Send + Sync>,
) -> RealtimeStreamsGuard {
    spawn_realtime_streams_with_hibernation(
        client,
        log_level,
        snapshot,
        conn_tracker,
        Arc::new(AtomicBool::new(false)),
        repaint_notify,
    )
}

/// Spawns resilient realtime collectors that pause background WebSocket streams while
pub(crate) const fn should_pause_traffic_stream(
    ui_hibernating: bool,
    show_floating_window: bool,
    show_desktop_widget: bool,
) -> bool {
    ui_hibernating && !show_floating_window && !show_desktop_widget
}

/// `/connections` must stay live while the desktop widget is visible because the widget
/// displays the active connection count; otherwise it pauses with the hibernating UI.
pub(crate) const fn should_pause_connections_stream(
    ui_hibernating: bool,
    show_desktop_widget: bool,
) -> bool {
    ui_hibernating && !show_desktop_widget
}

/// Coalesces bursts of realtime-stream updates into at most one UI repaint notification per
/// `min_interval`, plus one trailing notification so the final snapshot state is always drawn.
/// A trigger when idle notifies immediately; subsequent triggers inside the interval schedule a
/// single trailing notify. A burst on any stream can delay another stream's notification by at
/// most `min_interval`.
pub(crate) struct NotifyCoalescer {
    min_interval: Duration,
    notify: Arc<dyn Fn() + Send + Sync>,
    state: Mutex<NotifyCoalesceState>,
}

#[derive(Default)]
struct NotifyCoalesceState {
    last_emit: Option<tokio::time::Instant>,
    trailing_scheduled: bool,
}

impl NotifyCoalescer {
    pub(crate) fn new(min_interval: Duration, notify: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            min_interval,
            notify,
            state: Mutex::new(NotifyCoalesceState::default()),
        }
    }

    pub(crate) fn trigger(self: &Arc<Self>) {
        let now = tokio::time::Instant::now();
        let mut deferred_wait = None;
        {
            let mut st = self.state.lock();
            match st.last_emit {
                Some(last) if now.saturating_duration_since(last) < self.min_interval => {
                    if st.trailing_scheduled {
                        return;
                    }
                    st.trailing_scheduled = true;
                    deferred_wait = Some(self.min_interval - now.saturating_duration_since(last));
                }
                _ => st.last_emit = Some(now),
            }
        }
        if let Some(wait) = deferred_wait {
            let this = Arc::clone(self);
            tokio::spawn(async move {
                tokio::time::sleep(wait).await;
                {
                    let mut st = this.state.lock();
                    st.trailing_scheduled = false;
                    st.last_emit = Some(tokio::time::Instant::now());
                }
                (this.notify)();
            });
            return;
        }
        (self.notify)();
    }
}

/// Spawns live Mihomo streams (`/traffic`, `/memory`, `/connections`, `/logs`) that pause when
/// `ui_hibernating` is raised (`/traffic` stays active while the main window, floating capsule,
/// or desktop widget is visible; `/connections` stays active while the desktop widget is
/// visible; `/memory` and `/logs` pause while hibernating).
pub fn spawn_realtime_streams_with_hibernation(
    client: MihomoClient,
    log_level: String,
    snapshot: Arc<RwLock<UiSnapshot>>,
    conn_tracker: Arc<Mutex<ConnectionTracker>>,
    ui_hibernating: Arc<AtomicBool>,
    repaint_notify: Arc<dyn Fn() + Send + Sync>,
) -> RealtimeStreamsGuard {
    spawn_realtime_streams_with_hibernation_and_os_mem(
        client,
        log_level,
        snapshot,
        conn_tracker,
        ui_hibernating,
        Arc::new(AtomicBool::new(false)),
        repaint_notify,
    )
}

/// Like [`spawn_realtime_streams_with_hibernation`], but skips writing `/memory` WebSocket
/// `sample.inuse` into `snapshot.metrics.core_inuse_bytes` whenever `core_os_mem_active` is `true`
/// (meaning the OS Private Working Set sampler is actively reporting the exact OS process memory
/// matching Windows Task Manager / macOS Activity Monitor).
pub fn spawn_realtime_streams_with_hibernation_and_os_mem(
    client: MihomoClient,
    log_level: String,
    snapshot: Arc<RwLock<UiSnapshot>>,
    conn_tracker: Arc<Mutex<ConnectionTracker>>,
    ui_hibernating: Arc<AtomicBool>,
    core_os_mem_active: Arc<AtomicBool>,
    repaint_notify: Arc<dyn Fn() + Send + Sync>,
) -> RealtimeStreamsGuard {
    let (stop_tx, stop_rx) = watch::channel(false);
    // Real-time log/connection bursts can update the snapshot dozens of times per second; share
    // one coalescer to cap root-window repaints at ~5 Hz (one immediate notification when idle,
    // plus one trailing notification at the interval's end). A burst on any stream can delay
    // another stream's notification by at most 200 ms.
    let coalesced_notify = Arc::new(NotifyCoalescer::new(
        Duration::from_millis(200),
        Arc::clone(&repaint_notify),
    ));

    // 1. `/traffic` stream (active when main window, floating capsule, or desktop widget is enabled)
    {
        let endpoint = client.endpoint().clone();
        let snap = Arc::clone(&snapshot);
        let hibernating = Arc::clone(&ui_hibernating);
        let notify = Arc::clone(&coalesced_notify);
        let mut rx = stop_rx.clone();
        tokio::spawn(async move {
            let mut backoff_ms = 1_000u64;
            let should_pause = || {
                let s = snap.read();
                should_pause_traffic_stream(
                    hibernating.load(Ordering::Relaxed),
                    s.app_config.show_floating_window,
                    s.app_config.show_desktop_widget,
                )
            };
            while !*rx.borrow() {
                if should_pause() {
                    while should_pause() && !*rx.borrow() {
                        if wait_or_stopped(&mut rx, Duration::from_millis(400)).await {
                            break;
                        }
                    }
                    backoff_ms = 1_000;
                    continue;
                }

                let started = std::time::Instant::now();
                let _ = run_ws_stream_once(&endpoint, "/traffic", &mut rx, &should_pause, |txt| {
                    if let Ok(sample) = serde_json::from_str::<TrafficSample>(txt) {
                        {
                            let mut guard = snap.write();
                            push_traffic_sample_bounded(&mut guard, sample);
                        }
                        notify.trigger();
                    }
                })
                .await;

                if *rx.borrow() {
                    break;
                }
                if should_pause() {
                    backoff_ms = 1_000;
                    continue;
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

    // 2. `/memory` stream (paused while main window hibernates; yields to OS Private Working Set
    // sampler when `core_os_mem_active` is true so core memory matches Task Manager without flicker)
    {
        let endpoint = client.endpoint().clone();
        let snap = Arc::clone(&snapshot);
        let hibernating = Arc::clone(&ui_hibernating);
        let os_mem_active = Arc::clone(&core_os_mem_active);
        let notify = Arc::clone(&coalesced_notify);
        let mut rx = stop_rx.clone();
        tokio::spawn(async move {
            let mut backoff_ms = 1_000u64;
            let should_pause = || hibernating.load(Ordering::Relaxed);
            while !*rx.borrow() {
                if should_pause() {
                    while should_pause() && !*rx.borrow() {
                        if wait_or_stopped(&mut rx, Duration::from_millis(400)).await {
                            break;
                        }
                    }
                    backoff_ms = 1_000;
                    continue;
                }

                let started = std::time::Instant::now();
                let _ = run_ws_stream_once(&endpoint, "/memory", &mut rx, &should_pause, |txt| {
                    if let Ok(sample) = serde_json::from_str::<MemorySample>(txt) {
                        if !os_mem_active.load(Ordering::Relaxed) {
                            {
                                let mut guard = snap.write();
                                guard.metrics.core_inuse_bytes = sample.inuse;
                            }
                            notify.trigger();
                        }
                    }
                })
                .await;

                if *rx.borrow() {
                    break;
                }
                if should_pause() {
                    backoff_ms = 1_000;
                    continue;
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

    // 3. `/connections` stream with hibernation pause + immediate wake refresh + HTTP polling fallback
    {
        let cli = client.clone();
        let snap = Arc::clone(&snapshot);
        let tracker = Arc::clone(&conn_tracker);
        let hibernating = Arc::clone(&ui_hibernating);
        let notify = Arc::clone(&coalesced_notify);
        let mut rx = stop_rx.clone();
        tokio::spawn(async move {
            let endpoint = cli.endpoint().clone();
            let should_pause = || {
                let s = snap.read();
                should_pause_connections_stream(
                    hibernating.load(Ordering::Relaxed),
                    s.app_config.show_desktop_widget,
                )
            };
            while !*rx.borrow() {
                if should_pause() {
                    while should_pause() && !*rx.borrow() {
                        if wait_or_stopped(&mut rx, Duration::from_millis(400)).await {
                            break;
                        }
                    }
                    if *rx.borrow() {
                        break;
                    }
                    if let Ok(conn_snap) = cli.get_connections().await {
                        {
                            let mut guard = snap.write();
                            apply_connection_snapshot_with_tracker(
                                &tracker,
                                &mut guard,
                                conn_snap,
                                Instant::now(),
                            );
                        }
                        notify.trigger();
                    }
                }

                let ws_res =
                    run_ws_stream_once(&endpoint, "/connections", &mut rx, &should_pause, |txt| {
                        if let Ok(conn_snap) = parse_connection_snapshot_bytes(txt.as_bytes()) {
                            {
                                let mut guard = snap.write();
                                apply_connection_snapshot_with_tracker(
                                    &tracker,
                                    &mut guard,
                                    conn_snap,
                                    Instant::now(),
                                );
                            }
                            notify.trigger();
                        }
                    })
                    .await;

                if *rx.borrow() {
                    break;
                }
                if should_pause() {
                    continue;
                }

                // Fallback poll once via REST before retrying WebSocket
                if ws_res.is_err() {
                    if let Ok(conn_snap) = cli.get_connections().await {
                        {
                            let mut guard = snap.write();
                            apply_connection_snapshot_with_tracker(
                                &tracker,
                                &mut guard,
                                conn_snap,
                                Instant::now(),
                            );
                        }
                        notify.trigger();
                    }
                }

                if wait_or_stopped(&mut rx, Duration::from_millis(1_500)).await {
                    break;
                }
            }
        });
    }

    // 4. `/logs` stream (paused while main window hibernates)
    {
        let endpoint = client.endpoint().clone();
        let snap = Arc::clone(&snapshot);
        let hibernating = Arc::clone(&ui_hibernating);
        let notify = Arc::clone(&coalesced_notify);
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
            let should_pause = || hibernating.load(Ordering::Relaxed);
            while !*rx.borrow() {
                if should_pause() {
                    while should_pause() && !*rx.borrow() {
                        if wait_or_stopped(&mut rx, Duration::from_millis(400)).await {
                            break;
                        }
                    }
                    backoff_ms = 1_000;
                    continue;
                }

                let started = std::time::Instant::now();
                let _ = run_ws_stream_once(&endpoint, &path, &mut rx, &should_pause, |txt| {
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
                        notify.trigger();
                    }
                })
                .await;

                if *rx.borrow() {
                    break;
                }
                if should_pause() {
                    backoff_ms = 1_000;
                    continue;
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

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn upgrade_core_accepts_200_and_204_and_stream_emits_in_completion_order() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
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
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first = req.lines().next().unwrap_or("");
                    if first.starts_with("POST /upgrade ") {
                        let resp = "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = socket.write_all(resp.as_bytes()).await;
                    } else if first.contains("SLOW-NODE") {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                        let body = r#"{"delay":220}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = socket.write_all(resp.as_bytes()).await;
                    } else if first.contains("FAST-NODE") {
                        let body = r#"{"delay":18}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = socket.write_all(resp.as_bytes()).await;
                    }
                });
            }
        });

        let client = MihomoClient::new(IpcEndpoint::Http {
            base_url: format!("http://{addr}"),
            secret: None,
        });

        assert_eq!(
            client.upgrade_core().await.unwrap(),
            CoreUpgradeOutcome::Upgraded
        );

        let (tx, mut rx) = mpsc::unbounded_channel();
        let cli = client.clone();
        let handle = tokio::spawn(async move {
            cli.test_group_nodes_stream(
                vec!["SLOW-NODE".to_string(), "FAST-NODE".to_string()],
                "https://www.gstatic.com/generate_204".to_string(),
                3000,
                4,
                tx,
            )
            .await;
        });

        let mut received = Vec::new();
        while let Some(item) = rx.recv().await {
            received.push(item);
        }
        handle.await.unwrap();
        server.abort();

        assert_eq!(
            received,
            vec![
                ("FAST-NODE".to_string(), Some(18)),
                ("SLOW-NODE".to_string(), Some(220)),
            ],
            "fast node must stream before slow node completes"
        );
    }

    #[tokio::test]
    async fn upgrade_core_recognizes_already_latest_and_avoids_duplicate_error_prefix() {
        use std::sync::atomic::AtomicUsize;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let step = Arc::new(AtomicUsize::new(0));
        let step_srv = Arc::clone(&step);

        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let step_req = Arc::clone(&step_srv);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let Ok(n) = socket.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let idx = step_req.fetch_add(1, Ordering::SeqCst);
                    let (status_line, body) = match idx {
                        0 => (
                            "HTTP/1.1 500 Internal Server Error",
                            r#"{"message":"update error: already using latest version v1.19.35"}"#,
                        ),
                        1 => (
                            "HTTP/1.1 500 Internal Server Error",
                            r#"{"message":"already using latest version alpha-9a8b7c6"}"#,
                        ),
                        2 => (
                            "HTTP/1.1 500 Internal Server Error",
                            r#"{"message":"already using latest version"}"#,
                        ),
                        3 => (
                            "HTTP/1.1 500 Internal Server Error",
                            r#"{"message":"network timeout"}"#,
                        ),
                        _ => ("HTTP/1.1 200 OK", r#"{}"#),
                    };
                    let resp = format!(
                        "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                });
            }
        });

        let client = MihomoClient::new(IpcEndpoint::Http {
            base_url: format!("http://{addr}"),
            secret: None,
        });

        let latest_semver = client.upgrade_core().await.unwrap();
        assert_eq!(
            latest_semver,
            CoreUpgradeOutcome::AlreadyLatest {
                version: Some("v1.19.35".to_string()),
                detail: "update error: already using latest version v1.19.35".to_string(),
            }
        );

        let latest_alpha = client.upgrade_core().await.unwrap();
        assert_eq!(
            latest_alpha,
            CoreUpgradeOutcome::AlreadyLatest {
                version: Some("alpha-9a8b7c6".to_string()),
                detail: "already using latest version alpha-9a8b7c6".to_string(),
            }
        );

        let latest_no_ver = client.upgrade_core().await.unwrap();
        assert_eq!(
            latest_no_ver,
            CoreUpgradeOutcome::AlreadyLatest {
                version: None,
                detail: "already using latest version".to_string(),
            }
        );

        let err = client
            .upgrade_core()
            .await
            .expect_err("real network timeout must fail");
        let err_msg = format!("{err:#}");
        assert!(err_msg.contains("HTTP 500"), "unexpected error: {err_msg}");
        assert!(
            err_msg.contains("network timeout"),
            "unexpected error: {err_msg}"
        );
        assert!(
            !err_msg.contains("Mihomo 内核在线升级失败"),
            "ipc::upgrade_core must not duplicate Chinese prefix: {err_msg}"
        );

        assert_eq!(
            client.upgrade_core().await.unwrap(),
            CoreUpgradeOutcome::Upgraded
        );

        server.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn notify_coalescer_rate_limits_bursts_with_trailing_notify() {
        use std::sync::atomic::AtomicUsize;
        let count = Arc::new(AtomicUsize::new(0));
        let count_cb = Arc::clone(&count);
        let coalescer = Arc::new(NotifyCoalescer::new(
            Duration::from_millis(30),
            Arc::new(move || {
                count_cb.fetch_add(1, Ordering::AcqRel);
            }),
        ));

        coalescer.trigger();
        assert_eq!(
            count.load(Ordering::Acquire),
            1,
            "first trigger must notify immediately"
        );
        for _ in 0..8 {
            coalescer.trigger();
        }
        assert_eq!(
            count.load(Ordering::Acquire),
            1,
            "burst triggers inside the interval must be coalesced"
        );

        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(150)).await;
        tokio::task::yield_now().await;
        assert_eq!(
            count.load(Ordering::Acquire),
            2,
            "exactly one trailing notification must fire after the interval"
        );
        tokio::time::advance(Duration::from_millis(60)).await;
        tokio::task::yield_now().await;
        assert_eq!(
            count.load(Ordering::Acquire),
            2,
            "a single burst must not keep scheduling trailing notifications"
        );

        coalescer.trigger();
        assert_eq!(
            count.load(Ordering::Acquire),
            3,
            "trigger after the interval must notify immediately again"
        );
        coalescer.trigger();
        coalescer.trigger();
        assert_eq!(
            count.load(Ordering::Acquire),
            3,
            "triggers after an immediate notify must be deferred once"
        );
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(30)).await;
        tokio::task::yield_now().await;
        assert_eq!(
            count.load(Ordering::Acquire),
            4,
            "a fresh burst after the previous trailing notify must schedule one new trailing notify"
        );
    }
}
