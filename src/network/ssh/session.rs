use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

use super::known_hosts::{self, HostKeyStatus};

use winit::event_loop::EventLoopProxy;

#[derive(Clone)]
pub struct SshConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: AuthMethod,
}

impl SshConfig {
    pub fn display_name(&self) -> String {
        format!("{}@{}:{}", self.user, self.host, self.port)
    }

    /// Zeroize any in-memory plaintext password and shrink its heap buffer so
    /// credentials do not linger in `SshConfig` for the session lifetime.
    pub fn redact_secrets(&mut self) {
        if let AuthMethod::Password(ref mut pw) = self.auth {
            zeroize_string(pw);
        }
    }
}

#[derive(Clone)]
#[allow(dead_code)]
pub enum AuthMethod {
    Password(String),
    KeyFile(PathBuf),
    Agent,
}

impl Drop for AuthMethod {
    fn drop(&mut self) {
        if let AuthMethod::Password(ref mut pw) = self {
            zeroize_string(pw);
        }
    }
}

fn zeroize_string(s: &mut String) {
    // Safety: writing 0x00 bytes preserves UTF-8 validity; volatile writes +
    // compiler_fence prevent dead-store elimination prior to deallocation.
    let bytes = unsafe { s.as_bytes_mut() };
    for b in bytes.iter_mut() {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
    s.clear();
    s.shrink_to_fit();
}

#[derive(Debug)]
#[allow(dead_code)]
pub enum SessionStatus {
    Connected,
    Disconnected,
    Error(String),
}

#[derive(Debug)]
pub enum SshError {
    Connection(String),
    Auth(String),
    Channel(String),
    Io(std::io::Error),
}

impl std::fmt::Display for SshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SshError::Connection(msg) => write!(f, "connection: {msg}"),
            SshError::Auth(msg) => write!(f, "auth: {msg}"),
            SshError::Channel(msg) => write!(f, "channel: {msg}"),
            SshError::Io(e) => write!(f, "io: {e}"),
        }
    }
}

impl From<std::io::Error> for SshError {
    fn from(e: std::io::Error) -> Self {
        SshError::Io(e)
    }
}

/// Question for the user: this host's key is not in known_hosts. The
/// connection thread waits on `reply` (`true` = trust and connect).
pub struct HostKeyPrompt {
    pub host: String,
    pub port: u16,
    pub key_type: String,
    /// `SHA256:...`
    pub fingerprint: String,
    /// known_hosts already has other key types for this host.
    pub other_keys_known: bool,
    pub reply: tokio::sync::oneshot::Sender<bool>,
}

/// How long the user has to answer a host-key prompt.
const PROMPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

/// An SSH session that mirrors the local `Pty` interface.
#[allow(dead_code)]
pub struct SshPty {
    cmd_tx: tokio::sync::mpsc::UnboundedSender<SshCommand>,
    /// Bounded async channel so `read_loop` yields cooperatively on backpressure
    /// instead of blocking the single-threaded Tokio runtime (which would freeze
    /// `write_loop`, resize, Close, and keepalives).
    data_rx: Mutex<tokio::sync::mpsc::Receiver<Vec<u8>>>,
    pub status: SessionStatus,
    pub config: SshConfig,
    _thread: thread::JoinHandle<()>,
}

enum SshCommand {
    Write(Vec<u8>),
    Resize(u32, u32),
    Close,
}

impl SshPty {
    pub fn connect(
        config: SshConfig,
        cols: u16,
        rows: u16,
        proxy: EventLoopProxy<()>,
        prompts: mpsc::Sender<HostKeyPrompt>,
    ) -> Result<Self, SshError> {
        // Bounded like the local PTY's channel (pty.rs): when the UI thread
        // stalls, `read_loop` awaits channel capacity asynchronously so
        // `write_loop` (Ctrl-C, resize, Close) and keepalives stay responsive.
        let (data_tx, data_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel::<SshCommand>();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), SshError>>(1);

        let stored_config = SshConfig {
            host: config.host.clone(),
            port: config.port,
            user: config.user.clone(),
            auth: match &config.auth {
                AuthMethod::Password(_) => AuthMethod::Password(String::new()),
                AuthMethod::KeyFile(p) => AuthMethod::KeyFile(p.clone()),
                AuthMethod::Agent => AuthMethod::Agent,
            },
        };
        let cfg = config;
        let awaiting = Arc::new(AtomicBool::new(false));
        let awaiting_t = awaiting.clone();
        let handle = thread::Builder::new()
            .name("ssh-session".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = ready_tx.try_send(Err(SshError::Io(e)));
                        return;
                    }
                };
                rt.block_on(ssh_main(cfg, cols, rows, data_tx, cmd_rx, proxy, ready_tx, prompts, awaiting_t));
            })
            .map_err(SshError::Io)?;

        // 30 s of network time; time spent waiting for the user to answer the
        // host-key prompt does not count.
        let tick = std::time::Duration::from_millis(250);
        let mut waited = std::time::Duration::ZERO;
        let ready = loop {
            match ready_rx.recv_timeout(tick) {
                Ok(r) => break r,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if !awaiting.load(Ordering::Relaxed) {
                        waited += tick;
                    }
                    if waited >= std::time::Duration::from_secs(30) {
                        break Err(SshError::Connection("connection timeout".into()));
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    break Err(SshError::Connection("connection thread ended".into()));
                }
            }
        };
        match ready {
            Ok(()) => Ok(Self {
                cmd_tx,
                data_rx: Mutex::new(data_rx),
                status: SessionStatus::Connected,
                config: stored_config,
                _thread: handle,
            }),
            Err(e) => Err(e),
        }
    }

    pub fn try_read(&self) -> Option<Vec<u8>> {
        self.data_rx.lock().ok()?.try_recv().ok()
    }

    pub fn write(&mut self, data: &[u8]) {
        let _ = self.cmd_tx.send(SshCommand::Write(data.to_vec()));
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let _ = self.cmd_tx.send(SshCommand::Resize(cols as u32, rows as u32));
    }
}

impl Drop for SshPty {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(SshCommand::Close);
    }
}

// ── Async internals ──

fn persist_trusted_host_key(
    host: &str,
    port: u16,
    pk: &russh::keys::PublicKey,
    path: Option<&std::path::Path>,
) -> Result<(), String> {
    match path {
        Some(p) => known_hosts::learn(host, port, pk, p).map_err(|e| {
            format!(
                "could not record host key for {host}:{port} in {} ({e}). Connection refused.",
                p.display()
            )
        }),
        None => Err(format!(
            "cannot record host key for {host}:{port}: HOME directory is unset. Connection refused."
        )),
    }
}

struct Handler {
    host: String,
    port: u16,
    prompts: mpsc::Sender<HostKeyPrompt>,
    proxy: EventLoopProxy<()>,
    /// True while the user is looking at the host-key prompt.
    awaiting: Arc<AtomicBool>,
    /// Why the key was refused (surfaced as the connection error).
    refusal: Arc<Mutex<Option<String>>>,
}

impl russh::client::Handler for Handler {
    type Error = russh::Error;

    fn check_server_key(
        &mut self,
        key: &russh::keys::PublicKeyOrCertificate,
    ) -> impl std::future::Future<Output = Result<bool, Self::Error>> + Send {
        // Certificates are verified by their embedded host key.
        let pk: russh::keys::PublicKey = match key {
            russh::keys::PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            russh::keys::PublicKeyOrCertificate::Certificate(c) => russh::keys::PublicKey::from(c.public_key().clone()),
        };
        let (host, port) = (self.host.clone(), self.port);
        let path = known_hosts::known_hosts_path();
        let status = match &path {
            Some(p) => known_hosts::check(&host, port, &pk, p),
            None => HostKeyStatus::Unreadable(
                "HOME directory is unset; refusing to read relative .ssh/known_hosts".into(),
            ),
        };
        let prompts = self.prompts.clone();
        let proxy = self.proxy.clone();
        let awaiting = self.awaiting.clone();
        let refusal = self.refusal.clone();
        async move {
            let refuse = |msg: String| {
                log::error!("SSH: {msg}");
                if let Ok(mut r) = refusal.lock() {
                    *r = Some(msg);
                }
                Ok(false)
            };
            let path_disp = path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "<unset HOME>/.ssh/known_hosts".into());
            match status {
                HostKeyStatus::Known => Ok(true),
                HostKeyStatus::Mismatch { .. } => refuse(format!(
                    "WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED for {host}:{port}! \
                     The {} key ({}) differs from the one recorded in {}. \
                     Someone may be eavesdropping on you (man-in-the-middle). Connection refused; \
                     if the host was legitimately reinstalled, remove that line and reconnect.",
                    known_hosts::key_type(&pk),
                    known_hosts::fingerprint(&pk),
                    path_disp,
                )),
                HostKeyStatus::Unreadable(e) => refuse(format!(
                    "cannot verify host key for {host}:{port}: {} is unreadable ({e}). Connection refused.",
                    path_disp
                )),
                HostKeyStatus::Unknown { other_keys } => {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    let prompt = HostKeyPrompt {
                        host: host.clone(),
                        port,
                        key_type: known_hosts::key_type(&pk),
                        fingerprint: known_hosts::fingerprint(&pk),
                        other_keys_known: other_keys,
                        reply: tx,
                    };
                    if prompts.send(prompt).is_err() {
                        return refuse(format!("unknown host key for {host}:{port} and nobody to ask. Connection refused."));
                    }
                    awaiting.store(true, Ordering::Relaxed);
                    let _ = proxy.send_event(());
                    let answer = tokio::time::timeout(PROMPT_TIMEOUT, rx).await;
                    awaiting.store(false, Ordering::Relaxed);
                    match answer {
                        Ok(Ok(true)) => match persist_trusted_host_key(&host, port, &pk, path.as_deref()) {
                            Ok(()) => Ok(true),
                            Err(msg) => refuse(msg),
                        },
                        _ => refuse(format!("host key for {host}:{port} was not trusted. Connection cancelled.")),
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn ssh_main(
    config: SshConfig,
    cols: u16,
    rows: u16,
    data_tx: tokio::sync::mpsc::Sender<Vec<u8>>,
    cmd_rx: tokio::sync::mpsc::UnboundedReceiver<SshCommand>,
    proxy: EventLoopProxy<()>,
    ready_tx: mpsc::SyncSender<Result<(), SshError>>,
    prompts: mpsc::Sender<HostKeyPrompt>,
    awaiting: Arc<AtomicBool>,
) {
    if let Err(e) = ssh_run(config, cols, rows, data_tx, cmd_rx, proxy, &ready_tx, prompts, awaiting).await {
        log::error!("SSH: {e}");
        let _ = ready_tx.try_send(Err(e));
    }
}

#[allow(clippy::too_many_arguments)]
async fn ssh_run(
    mut config: SshConfig,
    cols: u16,
    rows: u16,
    data_tx: tokio::sync::mpsc::Sender<Vec<u8>>,
    mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<SshCommand>,
    proxy: EventLoopProxy<()>,
    ready_tx: &mpsc::SyncSender<Result<(), SshError>>,
    prompts: mpsc::Sender<HostKeyPrompt>,
    awaiting: Arc<AtomicBool>,
) -> Result<(), SshError> {
    let ssh_cfg = Arc::new(russh::client::Config {
        inactivity_timeout: Some(std::time::Duration::from_secs(120)),
        keepalive_interval: Some(std::time::Duration::from_secs(15)),
        ..Default::default()
    });

    log::info!("SSH: connecting to {}", config.display_name());
    let refusal = Arc::new(Mutex::new(None));
    let handler = Handler {
        host: config.host.clone(),
        port: config.port,
        prompts,
        proxy: proxy.clone(),
        awaiting: awaiting.clone(),
        refusal: refusal.clone(),
    };
    // The connect future has no timeout of its own: to an unreachable host it
    // parks this thread (and its socket) for the OS TCP timeout and beyond.
    // Budget it to the same 30 s of network time the UI wait loop allows;
    // dropping the future aborts the attempt and frees both. Time spent in
    // the host-key prompt does not count (the user gets PROMPT_TIMEOUT).
    let host_owned = config.host.clone();
    let port = config.port;
    let mut handle = {
        let connect = russh::client::connect(ssh_cfg, (host_owned.as_str(), port), handler);
        tokio::pin!(connect);
        let tick = std::time::Duration::from_millis(250);
        let mut waited = std::time::Duration::ZERO;
        loop {
            match tokio::time::timeout(tick, &mut connect).await {
                Ok(result) => {
                    let handle = result.map_err(|e| {
                        // A refused host key surfaces as a generic protocol error; show why.
                        match refusal.lock().ok().and_then(|mut r| r.take()) {
                            Some(reason) => SshError::Connection(reason),
                            None => SshError::Connection(e.to_string()),
                        }
                    });
                    break handle?;
                }
                Err(_) => {
                    if !awaiting.load(Ordering::Relaxed) {
                        waited += tick;
                    }
                    if waited >= std::time::Duration::from_secs(30) {
                        return Err(SshError::Connection("connection timeout".into()));
                    }
                }
            }
        }
    };

    let auth_res = authenticate(&mut handle, &config).await;
    config.redact_secrets();
    auth_res?;
    log::info!("SSH: authenticated as {}", config.user);

    let channel = handle
        .channel_open_session()
        .await
        .map_err(|e| SshError::Channel(e.to_string()))?;
    channel
        .request_pty(false, "xterm-256color", cols as u32, rows as u32, 0, 0, &[])
        .await
        .map_err(|e| SshError::Channel(e.to_string()))?;
    channel
        .request_shell(false)
        .await
        .map_err(|e| SshError::Channel(e.to_string()))?;

    log::info!("SSH: shell opened ({}x{})", cols, rows);
    let _ = ready_tx.send(Ok(()));

    let (mut reader, writer) = channel.split();

    let write_loop = async {
        while let Some(cmd) = cmd_rx.recv().await {
            match cmd {
                SshCommand::Write(data) => {
                    if writer.data_bytes(bytes::Bytes::from(data)).await.is_err() {
                        break;
                    }
                }
                SshCommand::Resize(c, r) => {
                    let _ = writer.window_change(c, r, 0, 0).await;
                }
                SshCommand::Close => break,
            }
        }
    };

    let read_loop = async {
        loop {
            match reader.wait().await {
                Some(russh::ChannelMsg::Data { data }) => {
                    // Yields asynchronously while the bounded channel is full,
                    // keeping `write_loop` (Ctrl-C, resize, Close) responsive.
                    if data_tx.send(data.to_vec()).await.is_err() { break; }
                    let _ = proxy.send_event(());
                }
                Some(russh::ChannelMsg::ExtendedData { data, .. }) => {
                    if data_tx.send(data.to_vec()).await.is_err() { break; }
                    let _ = proxy.send_event(());
                }
                Some(russh::ChannelMsg::Eof) | None => break,
                _ => {}
            }
        }
    };

    tokio::select! {
        _ = write_loop => {}
        _ = read_loop => {}
    }

    // Best-effort goodbye: on a dead socket the disconnect can stall until
    // the inactivity timeout (2 min) releases it. 5 s is ample for a healthy
    // peer; after that we drop the handle and let the runtime close the
    // socket, so the thread ends promptly instead of lingering.
    let goodbye = handle.disconnect(russh::Disconnect::ByApplication, "", "");
    if tokio::time::timeout(std::time::Duration::from_secs(5), goodbye).await.is_err() {
        log::warn!("SSH: disconnect not acknowledged within 5s; dropping the connection");
    }
    drop(handle);
    log::info!("SSH: disconnected");
    Ok(())
}

async fn authenticate(
    handle: &mut russh::client::Handle<Handler>,
    config: &SshConfig,
) -> Result<(), SshError> {
    match &config.auth {
        AuthMethod::KeyFile(path) => auth_with_key(handle, &config.user, path).await,
        AuthMethod::Password(pw) => {
            let r = handle
                .authenticate_password(&config.user, pw)
                .await
                .map_err(|e| SshError::Auth(e.to_string()))?;
            if r.success() { Ok(()) } else { Err(SshError::Auth("password rejected".into())) }
        }
        AuthMethod::Agent => {
            #[cfg(unix)]
            {
                match auth_with_ssh_agent(handle, &config.user).await {
                    Ok(true) => return Ok(()),
                    Ok(false) => log::debug!("SSH: agent had no accepted identity; trying ~/.ssh keys"),
                    Err(e) => log::debug!("SSH: agent unavailable ({e}); falling back to ~/.ssh keys"),
                }
            }
            for path in default_key_paths() {
                if !path.exists() { continue; }
                if auth_with_key(handle, &config.user, &path).await.is_ok() {
                    return Ok(());
                }
            }
            Err(SshError::Auth("SSH agent and ~/.ssh/ keys were rejected (ensure ssh-agent has your key loaded)".into()))
        }
    }
}

#[cfg(unix)]
async fn auth_with_ssh_agent(
    handle: &mut russh::client::Handle<Handler>,
    user: &str,
) -> Result<bool, SshError> {
    use russh::keys::agent::client::AgentClient;
    let mut agent = AgentClient::connect_env()
        .await
        .map_err(|e| SshError::Auth(format!("ssh-agent connect: {e}")))?;
    let identities = agent
        .request_identities()
        .await
        .map_err(|e| SshError::Auth(format!("ssh-agent identities: {e}")))?;
    if identities.is_empty() {
        return Ok(false);
    }
    let rsa_hash = handle
        .best_supported_rsa_hash()
        .await
        .map_err(|e| SshError::Auth(e.to_string()))?
        .flatten();
    for id in identities {
        let pubkey = id.public_key().into_owned();
        let hash = if pubkey.algorithm().is_rsa() { rsa_hash } else { None };
        match handle.authenticate_publickey_with(user, pubkey, hash, &mut agent).await {
            Ok(res) if res.success() => {
                log::info!("SSH: authenticated via ssh-agent");
                return Ok(true);
            }
            Ok(_) => continue,
            Err(e) => {
                log::debug!("SSH: agent identity sign failed: {e}");
                continue;
            }
        }
    }
    Ok(false)
}

async fn auth_with_key(
    handle: &mut russh::client::Handle<Handler>,
    user: &str,
    path: &PathBuf,
) -> Result<(), SshError> {
    let key = russh::keys::load_secret_key(path, None)
        .map_err(|e| SshError::Auth(format!("load {}: {e}", path.display())))?;
    let hash = handle
        .best_supported_rsa_hash()
        .await
        .map_err(|e| SshError::Auth(e.to_string()))?
        .flatten();
    let r = handle
        .authenticate_publickey(user, russh::keys::PrivateKeyWithHashAlg::new(Arc::new(key), hash))
        .await
        .map_err(|e| SshError::Auth(e.to_string()))?;
    if r.success() { Ok(()) } else { Err(SshError::Auth(format!("{} rejected", path.display()))) }
}

fn default_key_paths() -> Vec<PathBuf> {
    default_key_paths_from_home(dirs::home_dir())
}

fn default_key_paths_from_home(home: Option<PathBuf>) -> Vec<PathBuf> {
    let Some(ssh_dir) = home
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.join(".ssh"))
    else {
        return Vec::new();
    };
    vec![
        ssh_dir.join("id_ed25519"),
        ssh_dir.join("id_ecdsa"),
        ssh_dir.join("id_rsa"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn async_data_backpressure_does_not_block_write_loop_in_single_thread_rt() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let (data_tx, _data_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(2);
            let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<SshCommand>();

            // Fill the bounded data channel so the next send must await.
            data_tx.send(vec![1]).await.unwrap();
            data_tx.send(vec![2]).await.unwrap();
            cmd_tx.send(SshCommand::Close).unwrap();

            let read_loop = async {
                let _ = data_tx.send(vec![3]).await;
            };
            let write_loop = async {
                while let Some(cmd) = cmd_rx.recv().await {
                    if matches!(cmd, SshCommand::Close) {
                        break;
                    }
                }
            };

            let res = tokio::time::timeout(std::time::Duration::from_millis(200), async {
                tokio::select! {
                    _ = read_loop => "read",
                    _ = write_loop => "write",
                }
            })
            .await
            .expect("write_loop must not be starved by full data_tx");
            assert_eq!(res, "write");
        });
    }

    #[test]
    fn config_display_name_formats_user_host_port() {
        let cfg = SshConfig {
            host: "example.com".into(),
            port: 2222,
            user: "alice".into(),
            auth: AuthMethod::Agent,
        };
        assert_eq!(cfg.display_name(), "alice@example.com:2222");
    }

    #[test]
    fn default_key_paths_returns_empty_when_home_missing_or_empty() {
        assert!(default_key_paths_from_home(None).is_empty());
        assert!(default_key_paths_from_home(Some(PathBuf::new())).is_empty());
        let paths = default_key_paths_from_home(Some(PathBuf::from("/home/alice")));
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/home/alice/.ssh/id_ed25519"),
                PathBuf::from("/home/alice/.ssh/id_ecdsa"),
                PathBuf::from("/home/alice/.ssh/id_rsa"),
            ]
        );
        assert!(paths.iter().all(|p| p.is_absolute()));
    }

    #[test]
    fn redact_secrets_zeroizes_and_clears_password_in_place() {
        let mut cfg = SshConfig {
            host: "example.com".into(),
            port: 22,
            user: "alice".into(),
            auth: AuthMethod::Password("s3cr3t-p@ssw0rd!".into()),
        };
        cfg.redact_secrets();
        match &cfg.auth {
            AuthMethod::Password(pw) => {
                assert!(pw.is_empty());
                assert_eq!(pw.capacity(), 0);
            }
            _ => panic!("expected Password variant"),
        }
    }

    #[test]
    fn persist_trusted_host_key_fails_closed_when_learn_errors() {
        let pk = russh::keys::parse_public_key_base64(
            "AAAAC3NzaC1lZDI1NTE5AAAAIAosITxL2LkDCNXUgylBm4oj5v+6gHVNBvcE0qHeUmOn",
        )
        .unwrap();
        assert!(persist_trusted_host_key("example.com", 22, &pk, None).is_err());

        // Passing a directory as the target file path forces learn() to fail; must return Err.
        let dir = std::env::temp_dir().join(format!("rift-ssh-learn-fail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(persist_trusted_host_key("example.com", 22, &pk, Some(&dir)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
