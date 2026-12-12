// target.rs — persistent install target (device host + serial).
//
// The device is often NOT attached to the build machine (remote build server +
// USB device on the workstation). `hvolt device connect <ip:port>` records the
// target in ~/.hvolt/config.json so subsequent builds know where to install:
//
//   hvolt run                     # after the build, push+launch to the target
//
// Two transports:
//   - local: hdc on this machine reaches the device (USB or TCP via `hdc tconn`)
//   - remote: host field is "user@ip" — the signed HAP is scp'ed there and
//     `hdc install` runs on that machine (its own ~/.hvolt supplies hdc + udid)

// The `remote_*` helpers below drive the ssh/scp deploy path to a host that
// holds the device. Installs now go through the native hdc transport
// (`hdc_proto::install`), so nothing calls them yet; they are kept rather than
// deleted because that topology is still the one for machines that cannot
// reach the device directly.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use crate::sdk::manage as sdk;

/// Resolve the install target: explicit device argument wins, then the
/// persisted `device_target` from the global config. Never spawns hdc: a USB
/// serial is used directly by the native transport, a TCP address directly by
/// the wire protocol.
pub fn resolve_target(cli_device: Option<&str>) -> Result<String, String> {
    if let Some(d) = cli_device {
        return Ok(d.to_string());
    }
    let cfg = sdk::load_global_config();
    if cfg.device_target.is_empty() {
        Err(
            "no install target: connect a device or run `hvolt device connect <serial|ip:port>`"
                .to_string(),
        )
    } else {
        Ok(cfg.device_target.clone())
    }
}

/// Connect a TCP device and persist it as the install target.
///
/// The native transport speaks hdc directly, so "connect" is only a reachability
/// probe plus persisting the address: no `hdc tconn` and no hdc binary.
pub fn connect_and_save(addr: &str) -> Result<(), String> {
    crate::device::devtools::sh_line_at(addr, "bm get -u", std::time::Duration::from_secs(20))
        .map_err(|e| format!("device {addr} not reachable: {e}"))?;
    let mut cfg = sdk::load_global_config();
    cfg.device_target = addr.to_string();
    sdk::save_global_config(&cfg)?;
    println!(
        "✓ Install target set: {} (saved to ~/.hvolt/config.json)",
        addr
    );
    Ok(())
}

// ─── cross-machine install (build host ≠ device host) ─────────────

/// hvolt's dedicated device-channel key (generated on demand by `device remote`).
pub(crate) fn device_key_path() -> PathBuf {
    sdk::home_dir().join(".hvolt").join("device_ed25519")
}

/// Split "user@host[:port]" into (target, port-or-None).
pub(crate) fn split_host_port(spec: &str) -> (String, Option<u16>) {
    // only split on the LAST colon, and only if numeric (ipv6-safe enough for configs)
    match spec.rsplit_once(':') {
        Some((rest, p)) if p.parse::<u16>().is_ok() => (rest.to_string(), Some(p.parse().unwrap())),
        _ => (spec.to_string(), None),
    }
}

// ─── in-process SSH/SFTP transport (russh) ───────────────────────
//
// Everything above that mentions scp/ssh used to be an argv builder for the
// platform binaries. The transport is now in-process:
//
//   * `ssh_run` opens one session channel and folds stdout, stderr and the
//     remote exit status back into a `std::process::Output`;
//   * `scp_upload` / `scp_download` move files over SFTP in chunks across a
//     bounded pool of independent TCP connections;
//   * the server host key is always checked against ~/.ssh/known_hosts --
//     there is no switch that turns the check off;
//   * keys come from ~/.hvolt/device_ed25519, IdentityFile entries in
//     ~/.ssh/config, ssh-agent identities, then ~/.ssh/id_*.
//
// Congestion control belongs to the kernel: each connection is a plain
// tokio TcpStream with TCP_NODELAY, and there is no application-level
// AIMD/BBR shaping.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use russh::client::{self, Handle};
use russh::keys::{check_known_hosts_path, load_secret_key, PrivateKeyWithHashAlg};
use russh_sftp::client::rawsession::{Limits, RawSftpSession};
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use sha2::{Digest, Sha256};

/// Budget for TCP connect + key exchange + authentication of one connection.
const SSH_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Chunk used when the server does not advertise limits@openssh.com.
const DEFAULT_CHUNK: u64 = 32 * 1024;
/// Hard upper bound for one chunk, with or without server limits.
const MAX_CHUNK: u64 = 1024 * 1024;
/// Room reserved in an SFTP packet for its header, id and handle.
const PACKET_HEADROOM: u64 = 64;
/// Write + read-back attempts for one chunk before the transfer fails.
const CHUNK_ATTEMPTS: usize = 3;
/// OpenSSH sshd defaults MaxSessions to 10.
const DEFAULT_MAX_SESSIONS: usize = 10;
/// File descriptors kept free for the rest of hvolt.
const FD_RESERVE: u64 = 32;
/// One worker holds one TCP socket and one local file handle.
const FD_PER_WORKER: u64 = 2;
/// Ceiling for the pool regardless of the rlimit.
const FD_BUDGET_CAP: usize = 32;

/// Transport errors that are not plain `russh::Error`s (host-key policy).
#[derive(Debug)]
enum ClientError {
    Ssh(russh::Error),
    HostKey(String),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::Ssh(e) => f.write_str(&format!("ssh: {e}")),
            ClientError::HostKey(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ClientError {}

impl From<russh::Error> for ClientError {
    fn from(error: russh::Error) -> Self {
        ClientError::Ssh(error)
    }
}

/// Host-key policy: the presented key must match ~/.ssh/known_hosts.
/// An unknown host, or a changed key for a known host, aborts the connection.
struct HostKeyCheck {
    host: String,
    port: u16,
    known_hosts: PathBuf,
}

impl client::Handler for HostKeyCheck {
    type Error = ClientError;

    async fn check_server_key(
        &mut self,
        server_public_key: &russh::keys::PublicKey,
    ) -> Result<bool, Self::Error> {
        match check_known_hosts_path(&self.host, self.port, server_public_key, &self.known_hosts) {
            Ok(true) => Ok(true),
            Ok(false) => Err(ClientError::HostKey(format!(
                "host key for {}:{} is not in {}; add it with `ssh-keyscan -p {} {} >> {}` after verifying the fingerprint out of band",
                self.host,
                self.port,
                self.known_hosts.display(),
                self.port,
                self.host,
                self.known_hosts.display()
            ))),
            Err(error) => Err(ClientError::HostKey(format!(
                "host key check for {}:{} against {} failed: {error}",
                self.host,
                self.port,
                self.known_hosts.display()
            ))),
        }
    }
}

/// A parsed `user@host[:port]` target plus the matching ~/.ssh/config entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SshSpec {
    pub user: String,
    pub host: String,
    pub port: u16,
    /// IdentityFile entries from ~/.ssh/config, tilde-expanded.
    pub identity_files: Vec<PathBuf>,
    /// ProxyJump / ProxyCommand from ~/.ssh/config, reported as unsupported.
    pub proxy: Option<String>,
}

impl SshSpec {
    pub(crate) fn parse(spec: &str) -> Result<Self, String> {
        let (user, host, port) = split_spec(spec)?;
        let config = ssh_config_for(&host);
        let host = config.hostname.clone().unwrap_or(host);
        Ok(SshSpec {
            user: user.or(config.user).unwrap_or_else(default_user),
            host,
            port: port.or(config.port).unwrap_or(22),
            identity_files: config.identity_files,
            proxy: config.proxy,
        })
    }

    fn label(&self) -> String {
        format!("{}@{}:{}", self.user, self.host, self.port)
    }
}

#[derive(Debug, Default, Clone)]
struct SshConfigHost {
    hostname: Option<String>,
    user: Option<String>,
    port: Option<u16>,
    identity_files: Vec<PathBuf>,
    proxy: Option<String>,
}

fn split_spec(spec: &str) -> Result<(Option<String>, String, Option<u16>), String> {
    let raw = spec.trim();
    if raw.is_empty() {
        return Err("ssh target is empty".to_string());
    }
    let raw = raw.strip_prefix("ssh://").unwrap_or(raw);
    let (user, rest) = match raw.rsplit_once('@') {
        Some((user, rest)) if !user.is_empty() => (Some(user.to_string()), rest),
        _ => (None, raw),
    };
    if rest.is_empty() {
        return Err(format!("ssh target {spec:?} has no host"));
    }
    let (host, port) = if rest.starts_with('[') {
        split_host_port(rest)
    } else if rest.parse::<std::net::Ipv6Addr>().is_ok() {
        (rest.to_string(), None)
    } else {
        split_host_port(rest)
    };
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    if host.is_empty() {
        return Err(format!("ssh target {spec:?} has no host"));
    }
    Ok((user, host, port))
}

fn default_user() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "root".to_string())
}

fn known_hosts_path() -> PathBuf {
    sdk::home_dir().join(".ssh").join("known_hosts")
}

fn ssh_config_for(alias: &str) -> SshConfigHost {
    let path = sdk::home_dir().join(".ssh").join("config");
    match std::fs::read_to_string(path) {
        Ok(text) => parse_ssh_config(&alias.to_ascii_lowercase(), &text),
        Err(_) => SshConfigHost::default(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConfigBlock {
    Global,
    Hosts,
    Skip,
}

fn parse_ssh_config(host: &str, text: &str) -> SshConfigHost {
    let mut config = SshConfigHost::default();
    let mut block = ConfigBlock::Global;
    let mut patterns: Vec<String> = Vec::new();
    for raw in text.lines() {
        let line = strip_ssh_comment(raw);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (key, value) = split_ssh_directive(line);
        let key = key.to_ascii_lowercase();
        if key == "host" {
            patterns = value
                .split_whitespace()
                .map(|pattern| pattern.to_ascii_lowercase())
                .collect();
            block = ConfigBlock::Hosts;
            continue;
        }
        if key == "match" {
            block = ConfigBlock::Skip;
            continue;
        }
        let applies = match block {
            ConfigBlock::Global => true,
            ConfigBlock::Hosts => ssh_host_matches(host, &patterns),
            ConfigBlock::Skip => false,
        };
        if !applies {
            continue;
        }
        let value = unquote_ssh_value(value.trim());
        match key.as_str() {
            "hostname" => {
                if config.hostname.is_none() && !value.is_empty() {
                    config.hostname = Some(value.to_string());
                }
            }
            "user" => {
                if config.user.is_none() && !value.is_empty() {
                    config.user = Some(value.to_string());
                }
            }
            "port" => {
                if config.port.is_none() {
                    if let Ok(port) = value.parse::<u16>() {
                        if port > 0 {
                            config.port = Some(port);
                        }
                    }
                }
            }
            "identityfile" => {
                if !value.is_empty() {
                    config.identity_files.push(expand_local_tilde(value));
                }
            }
            "proxyjump" | "proxycommand" if config.proxy.is_none() && !value.is_empty() => {
                config.proxy = Some(format!("{key} {value}"));
            }
            _ => {}
        }
    }
    config
}

fn strip_ssh_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut quote: Option<u8> = None;
    for (index, &byte) in bytes.iter().enumerate() {
        match quote {
            Some(open) => {
                if byte == open {
                    quote = None;
                }
            }
            None => {
                if byte == b'"' {
                    quote = Some(byte);
                } else if byte == b'#' {
                    return &line[..index];
                }
            }
        }
    }
    line
}

fn split_ssh_directive(line: &str) -> (String, String) {
    let mut parts = line.splitn(2, |c: char| c.is_whitespace() || c == '=');
    let key = parts.next().unwrap_or("").to_string();
    let value = parts
        .next()
        .unwrap_or("")
        .trim_start_matches(|c: char| c.is_whitespace() || c == '=')
        .to_string();
    (key, value)
}

fn unquote_ssh_value(value: &str) -> &str {
    let bytes = value.as_bytes();
    if bytes.len() >= 2 && bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"' {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

fn ssh_host_matches(host: &str, patterns: &[String]) -> bool {
    let mut positive = false;
    for pattern in patterns {
        if let Some(negated) = pattern.strip_prefix('!') {
            if wildcard_match(host, negated) {
                return false;
            }
        } else if wildcard_match(host, pattern) {
            positive = true;
        }
    }
    positive
}

fn wildcard_match(text: &str, pattern: &str) -> bool {
    let text: Vec<char> = text.chars().collect();
    let pattern: Vec<char> = pattern.chars().collect();
    let mut ti = 0usize;
    let mut pi = 0usize;
    let mut star: Option<usize> = None;
    let mut mark = 0usize;
    while ti < text.len() {
        if pi < pattern.len() && (pattern[pi] == '?' || pattern[pi] == text[ti]) {
            ti += 1;
            pi += 1;
        } else if pi < pattern.len() && pattern[pi] == '*' {
            star = Some(pi);
            pi += 1;
            mark = ti;
        } else if let Some(star_at) = star {
            pi = star_at + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
    }
    pi == pattern.len()
}

fn expand_local_tilde(value: &str) -> PathBuf {
    if value == "~" {
        return sdk::home_dir();
    }
    if let Some(rest) = value.strip_prefix("~/") {
        return sdk::home_dir().join(rest);
    }
    PathBuf::from(value)
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .thread_name("hvolt-ssh")
        .build()
        .map_err(|error| format!("ssh: cannot start the tokio runtime: {error}"))
}

async fn connect_session(spec: &SshSpec) -> Result<Handle<HostKeyCheck>, String> {
    let config = Arc::new(client::Config {
        keepalive_interval: Some(Duration::from_secs(30)),
        nodelay: true,
        ..Default::default()
    });
    let addresses = tokio::net::lookup_host((spec.host.as_str(), spec.port))
        .await
        .map_err(|error| {
            format!(
                "ssh {}: cannot resolve {}: {error}",
                spec.label(),
                spec.host
            )
        })?;
    let mut errors: Vec<String> = Vec::new();
    for address in addresses {
        let handler = HostKeyCheck {
            host: spec.host.clone(),
            port: spec.port,
            known_hosts: known_hosts_path(),
        };
        let attempt = client::connect(config.clone(), address, handler);
        match tokio::time::timeout(SSH_CONNECT_TIMEOUT, attempt).await {
            Err(_) => errors.push(format!("{address}: connect timed out")),
            Ok(Err(error)) => errors.push(format!("{address}: {error}")),
            Ok(Ok(mut session)) => {
                authenticate(&mut session, spec).await?;
                return Ok(session);
            }
        }
    }
    let detail = if errors.is_empty() {
        "no address resolved".to_string()
    } else {
        errors.join("; ")
    };
    Err(format!("ssh {}: {detail}", spec.label()))
}

async fn authenticate(session: &mut Handle<HostKeyCheck>, spec: &SshSpec) -> Result<(), String> {
    if let Some(proxy) = &spec.proxy {
        return Err(format!(
            "ssh {}: ~/.ssh/config sets `{proxy}`; the in-process client has no proxy hop support",
            spec.label()
        ));
    }
    let mut keys: Vec<PathBuf> = Vec::new();
    let device_key = device_key_path();
    if device_key.exists() {
        keys.push(device_key);
    }
    for path in &spec.identity_files {
        if !keys.contains(path) {
            keys.push(path.clone());
        }
    }
    for name in ["id_ed25519", "id_ecdsa", "id_rsa"] {
        let path = sdk::home_dir().join(".ssh").join(name);
        if path.exists() && !keys.contains(&path) {
            keys.push(path);
        }
    }
    let mut failures: Vec<String> = Vec::new();
    for path in &keys {
        match key_file_auth(session, spec, path).await {
            Ok(true) => return Ok(()),
            Ok(false) => failures.push(format!("{}: rejected", path.display())),
            Err(error) => failures.push(format!("{}: {error}", path.display())),
        }
    }
    match agent_auth(session, spec).await {
        Ok(true) => return Ok(()),
        Ok(false) => {}
        Err(error) => failures.push(format!("ssh-agent: {error}")),
    }
    if failures.is_empty() {
        Err(format!(
            "ssh {}: authentication failed: no device key, ~/.ssh/id_* or ssh-agent identity was offered",
            spec.label()
        ))
    } else {
        Err(format!(
            "ssh {}: authentication failed ({})",
            spec.label(),
            failures.join("; ")
        ))
    }
}

async fn rsa_hash(
    session: &Handle<HostKeyCheck>,
    is_rsa: bool,
) -> Result<Option<russh::keys::HashAlg>, String> {
    if !is_rsa {
        return Ok(None);
    }
    session
        .best_supported_rsa_hash()
        .await
        .map(|value| value.flatten())
        .map_err(|error| format!("rsa signature algorithm negotiation failed: {error}"))
}

async fn key_file_auth(
    session: &mut Handle<HostKeyCheck>,
    spec: &SshSpec,
    path: &Path,
) -> Result<bool, String> {
    let key = Arc::new(load_secret_key(path, None).map_err(|error| error.to_string())?);
    let hash = rsa_hash(session, key.algorithm().is_rsa()).await?;
    let result = session
        .authenticate_publickey(spec.user.clone(), PrivateKeyWithHashAlg::new(key, hash))
        .await
        .map_err(|error| error.to_string())?;
    Ok(result.success())
}

#[cfg(unix)]
async fn agent_auth(session: &mut Handle<HostKeyCheck>, spec: &SshSpec) -> Result<bool, String> {
    use russh::keys::agent::client::AgentClient;
    use russh::keys::agent::AgentIdentity;

    let mut agent = match AgentClient::connect_env().await {
        Ok(agent) => agent,
        Err(_) => return Ok(false),
    };
    let identities = agent
        .request_identities()
        .await
        .map_err(|error| error.to_string())?;
    for identity in identities {
        let key = match identity {
            AgentIdentity::PublicKey { key, .. } => key,
            AgentIdentity::Certificate { .. } => continue,
        };
        let hash = rsa_hash(session, key.algorithm().is_rsa()).await?;
        match session
            .authenticate_publickey_with(spec.user.clone(), key, hash, &mut agent)
            .await
        {
            Ok(result) if result.success() => return Ok(true),
            Ok(_) => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(false)
}

#[cfg(not(unix))]
async fn agent_auth(_session: &mut Handle<HostKeyCheck>, _spec: &SshSpec) -> Result<bool, String> {
    Ok(false)
}

/// Run one command on the device host and collect its output.
///
/// Every remote call in this crate funnels through here. The remote exit
/// status is folded back into a `std::process::Output`, so callers keep
/// treating it exactly like a local child process.
pub(crate) fn ssh_run(spec: &str, remote_cmd: &str) -> Result<std::process::Output, String> {
    let spec = SshSpec::parse(spec)?;
    let runtime = runtime()?;
    runtime.block_on(async move {
        let session = connect_session(&spec).await?;
        let mut channel = session
            .channel_open_session()
            .await
            .map_err(|error| format!("ssh {}: cannot open channel: {error}", spec.label()))?;
        channel
            .exec(true, remote_cmd.as_bytes().to_vec())
            .await
            .map_err(|error| format!("ssh {}: cannot exec: {error}", spec.label()))?;
        let mut stdout: Vec<u8> = Vec::new();
        let mut stderr: Vec<u8> = Vec::new();
        let mut code: Option<u32> = None;
        while let Some(message) = channel.wait().await {
            match message {
                russh::ChannelMsg::Data { data } => stdout.extend_from_slice(&data),
                russh::ChannelMsg::ExtendedData { data, ext: 1 } => {
                    stderr.extend_from_slice(&data);
                }
                russh::ChannelMsg::ExitStatus { exit_status } => code = Some(exit_status),
                _ => {}
            }
        }
        let code = code.ok_or_else(|| {
            format!(
                "ssh {}: connection closed before the remote exit status",
                spec.label()
            )
        })?;
        Ok(std::process::Output {
            status: exit_status(code),
            stdout,
            stderr,
        })
    })
}

#[cfg(unix)]
fn exit_status(code: u32) -> std::process::ExitStatus {
    use std::os::unix::process::ExitStatusExt;
    std::process::ExitStatus::from_raw(((code & 0xff) << 8) as i32)
}

#[cfg(windows)]
fn exit_status(code: u32) -> std::process::ExitStatus {
    use std::os::windows::process::ExitStatusExt;
    std::process::ExitStatus::from_raw(code)
}

struct SftpHandle {
    _session: Handle<HostKeyCheck>,
    sftp: Arc<RawSftpSession>,
    limits: Option<Limits>,
    home: String,
}

async fn open_sftp(spec: &SshSpec) -> Result<SftpHandle, String> {
    let session = connect_session(spec).await?;
    let channel = session
        .channel_open_session()
        .await
        .map_err(|error| format!("ssh {}: cannot open channel: {error}", spec.label()))?;
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|error| format!("ssh {}: cannot start sftp: {error}", spec.label()))?;
    let mut sftp = RawSftpSession::new(channel.into_stream());
    let version = sftp
        .init()
        .await
        .map_err(|error| format!("ssh {}: sftp handshake: {error}", spec.label()))?;
    let limits = if version.extensions.contains_key("limits@openssh.com") {
        let raw = sftp
            .limits()
            .await
            .map_err(|error| format!("ssh {}: sftp limits: {error}", spec.label()))?;
        let limits = Limits::from(raw);
        sftp.set_limits(limits);
        Some(limits)
    } else {
        None
    };
    let home = match sftp.realpath(".").await {
        Ok(name) => name
            .files
            .first()
            .map(|file| file.filename.clone())
            .unwrap_or_default(),
        Err(_) => String::new(),
    };
    Ok(SftpHandle {
        _session: session,
        sftp: Arc::new(sftp),
        limits,
        home,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Chunk {
    pub index: usize,
    pub offset: u64,
    pub len: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    Upload,
    Download,
}

pub(crate) fn plan_chunks(size: u64, chunk: u64) -> Vec<Chunk> {
    let chunk = chunk.max(1);
    let mut chunks = Vec::new();
    let mut offset = 0u64;
    let mut index = 0usize;
    while offset < size {
        let len = (size - offset).min(chunk) as u32;
        chunks.push(Chunk { index, offset, len });
        offset += u64::from(len);
        index += 1;
    }
    chunks
}

/// Chunk size for one direction: the server limit from limits@openssh.com
/// when present, 32 KiB otherwise, never above 1 MiB, and always small
/// enough for the whole SFTP request to fit in the advertised packet size.
pub(crate) fn chunk_size(limits: Option<&Limits>, direction: Direction) -> u64 {
    let server = limits.and_then(|limits| match direction {
        Direction::Upload => limits.write_len,
        Direction::Download => limits.read_len,
    });
    let mut chunk = match server {
        Some(limit) => limit.min(MAX_CHUNK),
        None => DEFAULT_CHUNK,
    };
    if let Some(packet) = limits.and_then(|limits| limits.packet_len) {
        chunk = chunk.min(packet.saturating_sub(PACKET_HEADROOM).max(1));
    }
    chunk.max(1)
}

/// Bounded pool: min(remaining chunks, remote MaxSessions, local fd budget).
pub(crate) fn pool_size(chunks: usize, max_sessions: usize, fd_budget: usize) -> usize {
    if chunks == 0 {
        return 0;
    }
    chunks.min(max_sessions.max(1)).min(fd_budget.max(1)).max(1)
}

pub(crate) fn parse_max_sessions(text: &str) -> Option<usize> {
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let mut words = line
            .split(|c: char| c.is_whitespace() || c == '=')
            .filter(|word| !word.is_empty());
        if words
            .next()
            .map(|word| word.eq_ignore_ascii_case("maxsessions"))
            == Some(true)
        {
            if let Some(value) = words.next() {
                if let Ok(sessions) = value.parse::<usize>() {
                    if sessions > 0 {
                        return Some(sessions);
                    }
                }
            }
        }
    }
    None
}

#[cfg(unix)]
#[allow(unsafe_code)] // documented site: getrlimit fills a scalar struct
fn local_fd_budget() -> usize {
    // SAFETY: getrlimit writes the two scalar fields of the supplied struct
    // and reads a process-wide limit; no pointer is retained.
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    let status = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) };
    let soft = if status == 0 && limit.rlim_cur != libc::RLIM_INFINITY {
        limit.rlim_cur
    } else {
        1024
    };
    let usable = soft.saturating_sub(FD_RESERVE) / FD_PER_WORKER;
    (usable.max(1) as usize).min(FD_BUDGET_CAP)
}

#[cfg(not(unix))]
fn local_fd_budget() -> usize {
    FD_BUDGET_CAP
}

fn read_step(limits: Option<&Limits>) -> u32 {
    limits
        .and_then(|limits| limits.read_len)
        .unwrap_or(DEFAULT_CHUNK)
        .clamp(1, MAX_CHUNK) as u32
}

async fn remote_max_sessions(sftp: &RawSftpSession, limits: Option<&Limits>) -> usize {
    let step = read_step(limits);
    if let Some(text) = read_remote_text(sftp, "/etc/ssh/sshd_config", step).await {
        if let Some(sessions) = parse_max_sessions(&text) {
            return sessions;
        }
    }
    DEFAULT_MAX_SESSIONS
}

async fn read_remote_text(sftp: &RawSftpSession, path: &str, step: u32) -> Option<String> {
    let handle = sftp
        .open(path.to_string(), OpenFlags::READ, FileAttributes::default())
        .await
        .ok()?
        .handle;
    let mut out: Vec<u8> = Vec::new();
    let mut offset = 0u64;
    loop {
        match sftp.read(handle.as_str(), offset, step).await {
            Ok(data) if data.data.is_empty() => break,
            Ok(data) => {
                offset += data.data.len() as u64;
                out.extend_from_slice(&data.data);
                if out.len() > 1024 * 1024 {
                    break;
                }
            }
            Err(_) => {
                let _ = sftp.close(handle).await;
                return None;
            }
        }
    }
    let _ = sftp.close(handle).await;
    String::from_utf8(out).ok()
}

async fn sftp_read(
    sftp: &RawSftpSession,
    handle: &str,
    offset: u64,
    len: u32,
    step: u32,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(len as usize);
    while out.len() < len as usize {
        let want = ((len as usize - out.len()).min(step as usize)).max(1) as u32;
        let position = offset + out.len() as u64;
        let data = sftp
            .read(handle, position, want)
            .await
            .map_err(|error| format!("read {want} bytes at {position}: {error}"))?;
        if data.data.is_empty() {
            return Err(format!("read at {position}: unexpected end of file"));
        }
        out.extend_from_slice(&data.data);
    }
    Ok(out)
}

fn read_local_chunk(file: &mut std::fs::File, chunk: &Chunk) -> Result<Vec<u8>, String> {
    file.seek(SeekFrom::Start(chunk.offset))
        .map_err(|error| format!("seek local offset {}: {error}", chunk.offset))?;
    let mut buffer = vec![0u8; chunk.len as usize];
    file.read_exact(&mut buffer)
        .map_err(|error| format!("read local offset {}: {error}", chunk.offset))?;
    Ok(buffer)
}

fn write_local_chunk(file: &mut std::fs::File, chunk: &Chunk, bytes: &[u8]) -> Result<(), String> {
    file.seek(SeekFrom::Start(chunk.offset))
        .map_err(|error| format!("seek local offset {}: {error}", chunk.offset))?;
    file.write_all(bytes)
        .map_err(|error| format!("write local offset {}: {error}", chunk.offset))
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_digest(Sha256::digest(bytes))
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file =
        std::fs::File::open(path).map_err(|error| format!("open {}: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex_digest(hasher.finalize()))
}

fn hex_digest(digest: impl AsRef<[u8]>) -> String {
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

fn join_remote(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

fn expand_remote_path(path: &str, home: &str) -> Result<String, String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("ssh: empty remote path".to_string());
    }
    if path == "~" {
        if home.is_empty() {
            return Err("ssh: cannot expand `~`: remote home is unknown".to_string());
        }
        return Ok(home.to_string());
    }
    if let Some(rest) = path.strip_prefix("~/") {
        if home.is_empty() {
            return Err(format!(
                "ssh: cannot expand {path:?}: remote home is unknown"
            ));
        }
        return Ok(join_remote(home, rest));
    }
    Ok(path.to_string())
}

fn temp_local_path(local: &Path) -> Result<PathBuf, String> {
    let parent = match local.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let name = local
        .file_name()
        .ok_or_else(|| format!("scp: {} has no file name", local.display()))?
        .to_string_lossy();
    Ok(parent.join(format!(
        ".{name}.hvolt-{}-{}.part",
        std::process::id(),
        nanos()
    )))
}

fn atomic_replace(temp: &Path, target: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        if target.exists() {
            std::fs::remove_file(target)
                .map_err(|error| format!("remove {}: {error}", target.display()))?;
        }
    }
    std::fs::rename(temp, target).map_err(|error| {
        let _ = std::fs::remove_file(temp);
        format!("rename {} -> {}: {error}", temp.display(), target.display())
    })
}

/// Copy one local file into a directory on the device host, then move it
/// into place. The bytes go over SFTP in chunks; every chunk is checked
/// against its own sha256 after being written, and the whole file is
/// checked again before the atomic rename.
pub(crate) fn scp_upload(spec: &str, local: &Path, remote_dir: &str) -> Result<(), String> {
    let spec = SshSpec::parse(spec)?;
    let metadata =
        std::fs::metadata(local).map_err(|error| format!("scp {}: {error}", local.display()))?;
    if !metadata.is_file() {
        return Err(format!("scp {}: not a regular file", local.display()));
    }
    let runtime = runtime()?;
    runtime
        .block_on(upload_async(&spec, local, remote_dir, metadata.len()))
        .map_err(|error| {
            format!(
                "scp {} -> {}:{remote_dir}: {error}",
                local.display(),
                spec.label()
            )
        })
}

async fn upload_async(
    spec: &SshSpec,
    local: &Path,
    remote_dir: &str,
    size: u64,
) -> Result<(), String> {
    let control = open_sftp(spec).await?;
    let dir = expand_remote_path(remote_dir, &control.home)?;
    let name = local
        .file_name()
        .ok_or_else(|| format!("upload: {} has no file name", local.display()))?
        .to_string_lossy()
        .into_owned();
    let target = join_remote(&dir, &name);
    let part = join_remote(
        &dir,
        &format!(".hvolt-upload-{}-{}.part", std::process::id(), nanos()),
    );
    let handle = control
        .sftp
        .open(
            part.clone(),
            OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE,
            FileAttributes::default(),
        )
        .await
        .map_err(|error| format!("create {}: {error}", part))?
        .handle;
    control
        .sftp
        .close(handle)
        .await
        .map_err(|error| format!("create {}: {error}", part))?;

    let chunks = Arc::new(plan_chunks(
        size,
        chunk_size(control.limits.as_ref(), Direction::Upload),
    ));
    if chunks.is_empty() {
        if let Err(error) = control.sftp.rename(part.clone(), target.clone()).await {
            let _ = control.sftp.remove(part.clone()).await;
            return Err(format!("rename {} -> {}: {error}", part, target));
        }
        return Ok(());
    }

    let local_hash = sha256_file(local)?;
    let max_sessions = remote_max_sessions(&control.sftp, control.limits.as_ref()).await;
    let pool = pool_size(chunks.len(), max_sessions, local_fd_budget());
    let stop = Arc::new(AtomicBool::new(false));
    let next = Arc::new(AtomicUsize::new(0));
    let (sender, mut receiver) = tokio::sync::mpsc::channel::<(usize, Vec<u8>)>(pool.max(1));
    let verifier = tokio::spawn(async move {
        let mut pending: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
        let mut next_index = 0usize;
        let mut hasher = Sha256::new();
        while let Some((index, bytes)) = receiver.recv().await {
            pending.insert(index, bytes);
            while let Some(bytes) = pending.remove(&next_index) {
                hasher.update(&bytes);
                next_index += 1;
            }
        }
        (hex_digest(hasher.finalize()), next_index)
    });

    let mut workers = tokio::task::JoinSet::new();
    for _ in 0..pool {
        let spec = spec.clone();
        let local = local.to_path_buf();
        let part = part.clone();
        let chunks = Arc::clone(&chunks);
        let next = Arc::clone(&next);
        let stop = Arc::clone(&stop);
        let sender = sender.clone();
        workers.spawn(
            async move { upload_worker(spec, local, part, chunks, next, stop, sender).await },
        );
    }
    drop(sender);

    let mut failure: Option<String> = None;
    while let Some(joined) = workers.join_next().await {
        match joined {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                if failure.is_none() {
                    failure = Some(error);
                }
                stop.store(true, Ordering::SeqCst);
            }
            Err(error) => {
                if failure.is_none() {
                    failure = Some(format!("transfer worker panicked: {error}"));
                }
                stop.store(true, Ordering::SeqCst);
            }
        }
    }
    let verified = match verifier.await {
        Ok(verified) => verified,
        Err(error) => {
            let _ = control.sftp.remove(part.clone()).await;
            return Err(format!("verify task failed: {error}"));
        }
    };
    let (remote_hash, verified_chunks) = verified;

    if let Some(error) = failure {
        let _ = control.sftp.remove(part.clone()).await;
        return Err(error);
    }
    if verified_chunks != chunks.len() || remote_hash != local_hash {
        let _ = control.sftp.remove(part.clone()).await;
        return Err(format!(
            "{}: whole-file verification failed after upload ({} of {} chunks, sha256 {} != {})",
            target,
            verified_chunks,
            chunks.len(),
            remote_hash,
            local_hash
        ));
    }
    match control.sftp.stat(part.clone()).await {
        Ok(attributes) if attributes.attrs.size == Some(size) => {}
        Ok(attributes) => {
            let _ = control.sftp.remove(part.clone()).await;
            return Err(format!(
                "{}: remote size {:?} does not match local size {}",
                target, attributes.attrs.size, size
            ));
        }
        Err(error) => {
            let _ = control.sftp.remove(part.clone()).await;
            return Err(format!("stat {}: {error}", part));
        }
    }
    if let Err(error) = control.sftp.rename(part.clone(), target.clone()).await {
        let _ = control.sftp.remove(part.clone()).await;
        return Err(format!("rename {} -> {}: {error}", part, target));
    }
    Ok(())
}

async fn upload_worker(
    spec: SshSpec,
    local: PathBuf,
    part: String,
    chunks: Arc<Vec<Chunk>>,
    next: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    sender: tokio::sync::mpsc::Sender<(usize, Vec<u8>)>,
) -> Result<(), String> {
    let connection = open_sftp(&spec).await?;
    let handle = connection
        .sftp
        .open(part.clone(), OpenFlags::WRITE, FileAttributes::default())
        .await
        .map_err(|error| format!("open {}: {error}", part))?
        .handle;
    let mut file = std::fs::File::open(&local)
        .map_err(|error| format!("open {}: {error}", local.display()))?;
    let step = read_step(connection.limits.as_ref());
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let index = next.fetch_add(1, Ordering::SeqCst);
        let Some(chunk) = chunks.get(index) else {
            break;
        };
        let bytes = read_local_chunk(&mut file, chunk)?;
        let want = sha256_hex(&bytes);
        let mut last_error = String::new();
        let mut sent = false;
        for attempt in 0..CHUNK_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            if let Err(error) = connection
                .sftp
                .write(handle.as_str(), chunk.offset, bytes.clone())
                .await
            {
                last_error = format!("write at {}: {error}", chunk.offset);
                continue;
            }
            match sftp_read(
                &connection.sftp,
                handle.as_str(),
                chunk.offset,
                chunk.len,
                step,
            )
            .await
            {
                Err(error) => last_error = error,
                Ok(back) => {
                    let got = sha256_hex(&back);
                    if got == want {
                        sent = true;
                        break;
                    }
                    last_error = format!(
                        "read-back at {} has sha256 {got}, expected {want}",
                        chunk.offset
                    );
                }
            }
        }
        if !sent {
            stop.store(true, Ordering::SeqCst);
            let _ = connection.sftp.close(handle.clone()).await;
            return Err(format!(
                "chunk {} (offset {}, {} bytes) failed after {} attempts: {last_error}",
                chunk.index, chunk.offset, chunk.len, CHUNK_ATTEMPTS
            ));
        }
        if sender.send((chunk.index, bytes)).await.is_err() {
            break;
        }
    }
    let _ = connection.sftp.close(handle).await;
    Ok(())
}

/// Pull one file from the device host to a local path. The local file is
/// written through a temporary sibling and renamed only after every chunk
/// and the whole file have been verified.
pub(crate) fn scp_download(spec: &str, remote: &str, local: &Path) -> Result<(), String> {
    let spec = SshSpec::parse(spec)?;
    let runtime = runtime()?;
    runtime
        .block_on(download_async(&spec, remote, local))
        .map_err(|error| {
            format!(
                "scp {}:{} -> {}: {error}",
                spec.label(),
                remote,
                local.display()
            )
        })
}

async fn download_async(spec: &SshSpec, remote: &str, local: &Path) -> Result<(), String> {
    let control = open_sftp(spec).await?;
    let remote = expand_remote_path(remote, &control.home)?;
    let attributes = control
        .sftp
        .stat(remote.clone())
        .await
        .map_err(|error| format!("stat {}: {error}", remote))?;
    let size = attributes.attrs.size.unwrap_or(0);
    let temp = temp_local_path(local)?;
    let created = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|error| format!("create {}: {error}", temp.display()))?;
    created
        .sync_all()
        .map_err(|error| format!("sync {}: {error}", temp.display()))?;
    drop(created);

    if size == 0 {
        return atomic_replace(&temp, local);
    }

    let chunks = Arc::new(plan_chunks(
        size,
        chunk_size(control.limits.as_ref(), Direction::Download),
    ));
    let max_sessions = remote_max_sessions(&control.sftp, control.limits.as_ref()).await;
    let pool = pool_size(chunks.len(), max_sessions, local_fd_budget());
    drop(control);

    let stop = Arc::new(AtomicBool::new(false));
    let next = Arc::new(AtomicUsize::new(0));
    let (sender, mut receiver) = tokio::sync::mpsc::channel::<(usize, Vec<u8>)>(pool.max(1));
    let verifier = tokio::spawn(async move {
        let mut pending: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
        let mut next_index = 0usize;
        let mut hasher = Sha256::new();
        while let Some((index, bytes)) = receiver.recv().await {
            pending.insert(index, bytes);
            while let Some(bytes) = pending.remove(&next_index) {
                hasher.update(&bytes);
                next_index += 1;
            }
        }
        (hex_digest(hasher.finalize()), next_index)
    });

    let mut workers = tokio::task::JoinSet::new();
    for _ in 0..pool {
        let spec = spec.clone();
        let remote = remote.clone();
        let temp = temp.clone();
        let chunks = Arc::clone(&chunks);
        let next = Arc::clone(&next);
        let stop = Arc::clone(&stop);
        let sender = sender.clone();
        workers.spawn(async move {
            download_worker(spec, remote, temp, chunks, next, stop, sender).await
        });
    }
    drop(sender);

    let mut failure: Option<String> = None;
    while let Some(joined) = workers.join_next().await {
        match joined {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                if failure.is_none() {
                    failure = Some(error);
                }
                stop.store(true, Ordering::SeqCst);
            }
            Err(error) => {
                if failure.is_none() {
                    failure = Some(format!("transfer worker panicked: {error}"));
                }
                stop.store(true, Ordering::SeqCst);
            }
        }
    }
    let verified = match verifier.await {
        Ok(verified) => verified,
        Err(error) => {
            let _ = std::fs::remove_file(&temp);
            return Err(format!("verify task failed: {error}"));
        }
    };
    let (received_hash, received_chunks) = verified;

    if let Some(error) = failure {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    let local_hash = sha256_file(&temp)?;
    let local_size = std::fs::metadata(&temp)
        .map(|meta| meta.len())
        .unwrap_or(u64::MAX);
    if received_chunks != chunks.len() || local_size != size || local_hash != received_hash {
        let _ = std::fs::remove_file(&temp);
        return Err(format!(
            "{}: whole-file verification failed ({} of {} chunks, {} bytes of {}, sha256 {} != {})",
            local.display(),
            received_chunks,
            chunks.len(),
            local_size,
            size,
            local_hash,
            received_hash
        ));
    }
    std::fs::OpenOptions::new()
        .write(true)
        .open(&temp)
        .and_then(|file| file.sync_all())
        .map_err(|error| {
            let _ = std::fs::remove_file(&temp);
            format!("sync {}: {error}", temp.display())
        })?;
    atomic_replace(&temp, local)
}

async fn download_worker(
    spec: SshSpec,
    remote: String,
    temp: PathBuf,
    chunks: Arc<Vec<Chunk>>,
    next: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    sender: tokio::sync::mpsc::Sender<(usize, Vec<u8>)>,
) -> Result<(), String> {
    let connection = open_sftp(&spec).await?;
    let handle = connection
        .sftp
        .open(remote.clone(), OpenFlags::READ, FileAttributes::default())
        .await
        .map_err(|error| format!("open {}: {error}", remote))?
        .handle;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .open(&temp)
        .map_err(|error| format!("open {}: {error}", temp.display()))?;
    let step = read_step(connection.limits.as_ref());
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let index = next.fetch_add(1, Ordering::SeqCst);
        let Some(chunk) = chunks.get(index) else {
            break;
        };
        let mut last_error = String::new();
        let mut bytes: Option<Vec<u8>> = None;
        for attempt in 0..CHUNK_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            match sftp_read(
                &connection.sftp,
                handle.as_str(),
                chunk.offset,
                chunk.len,
                step,
            )
            .await
            {
                Ok(data) => {
                    bytes = Some(data);
                    break;
                }
                Err(error) => last_error = error,
            }
        }
        let Some(bytes) = bytes else {
            stop.store(true, Ordering::SeqCst);
            let _ = connection.sftp.close(handle.clone()).await;
            return Err(format!(
                "chunk {} (offset {}) read failed after {} attempts: {last_error}",
                chunk.index, chunk.offset, CHUNK_ATTEMPTS
            ));
        };
        let want = sha256_hex(&bytes);
        let mut written = false;
        for attempt in 0..CHUNK_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            if let Err(error) = write_local_chunk(&mut file, chunk, &bytes) {
                last_error = error;
                continue;
            }
            match read_local_chunk(&mut file, chunk) {
                Ok(back) if sha256_hex(&back) == want => {
                    written = true;
                    break;
                }
                Ok(_) => {
                    last_error = format!("local read-back mismatch at {}", chunk.offset);
                }
                Err(error) => last_error = error,
            }
        }
        if !written {
            stop.store(true, Ordering::SeqCst);
            let _ = connection.sftp.close(handle.clone()).await;
            return Err(format!(
                "chunk {} (offset {}) write failed after {} attempts: {last_error}",
                chunk.index, chunk.offset, CHUNK_ATTEMPTS
            ));
        }
        if sender.send((chunk.index, bytes)).await.is_err() {
            break;
        }
    }
    let _ = connection.sftp.close(handle).await;
    Ok(())
}

/// Device-host shell dialect for remote command lines.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum DeviceShell {
    Posix,
    #[allow(dead_code)] // reserved dialect: reachable if a pwsh-default host registers
    PowerShell,
    Cmd,
}

/// Quote one parameter for the device host's shell dialect (pure, tested).
pub(crate) fn quote_arg(p: &str, shell: DeviceShell) -> String {
    match shell {
        DeviceShell::Posix => format!("'{}'", p.replace('\'', "'\\''")),
        DeviceShell::PowerShell => format!("'{}'", p.replace('\'', "''")),
        DeviceShell::Cmd => {
            // defense-in-depth: probe_host already refuses pure-cmd hosts,
            // but the quoting helper must not be the layer that leaks
            // & | < > ^
            if p.chars()
                .any(|c| matches!(c, ' ' | '&' | '|' | '<' | '>' | '^' | '"' | '%'))
            {
                format!("\"{}\"", p.replace('"', "\\\""))
            } else {
                p.to_string()
            }
        }
    }
}

pub(crate) fn shell_join(sub: &[&str], shell: DeviceShell) -> String {
    sub.iter()
        .map(|p| quote_arg(p, shell))
        .collect::<Vec<_>>()
        .join(" ")
}

/// hdc command line honoring the host shell dialect.
pub(crate) fn remote_hdc_cmd(hdc: &str, serial: &str, sub: &[&str], shell: DeviceShell) -> String {
    format!(
        "{} -t {} {}",
        quote_arg(hdc, shell),
        quote_arg(serial, shell),
        shell_join(sub, shell)
    )
}

/// Network targets ("ip:port") need `hdc tconn` on the device host before
/// any -t addressing works (the host's hdc server may have dropped it).
pub(crate) fn needs_tconn(serial: &str) -> bool {
    serial.contains(':')
}

/// Detect device-host shell + absolute staging dir in one ssh round trip.
/// Windows OpenSSH with a scoop bash as DefaultShell answers POSIX; plain
/// cmd answers with the literal "%HOME%..." unexpanded.
pub(crate) struct DeviceHost {
    pub shell: DeviceShell,
    pub staging: String, // absolute dir for the hap
}

pub(crate) fn probe_host(spec: &str) -> Result<DeviceHost, String> {
    // sh -c only exists where a POSIX shell does; cmd echoes the marker back.
    let probe = "sh -c 'echo HVSHELL_OK'; echo HVID:$HOME";
    let out = ssh_run(spec, probe).map_err(|e| format!("ssh probe: {}", e))?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let shell = if text.contains("HVSHELL_OK") {
        DeviceShell::Posix
    } else {
        DeviceShell::Cmd
    };
    let id_line = text.lines().find(|l| l.starts_with("HVID:")).unwrap_or("");
    // staging: prefer $HOME expansion; cmd fallback via %USERPROFILE% handled by second probe
    let home = id_line.trim_start_matches("HVID:").trim().to_string();
    let staging = if home.starts_with('/') || (shell == DeviceShell::Posix && !home.is_empty()) {
        format!("{}/hvolt-install", home)
    } else {
        return Err(format!("cannot resolve device-host home via probe (got {:?}); windows cmd hosts need bash DefaultShell", id_line));
    };
    Ok(DeviceHost { shell, staging })
}

/// Push a local file THROUGH the device host onto the device, then run a
/// shell command there. Generalizes remote_install's transport (the hqf
/// quickfix flow needs the same two hops with a different device command).
/// Returns the device command's stdout.
pub fn remote_push_and_run(
    spec: &str,
    hdc: &str,
    serial: &str,
    local: &Path,
    device_path: &str,
    device_cmd: &[&str],
) -> Result<String, String> {
    let host = probe_host(spec)?;
    let mk = match host.shell {
        DeviceShell::Posix => format!("mkdir -p '{}'", host.staging),
        DeviceShell::Cmd => format!(
            "mkdir \"{}\" 2>nul || (mkdir \"{}\")",
            host.staging, host.staging
        ),
        DeviceShell::PowerShell => format!("mkdir '{}' -Force | Out-Null", host.staging),
    };
    let out = ssh_run(spec, &mk).map_err(|e| format!("ssh mkdir: {}", e))?;
    if !out.status.success() {
        return Err(format!(
            "ssh to {} failed: {}",
            spec,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    scp_upload(spec, local, &host.staging)?;
    if needs_tconn(serial) {
        let tc = remote_hdc_no_target(hdc, &["tconn", serial], host.shell);
        let _ = ssh_run(spec, &tc);
    }
    // staged file on the host
    let name = local
        .file_name()
        .ok_or("no file name")?
        .to_string_lossy()
        .to_string();
    let staged = format!("{}/{}", host.staging, name);
    let send = remote_hdc_cmd(
        hdc,
        serial,
        &["file", "send", &staged, device_path],
        host.shell,
    );
    let out = ssh_run(spec, &send).map_err(|e| format!("ssh send: {}", e))?;
    let so = String::from_utf8_lossy(&out.stdout).to_string();
    let _ = ssh_run(spec, &format!("rm -f '{}'", staged));
    if !so.contains("FileTransfer finish") {
        return Err(format!("device-host file send failed: {}", so.trim()));
    }
    // the device command
    let mut args: Vec<String> = vec!["shell".to_string()];
    args.extend(device_cmd.iter().map(|a| a.to_string()));
    let as_ref: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let run = remote_hdc_cmd(hdc, serial, &as_ref, host.shell);
    let out = ssh_run(spec, &run).map_err(|e| format!("ssh run: {}", e))?;
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Install the signed HAP on a REMOTE device host: mkdir → scp → [tconn] → hdc install.
pub fn remote_install(spec: &str, hdc: &str, serial: &str, hap: &Path) -> Result<String, String> {
    let host = probe_host(spec)?;
    // 1. staging dir (absolute — remote single quotes never expand ~)
    let mk = match host.shell {
        DeviceShell::Posix => format!("mkdir -p '{}'", host.staging),
        DeviceShell::Cmd => format!(
            "mkdir \"{}\" 2>nul || (mkdir \"{}\")",
            host.staging, host.staging
        ),
        DeviceShell::PowerShell => format!("mkdir '{}' -Force | Out-Null", host.staging),
    };
    let out = ssh_run(spec, &mk).map_err(|e| format!("ssh mkdir: {}", e))?;
    if !out.status.success() {
        return Err(format!(
            "ssh to {} failed: {}",
            spec,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    // 2. push the hap
    scp_upload(spec, hap, &host.staging)?;
    // 3. tconn first for network devices
    if needs_tconn(serial) {
        let tc = remote_hdc_no_target(hdc, &["tconn", serial], host.shell);
        let out = ssh_run(spec, &tc).map_err(|e| format!("ssh tconn: {}", e))?;
        let so = String::from_utf8_lossy(&out.stdout).to_string();
        if !out.status.success() || so.contains("[Fail]") {
            return Err(format!(
                "tconn {} on device host failed: {}",
                serial,
                so.trim()
            ));
        }
    }
    // 4. install
    let name = hap
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let hap_remote = format!("{}/{}", host.staging, name);
    let install = remote_hdc_cmd(hdc, serial, &["install", "-r", &hap_remote], host.shell);
    let out = ssh_run(spec, &install).map_err(|e| format!("ssh install: {}", e))?;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    if !out.status.success() || stdout.contains("[Fail]") {
        return Err(format!(
            "remote install failed:\n{}{}",
            stdout.trim(),
            stderr.trim()
        ));
    }
    Ok(stdout)
}

/// hdc command without -t (host-level subcommands like tconn / list).
pub(crate) fn remote_hdc_no_target(hdc: &str, sub: &[&str], shell: DeviceShell) -> String {
    format!("{} {}", quote_arg(hdc, shell), shell_join(sub, shell))
}

/// Launch an ability on the remote device host.
pub fn remote_launch(
    spec: &str,
    hdc: &str,
    serial: &str,
    bundle: &str,
    ability: &str,
) -> Result<String, String> {
    let host = probe_host(spec)?;
    let cmd = remote_hdc_cmd(
        hdc,
        serial,
        &["shell", "aa", "start", "-a", ability, "-b", bundle],
        host.shell,
    );
    let out = ssh_run(spec, &cmd).map_err(|e| format!("ssh launch: {}", e))?;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    if !out.status.success() {
        return Err(format!("remote launch failed: {}", stdout.trim()));
    }
    Ok(stdout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn spec_parsing_forms() {
        assert_eq!(
            split_spec("dev@192.168.1.5:2201").unwrap(),
            (
                Some("dev".to_string()),
                "192.168.1.5".to_string(),
                Some(2201)
            )
        );
        assert_eq!(
            split_spec("dev@host.example").unwrap(),
            (Some("dev".to_string()), "host.example".to_string(), None)
        );
        assert_eq!(
            split_spec("host.example:22").unwrap(),
            (None, "host.example".to_string(), Some(22))
        );
        assert_eq!(
            split_spec("dev@[::1]:2200").unwrap(),
            (Some("dev".to_string()), "::1".to_string(), Some(2200))
        );
        assert_eq!(split_spec("::1").unwrap(), (None, "::1".to_string(), None));
        assert_eq!(
            split_spec("ssh://dev@host:2222").unwrap(),
            (Some("dev".to_string()), "host".to_string(), Some(2222))
        );
        assert!(split_spec("").is_err());
    }

    #[test]
    fn ssh_config_matches_host_blocks() {
        let text = "Host *.example !bad.example\n  User alice\n  Port 2200\n  IdentityFile ~/.ssh/example_key\nHost special\n  HostName 10.0.0.2\n";
        let config = parse_ssh_config("dev.example", text);
        assert_eq!(config.user.as_deref(), Some("alice"));
        assert_eq!(config.port, Some(2200));
        assert_eq!(config.identity_files.len(), 1);
        assert!(config.identity_files[0].ends_with("example_key"));
        assert!(config.identity_files[0].is_absolute());
        let negated = parse_ssh_config("bad.example", text);
        assert_eq!(negated.user, None);
        let special = parse_ssh_config("special", text);
        assert_eq!(special.hostname.as_deref(), Some("10.0.0.2"));
    }

    #[test]
    fn ssh_config_first_value_wins_and_proxy_recorded() {
        let text = "User first\nHost *\n  User second\n  ProxyJump bastion\n";
        let config = parse_ssh_config("anything", text);
        assert_eq!(config.user.as_deref(), Some("first"));
        assert_eq!(config.proxy.as_deref(), Some("proxyjump bastion"));
    }

    #[test]
    fn chunk_plan_covers_file_in_order() {
        assert!(plan_chunks(0, 32768).is_empty());
        let chunks = plan_chunks(32769, 32768);
        assert_eq!(chunks.len(), 2);
        assert_eq!(
            chunks[0],
            Chunk {
                index: 0,
                offset: 0,
                len: 32768
            }
        );
        assert_eq!(
            chunks[1],
            Chunk {
                index: 1,
                offset: 32768,
                len: 1
            }
        );
        assert_eq!(chunks.iter().map(|chunk| chunk.offset).sum::<u64>(), 32768);
    }

    #[test]
    fn chunk_size_follows_server_limits_and_the_mib_cap() {
        assert_eq!(chunk_size(None, Direction::Upload), DEFAULT_CHUNK);

        let write_limits = Limits {
            packet_len: None,
            read_len: None,
            write_len: Some(261120),
            open_handles: None,
        };
        assert_eq!(chunk_size(Some(&write_limits), Direction::Upload), 261120);
        assert_eq!(
            chunk_size(Some(&write_limits), Direction::Download),
            DEFAULT_CHUNK
        );

        let huge = Limits {
            write_len: Some(8 * 1024 * 1024),
            ..write_limits
        };
        assert_eq!(chunk_size(Some(&huge), Direction::Upload), MAX_CHUNK);

        let packet_bound = Limits {
            packet_len: Some(1024),
            write_len: None,
            read_len: None,
            open_handles: None,
        };
        assert_eq!(
            chunk_size(Some(&packet_bound), Direction::Upload),
            1024 - PACKET_HEADROOM
        );
    }

    #[test]
    fn pool_is_bounded_by_chunks_sessions_and_fds() {
        assert_eq!(pool_size(0, 10, 10), 0);
        assert_eq!(pool_size(3, 10, 10), 3);
        assert_eq!(pool_size(100, 10, 64), 10);
        assert_eq!(pool_size(100, 0, 64), 1);
        assert_eq!(pool_size(100, 10, 0), 1);
        assert_eq!(pool_size(100, 4, 2), 2);
    }

    #[test]
    fn max_sessions_is_read_from_sshd_config() {
        assert_eq!(parse_max_sessions("MaxSessions 4\n"), Some(4));
        assert_eq!(
            parse_max_sessions("  maxsessions=2 # comment\nMatch User x\n MaxSessions 8\n"),
            Some(2)
        );
        assert_eq!(parse_max_sessions("MaxSessions 0\n"), None);
        assert_eq!(parse_max_sessions("MaxSessions auto\n"), None);
        assert_eq!(parse_max_sessions("# MaxSessions 9\n"), None);
    }

    #[test]
    fn remote_paths_join_and_expand() {
        assert_eq!(join_remote("/a", "b"), "/a/b");
        assert_eq!(join_remote("/a/", "b"), "/a/b");
        assert_eq!(join_remote("", "b"), "b");
        assert_eq!(expand_remote_path("~/x", "/home/u").unwrap(), "/home/u/x");
        assert_eq!(expand_remote_path("~", "/home/u").unwrap(), "/home/u");
        assert_eq!(expand_remote_path("/abs", "/home/u").unwrap(), "/abs");
        assert!(expand_remote_path("~/x", "").is_err());
    }

    #[test]
    fn local_temp_stays_next_to_the_destination() {
        let temp = temp_local_path(Path::new("/home/u/out.bin")).unwrap();
        assert_eq!(temp.parent(), Some(Path::new("/home/u")));
        assert!(temp
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(".out.bin.hvolt-"));
        assert!(temp_local_path(Path::new("/")).is_err());
    }

    #[test]
    fn host_port_split() {
        assert_eq!(split_host_port("bob@1.2.3.4"), ("bob@1.2.3.4".into(), None));
        assert_eq!(
            split_host_port("bob@1.2.3.4:2222"),
            ("bob@1.2.3.4".into(), Some(2222))
        );
        assert_eq!(
            split_host_port("bob@host.example"),
            ("bob@host.example".into(), None)
        );
    }

    #[test]
    fn remote_hdc_command_quotes() {
        let c = remote_hdc_cmd(
            "/Applications/hdc",
            "ABC123",
            &["install", "-r", "/Users/x/hvolt-install/a.hap"],
            DeviceShell::Posix,
        );
        assert_eq!(
            c,
            "'/Applications/hdc' -t 'ABC123' 'install' '-r' '/Users/x/hvolt-install/a.hap'"
        );
    }

    #[test]
    fn quote_dialects() {
        // cmd: quote when spaces/%
        assert_eq!(
            quote_arg("C:\\Program Files\\hdc.exe", DeviceShell::Cmd),
            "\"C:\\Program Files\\hdc.exe\""
        );
        assert_eq!(quote_arg("hvbin", DeviceShell::Cmd), "hvbin");
        assert_eq!(quote_arg("a b", DeviceShell::Cmd), "\"a b\"");
        // posix: single-quote everything
        assert_eq!(quote_arg("C:\\x.exe", DeviceShell::Posix), "'C:\\x.exe'");
        // powershell: double the inner singles
        assert_eq!(quote_arg("it's", DeviceShell::PowerShell), "'it''s'");
    }

    #[test]
    fn tconn_detection_for_network_targets() {
        assert!(needs_tconn("192.168.15.6:38565"));
        assert!(!needs_tconn("3DK0124929000096"));
    }
}
