use anyhow::{anyhow, Context, Result};
use cp_types::{CoreCommand, UiSnapshot};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch};

/// Payload forwarded from a secondary invocation (`clash-macaron` or `clash://install-config?...`)
/// to the primary running instance owning the same `data_dir`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceHandoffPayload {
    pub wake: bool,
    pub deep_link: Option<(String, String)>,
    #[serde(default)]
    pub replace_running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub widget_action: Option<cp_types::WidgetAction>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InstanceEndpointMeta {
    pid: u32,
    port: u16,
    token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WireHandoffRequest {
    token: String,
    payload: InstanceHandoffPayload,
}

/// Outcome of acquiring the per-`data_dir` single-instance guard.
pub enum InstanceAcquireOutcome {
    /// Current process owns the exclusive kernel lock for `data_dir`.
    Primary(PrimaryInstanceGuard),
    /// Another instance already owns `data_dir` and accepted our handoff request.
    ForwardedToRunning,
}

/// RAII guard holding the OS-level exclusive lock on `<data_dir>/single-instance.lock`
/// and managing the authenticated loopback handoff listener.
pub struct PrimaryInstanceGuard {
    metadata_path: PathBuf,
    std_listener: Option<TcpListener>,
    token: String,
    accepting: Arc<AtomicBool>,
    stop_tx: Option<watch::Sender<bool>>,
    // Declared last so `metadata_path` is removed before the kernel lock handle closes on drop.
    _lock_file: File,
}

impl Drop for PrimaryInstanceGuard {
    fn drop(&mut self) {
        self.accepting.store(false, Ordering::Release);
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(true);
        }
        let _ = fs::remove_file(&self.metadata_path);
    }
}

fn try_open_exclusive_lock(lock_path: &Path) -> Result<Option<File>> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const ERROR_SHARING_VIOLATION: i32 = 32;
        const ERROR_LOCK_VIOLATION: i32 = 33;

        match fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .share_mode(0)
            .open(lock_path)
        {
            Ok(file) => Ok(Some(file)),
            Err(err)
                if matches!(
                    err.raw_os_error(),
                    Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
                ) =>
            {
                Ok(None)
            }
            Err(err) => Err(err)
                .with_context(|| format!("failed to open instance lock {}", lock_path.display())),
        }
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        use std::os::unix::io::AsRawFd;

        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(lock_path)
            .with_context(|| format!("failed to open instance lock {}", lock_path.display()))?;

        // SAFETY: `file.as_raw_fd()` is a valid open descriptor; `LOCK_EX | LOCK_NB` acquires a
        // kernel advisory lock that the OS automatically releases upon process termination.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            crate::dirs::preserve_parent_owner_if_root(lock_path);
            Ok(Some(file))
        } else {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::WouldBlock
                || err.raw_os_error() == Some(libc::EWOULDBLOCK)
                || err.raw_os_error() == Some(libc::EAGAIN)
            {
                Ok(None)
            } else {
                Err(err).with_context(|| format!("flock failed on {}", lock_path.display()))
            }
        }
    }
}

fn generate_handoff_token(data_dir: &Path, port: u16) -> String {
    let mut hasher = Sha256::new();
    let now_nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let stack_anchor = &now_nanos as *const u128 as usize;

    hasher.update(std::process::id().to_le_bytes());
    hasher.update(port.to_le_bytes());
    hasher.update(now_nanos.to_le_bytes());
    hasher.update(stack_anchor.to_le_bytes());
    hasher.update(data_dir.to_string_lossy().as_bytes());
    hasher.update(format!("{:?}", Instant::now()).as_bytes());

    #[cfg(unix)]
    {
        use std::io::Read as _;
        let mut os_rand = [0u8; 24];
        if let Ok(mut urandom) = File::open("/dev/urandom") {
            if urandom.read_exact(&mut os_rand).is_ok() {
                hasher.update(os_rand);
            }
        }
    }

    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn write_restricted_endpoint_meta(metadata_path: &Path, meta: &InstanceEndpointMeta) -> Result<()> {
    let serialized = serde_json::to_vec(meta).context("failed to serialize instance metadata")?;
    let tmp_path = metadata_path.with_extension(format!("json.{}.tmp", std::process::id()));

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&tmp_path)
            .with_context(|| format!("failed to create {}", tmp_path.display()))?;
        f.write_all(&serialized)?;
        f.sync_all()?;
        crate::dirs::preserve_parent_owner_if_root(&tmp_path);
    }

    #[cfg(not(unix))]
    {
        let mut f = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&tmp_path)
            .with_context(|| format!("failed to create {}", tmp_path.display()))?;
        f.write_all(&serialized)?;
        f.sync_all()?;
    }

    if let Err(rename_err) = fs::rename(&tmp_path, metadata_path) {
        let _ = fs::remove_file(metadata_path);
        fs::rename(&tmp_path, metadata_path).map_err(|err| {
            let _ = fs::remove_file(&tmp_path);
            anyhow!(
                "failed to publish single-instance metadata {} (initial: {rename_err}): {err}",
                metadata_path.display()
            )
        })?;
    }
    Ok(())
}

fn build_primary_guard(
    data_dir: &Path,
    metadata_path: PathBuf,
    lock_file: File,
) -> Result<PrimaryInstanceGuard> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .context("failed to bind loopback single-instance listener")?;
    listener
        .set_nonblocking(true)
        .context("failed to mark single-instance listener nonblocking")?;
    let port = listener
        .local_addr()
        .context("failed to query single-instance listener port")?
        .port();
    let token = generate_handoff_token(data_dir, port);
    let meta = InstanceEndpointMeta {
        pid: std::process::id(),
        port,
        token: token.clone(),
    };
    write_restricted_endpoint_meta(&metadata_path, &meta)?;

    Ok(PrimaryInstanceGuard {
        metadata_path,
        std_listener: Some(listener),
        token,
        accepting: Arc::new(AtomicBool::new(true)),
        stop_tx: None,
        _lock_file: lock_file,
    })
}

pub(crate) fn try_forward_to_primary(
    metadata_path: &Path,
    payload: &InstanceHandoffPayload,
) -> Result<()> {
    let raw = fs::read_to_string(metadata_path)
        .with_context(|| format!("failed to read {}", metadata_path.display()))?;
    let meta: InstanceEndpointMeta =
        serde_json::from_str(&raw).context("invalid single-instance metadata JSON")?;
    if meta.port == 0 || meta.token.is_empty() {
        anyhow::bail!("incomplete single-instance endpoint metadata");
    }

    let addr = SocketAddr::from(([127, 0, 0, 1], meta.port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(400))
        .with_context(|| format!("failed to connect to primary instance at {addr}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));

    let wire = WireHandoffRequest {
        token: meta.token,
        payload: payload.clone(),
    };
    let mut line = serde_json::to_vec(&wire)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut ack = String::new();
    reader.read_line(&mut ack)?;
    if ack.trim() == "OK" {
        Ok(())
    } else {
        anyhow::bail!(
            "unexpected primary handoff acknowledgement: '{}'",
            ack.trim()
        )
    }
}

/// Acquires the per-`data_dir` single-instance lock, or forwards `payload` (window wake + deep-link
/// subscription URL) to the already-running instance so two controllers never overwrite shared YAML files.
pub fn acquire_or_handoff(
    data_dir: &Path,
    payload: InstanceHandoffPayload,
) -> Result<InstanceAcquireOutcome> {
    fs::create_dir_all(data_dir)
        .with_context(|| format!("failed to create data directory {}", data_dir.display()))?;

    let lock_path = data_dir.join("single-instance.lock");
    let metadata_path = data_dir.join("single-instance.json");

    if let Some(lock_file) = try_open_exclusive_lock(&lock_path)? {
        let guard = build_primary_guard(data_dir, metadata_path, lock_file)?;
        return Ok(InstanceAcquireOutcome::Primary(guard));
    }

    // Elevated replacement launch (`--replace-running`): notify the exiting un-elevated primary
    // to shut down if still active, then wait for it to release `single-instance.lock` instead of
    // handing off and exiting.
    if payload.replace_running {
        let _ = try_forward_to_primary(&metadata_path, &payload);
        for _ in 0..200 {
            if let Some(lock_file) = try_open_exclusive_lock(&lock_path)? {
                let guard = build_primary_guard(data_dir, metadata_path, lock_file)?;
                return Ok(InstanceAcquireOutcome::Primary(guard));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        return Err(anyhow!(
            "timed out waiting for previous Clash Macaron instance to release data directory '{}'",
            data_dir.display()
        ));
    }

    // Another process currently holds `single-instance.lock`. Retry briefly to handle the narrow
    // startup/shutdown window where metadata is just being written or the old owner is exiting.
    for _ in 0..14 {
        if try_forward_to_primary(&metadata_path, &payload).is_ok() {
            return Ok(InstanceAcquireOutcome::ForwardedToRunning);
        }
        if let Some(lock_file) = try_open_exclusive_lock(&lock_path)? {
            let guard = build_primary_guard(data_dir, metadata_path, lock_file)?;
            return Ok(InstanceAcquireOutcome::Primary(guard));
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    Err(anyhow!(
        "another Clash Macaron instance is already active for data directory '{}' (handoff timed out)",
        data_dir.display()
    ))
}

impl PrimaryInstanceGuard {
    /// Marks this primary instance as shutting down so incoming loopback handoff requests
    /// are immediately rejected with `ERR shutting_down` instead of swallowing a relaunch.
    pub fn stop_accepting_handoffs(&self) {
        self.accepting.store(false, Ordering::Release);
    }

    /// Spawns the asynchronous loopback listener on the active Tokio runtime to receive deep links
    /// and focus-wakeup requests from subsequent executable launches.
    pub fn spawn_handoff_server(
        &mut self,
        cmd_tx: mpsc::UnboundedSender<CoreCommand>,
        snapshot: Arc<RwLock<UiSnapshot>>,
        wake_notify: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<()> {
        let Some(std_listener) = self.std_listener.take() else {
            return Ok(());
        };
        let listener = tokio::net::TcpListener::from_std(std_listener)
            .context("failed to register single-instance TcpListener with Tokio")?;
        let expected_token = self.token.clone();
        let accepting_flag = Arc::clone(&self.accepting);
        let (stop_tx, mut stop_rx) = watch::channel(false);
        self.stop_tx = Some(stop_tx);

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break;
                        }
                    }
                    accept_res = listener.accept() => {
                        let Ok((stream, _peer)) = accept_res else {
                            continue;
                        };
                        let token = expected_token.clone();
                        let accepting = Arc::clone(&accepting_flag);
                        let tx = cmd_tx.clone();
                        let snap = Arc::clone(&snapshot);
                        let notify = Arc::clone(&wake_notify);

                        tokio::spawn(async move {
                            let (read_half, mut write_half) = stream.into_split();
                            let limited = read_half.take(16 * 1024);
                            let mut lines = tokio::io::BufReader::new(limited).lines();

                            if !accepting.load(Ordering::Acquire) {
                                // Drain the already-sent request line briefly so closing does not
                                // race an OS TCP RST against our shutdown error response.
                                let _ = tokio::time::timeout(
                                    Duration::from_millis(50),
                                    lines.next_line(),
                                )
                                .await;
                                let _ = write_half.write_all(b"ERR shutting_down\n").await;
                                let _ = write_half.flush().await;
                                let _ = write_half.shutdown().await;
                                return;
                            }

                            let Ok(Ok(Some(raw_line))) =
                                tokio::time::timeout(Duration::from_secs(2), lines.next_line()).await
                            else {
                                return;
                            };

                            if !accepting.load(Ordering::Acquire) {
                                let _ = write_half.write_all(b"ERR shutting_down\n").await;
                                let _ = write_half.flush().await;
                                let _ = write_half.shutdown().await;
                                return;
                            }

                            let Ok(req) = serde_json::from_str::<WireHandoffRequest>(&raw_line) else {
                                let _ = write_half.write_all(b"ERR_INVALID\n").await;
                                return;
                            };

                            if req.token != token {
                                let _ = write_half.write_all(b"ERR_AUTH\n").await;
                                return;
                            };

                            if req.payload.replace_running {
                                let _ = tx.send(CoreCommand::Shutdown);
                                snap.write().quit_requested = true;
                                notify();
                            } else {
                                let has_deep_link = req.payload.deep_link.is_some();
                                if let Some((name, url)) = req.payload.deep_link {
                                    let _ = tx.send(CoreCommand::AddRemoteProfile { name, url });
                                }
                                let action_wakes = if let Some(action) = req.payload.widget_action {
                                    let wakes = action.wakes_main_window();
                                    let _ = tx.send(CoreCommand::ExecuteWidgetAction(action));
                                    wakes
                                } else {
                                    false
                                };
                                if req.payload.wake || has_deep_link || action_wakes {
                                    snap.write().show_window_requested = true;
                                    notify();
                                }
                            }

                            let _ = write_half.write_all(b"OK\n").await;
                            let _ = write_half.flush().await;
                        });
                    }
                }
            }
        });

        Ok(())
    }
}
