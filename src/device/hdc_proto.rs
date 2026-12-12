//! Native hdc wire protocol: framing, handshake, and RSA challenge-response.
//!
//! Every constant and layout here is quoted from the OpenHarmony `developtools_hdc` sources
//! (`developtools_hdc` @ `8efffcf2`, same revision as `work/toolchain-parity/S1-DEVICE-PROTOCOL.md`):
//!
//! - `PayloadHead` is an 11-byte packed struct (`session.h`), holding the frame flag, the protocol
//!   version, and the two lengths that follow it.
//! - The handshake message is `SessionHandShake`, serialised as six protobuf fields
//!   (`serial_struct.h`).
//! - Authentication is an RSA-3072 challenge-response: the device sends a 20-byte token
//!   (`auth.h: RSA_TOKEN_SIZE`) and the host returns a PKCS#1 v1.5 signature over its SHA-256
//!   digest (`auth.cpp: RSA_verify(NID_sha256, ...)`).
//!
//! The daemon's own reader assembles exactly that shape: `11 (head) + headSize (PayloadProtect)
//! + dataSize (payload)` (`session.h: PayloadHead`, `session.cpp: ntohs/ntohl`).

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use crate::build::stage::trace::Switch;

/// Frame flag in front of every packet (`define.h`: `PACKET_FLAG = "HW"`).
const PACKET_FLAG: [u8; 2] = *b"HW";
/// Protocol version written into every `PayloadHead` (`define.h`: `VER_PROTOCOL = 0x01`).
const VER_PROTOCOL: u8 = 0x01;
/// `sizeof(struct PayloadHead)` with `__attribute__((packed))` (`session.h`).
pub(crate) const HEAD_LEN: usize = 11;
/// The `PayloadProtect` every handshake frame carries.
///
/// `command_flag = 1` names the handshake command (`CMD_KERNEL_HANDSHAKE`) and `v_code = 9` is
/// the static revision every frame must carry (`session.h: payloadProtectStaticVcode = 0x09`;
/// `session.cpp` drops frames whose `vCode` differs).
pub const HANDSHAKE_PROTECT: PayloadProtect = PayloadProtect {
    channel_id: 0,
    command_flag: 1,
    check_sum: 0,
    v_code: 9,
};

/// `AuthType::AUTH_NONE` — the state a host starts in (`session.h`).
pub const AUTH_NONE: u32 = 0;
/// `AuthType::AUTH_PUBLICKEY` — the device wants our public key next.
pub const AUTH_PUBLICKEY: u32 = 3;
/// `AuthType::AUTH_OK` — the device accepted us.
pub const AUTH_OK: u32 = 4;
/// `AuthType::AUTH_SIGNATURE` — the device wants the signed challenge.
pub const AUTH_SIGNATURE: u32 = 2;
/// Length of the device's challenge token (`auth.h`: `RSA_TOKEN_SIZE = 20`).
pub const RSA_TOKEN_SIZE: usize = 20;
/// `CMD_KERNEL_WAKEUP_SLAVETASK` — pre-create the daemon-side *slave* task for
/// a transfer channel, so `CMD_FILE_CHECK`/`CMD_APP_CHECK` on that channel find
/// a task. `define_enum.h` numbering: HELP=0, HANDSHAKE=1, CHANNEL_CLOSE=2,
/// TARGET_DISCOVER=4 … ECHO=9, ECHO_RAW=10, ENABLE_KEEPALIVE=11, **WAKEUP=12**.
/// Sending 10 (ECHO_RAW) leaves the daemon with no task and it closes the
/// channel (device log: `DispatchTaskData hTaskInfo null … command:10`).
pub const CMD_KERNEL_WAKEUP_SLAVETASK: u16 = 12;
/// `CMD_UNITY_EXECUTE` — run a shell command (`define_enum.h`). The payload is the command
/// string itself; the reply streams back on the channel named in the frame head.
pub const CMD_UNITY_EXECUTE: u16 = 1001;
/// `v_code` every frame carries (`session.h`: `payloadProtectStaticVcode = 0x09`).
pub const V_CODE: u32 = 9;
/// `CMD_KERNEL_CHANNEL_CLOSE` — the peer closing a task channel (`define_enum.h: 2`).
pub const CMD_KERNEL_CHANNEL_CLOSE: u16 = 2;
/// `CMD_KERNEL_ECHO` — one device log/status line: a `MessageLevel` byte then text
/// (`session.cpp: LogMsg`). `MSG_FAIL` (0) marks a refused operation.
pub(crate) const CMD_KERNEL_ECHO: u16 = 9;
/// `CMD_KERNEL_ECHO_RAW` — raw bytes a task relays to the host; the shell's output channel.
pub(crate) const CMD_KERNEL_ECHO_RAW: u16 = 10;
/// `CMD_FILE_INIT` (`define_enum.h: 3000`) — ask the daemon to *send* a file:
/// the daemon's statistic table maps it to `FILE_RECV_COUNT`, and its handler
/// opens the named path as the transfer source.
pub const CMD_FILE_INIT: u16 = 3000;
/// `CMD_FILE_MODE` — the `-m` mode-sync handshake: a serialized `FileMode` before the
/// `TransferConfig` (`define_enum.h: 3006`, `hdc:src/common/file.cpp` `CheckMaster`).
pub const CMD_FILE_MODE: u16 = 3006;
/// `CMD_DIR_MODE` — a directory's `FileMode` during a `-m` directory transfer
/// (`define_enum.h: 3007`); the single-file path only sees it if a peer sends one.
pub const CMD_DIR_MODE: u16 = 3007;
/// `CMD_FILE_CHECK` — announce a *push* with its `TransferConfig` (`define_enum.h: 3001`; the
/// daemon maps it to `FILE_SEND_COUNT` and answers with `CMD_FILE_BEGIN`).
pub const CMD_FILE_CHECK: u16 = 3001;
/// `CMD_FILE_BEGIN` — the daemon opened the destination and the host may stream data.
pub const CMD_FILE_BEGIN: u16 = 3002;
/// `CMD_FILE_DATA` — one `TransferPayload` header followed by raw file bytes.
pub const CMD_FILE_DATA: u16 = 3003;
/// `CMD_FILE_FINISH` — close the transfer.
pub const CMD_FILE_FINISH: u16 = 3004;
/// `CMD_APP_CHECK` — announce an install with its `TransferConfig` (`define_enum.h`).
pub const CMD_APP_CHECK: u16 = 3501;
/// `CMD_KERNEL_HEARTBEAT` arithmetic: the daemon sends `command:5000` heartbeats
/// on channel 0 while a task runs; they are not part of any result.
pub const HEARTBEAT_FLAG: u16 = 5000;
/// `CMD_APP_BEGIN` — the daemon opened the staging file and the host may stream bytes.
pub const CMD_APP_BEGIN: u16 = 3502;
/// `CMD_APP_DATA` — the package bytes.
pub const CMD_APP_DATA: u16 = 3503;
/// `CMD_APP_FINISH` — the installer's verdict (`daemon_app.cpp:AsyncInstallFinish`).
///
/// Test-only: the loopback daemon sends it, while the client reads the verdict frame whatever
/// its command flag is, so the constant has no production reader.
#[cfg(test)]
pub const CMD_APP_FINISH: u16 = 3504;
/// Bytes reserved in front of the file body for the serialised `TransferPayload`
/// (`transfer.h: payloadPrefixReserve = 64`; the daemon parses the first 64 bytes and rejects a
/// header that does not fit, `transfer.cpp`).
pub(crate) const FILE_PACKAGE_HEAD: usize = 64;
/// Bytes of file content per data frame. The wire field `index` is an absolute byte offset
/// (`transfer.cpp`: `uv_fs_read/write(..., index, ...)`), so any chunk up to the daemon's IO
/// buffer works; 49152 is the conservative `0.8 * MAX_SIZE_IOBUF_STABLE(60 KiB)` default.
pub(crate) const FILE_CHUNK: usize = 49152;

/// Banner every handshake opens with (`define.h`: `HANDSHAKE_MESSAGE = "OHOS HDC"`).
pub const HANDSHAKE_MESSAGE: &str = "OHOS HDC";

/// The fixed frame head: `flag[2] reserve[2] protocolVer headSize(u16 BE) dataSize(u32 BE)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PayloadHead {
    pub reserve: [u8; 2],
    pub protocol_ver: u8,
    /// Bytes of `PayloadProtect` that follow the head.
    pub head_size: u16,
    /// Bytes of application payload that follow `PayloadProtect`.
    pub data_size: u32,
}

impl PayloadHead {
    pub(crate) fn encode(&self) -> [u8; HEAD_LEN] {
        let mut out = [0u8; HEAD_LEN];
        out[0..2].copy_from_slice(&PACKET_FLAG);
        out[2..4].copy_from_slice(&self.reserve);
        out[4] = self.protocol_ver;
        out[5..7].copy_from_slice(&self.head_size.to_be_bytes());
        out[7..11].copy_from_slice(&self.data_size.to_be_bytes());
        out
    }

    pub(crate) fn decode(buf: &[u8]) -> Result<Self, String> {
        if buf.len() < HEAD_LEN {
            return Err(format!("frame head truncated: {} bytes", buf.len()));
        }
        if buf[0..2] != PACKET_FLAG {
            return Err(format!(
                "frame flag mismatch: {:02x} {:02x}",
                buf[0], buf[1]
            ));
        }
        let mut reserve = [0u8; 2];
        reserve.copy_from_slice(&buf[2..4]);
        let mut head_size = [0u8; 2];
        head_size.copy_from_slice(&buf[5..7]);
        let mut data_size = [0u8; 4];
        data_size.copy_from_slice(&buf[7..11]);
        Ok(Self {
            reserve,
            protocol_ver: buf[4],
            head_size: u16::from_be_bytes(head_size),
            data_size: u32::from_be_bytes(data_size),
        })
    }
}

/// Per-packet routing fields (`serial_struct.h`: `PayloadProtect`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PayloadProtect {
    pub channel_id: u32,
    pub command_flag: u16,
    pub check_sum: u32,
    pub v_code: u32,
}

impl PayloadProtect {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_uint(&mut out, 1, u64::from(self.channel_id));
        put_uint(&mut out, 2, u64::from(self.command_flag));
        put_uint(&mut out, 3, u64::from(self.check_sum));
        put_uint(&mut out, 4, u64::from(self.v_code));
        out
    }

    pub(crate) fn decode(buf: &[u8]) -> Result<Self, String> {
        let mut out = Self::default();
        let mut reader = ProtoReader::new(buf);
        while let Some((field, value)) = reader.next_field()? {
            match (field, value) {
                (1, ProtoValue::Uint(v)) => out.channel_id = v as u32,
                (2, ProtoValue::Uint(v)) => out.command_flag = v as u16,
                (3, ProtoValue::Uint(v)) => out.check_sum = v as u32,
                (4, ProtoValue::Uint(v)) => out.v_code = v as u32,
                _ => {}
            }
        }
        Ok(out)
    }
}

/// The handshake message (`serial_struct.h`: `SessionHandShake`, six fields).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionHandShake {
    /// Field 1: always `HANDSHAKE_MESSAGE`.
    pub banner: String,
    /// Field 2: authentication state the sender is in.
    pub auth_type: u32,
    /// Field 3: session this handshake belongs to.
    pub session_id: u32,
    /// Field 4: `<host>:<port>` for TCP, the USB serial for USB.
    pub connect_key: String,
    /// Field 5: free-form payload — the public key, the signed token, and status lines.
    pub buf: String,
    /// Field 6: protocol version string, e.g. `Ver: 3.2.0`.
    pub version: String,
}

impl SessionHandShake {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_str(&mut out, 1, &self.banner);
        put_uint(&mut out, 2, u64::from(self.auth_type));
        put_uint(&mut out, 3, u64::from(self.session_id));
        put_str(&mut out, 4, &self.connect_key);
        put_str(&mut out, 5, &self.buf);
        put_str(&mut out, 6, &self.version);
        out
    }

    pub fn decode(buf: &[u8]) -> Result<Self, String> {
        let mut out = Self::default();
        let mut reader = ProtoReader::new(buf);
        while let Some((field, value)) = reader.next_field()? {
            match (field, value) {
                (1, ProtoValue::Bytes(v)) => out.banner = bytes_to_string(v),
                (2, ProtoValue::Uint(v)) => out.auth_type = v as u32,
                (3, ProtoValue::Uint(v)) => out.session_id = v as u32,
                (4, ProtoValue::Bytes(v)) => out.connect_key = bytes_to_string(v),
                (5, ProtoValue::Bytes(v)) => out.buf = bytes_to_string(v),
                (6, ProtoValue::Bytes(v)) => out.version = bytes_to_string(v),
                _ => {}
            }
        }
        Ok(out)
    }
}

fn bytes_to_string(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_string()
}

// ── protobuf wire format, minimal subset ──────────────────────────────────────────────────────

pub(crate) enum ProtoValue<'a> {
    Uint(u64),
    Bytes(&'a [u8]),
}

pub(crate) struct ProtoReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> ProtoReader<'a> {
    pub(crate) fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn read_varint(&mut self) -> Result<u64, String> {
        let mut value = 0u64;
        let mut shift = 0u32;
        loop {
            let byte = *self
                .buf
                .get(self.pos)
                .ok_or_else(|| "protobuf: varint ran past the buffer".to_string())?;
            self.pos += 1;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
            shift += 7;
            if shift >= 64 {
                return Err("protobuf: varint longer than 64 bits".to_string());
            }
        }
    }

    pub(crate) fn next_field(&mut self) -> Result<Option<(u32, ProtoValue<'a>)>, String> {
        if self.pos >= self.buf.len() {
            return Ok(None);
        }
        let key = self.read_varint()?;
        let field = (key >> 3) as u32;
        let wire = (key & 0x7) as u8;
        let value = match wire {
            0 => ProtoValue::Uint(self.read_varint()?),
            2 => {
                let len = self.read_varint()? as usize;
                let end = self.pos + len;
                let slice = self.buf.get(self.pos..end).ok_or_else(|| {
                    "protobuf: length-delimited field past the buffer".to_string()
                })?;
                self.pos = end;
                ProtoValue::Bytes(slice)
            }
            other => return Err(format!("protobuf: unsupported wire type {other}")),
        };
        Ok(Some((field, value)))
    }
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn put_tag(out: &mut Vec<u8>, field: u32, wire: u8) {
    put_varint(out, (u64::from(field) << 3) | u64::from(wire));
}

pub(crate) fn put_uint(out: &mut Vec<u8>, field: u32, value: u64) {
    put_tag(out, field, 0);
    put_varint(out, value);
}

pub(crate) fn put_str(out: &mut Vec<u8>, field: u32, value: &str) {
    put_tag(out, field, 2);
    put_varint(out, value.len() as u64);
    out.extend_from_slice(value.as_bytes());
}

// ── TLV used inside the handshake `buf` ──────────────────────────────────────────────────────

/// Field width of a TLV tag (`base.h`: `TLV_TAG_LEN = 16`), space padded.
const TLV_TAG_LEN: usize = 16;
/// Field width of a TLV value-length (`base.h`: `TLV_VAL_LEN = 16`), space padded.
const TLV_VAL_LEN: usize = 16;
/// The one TLV the device insists on (`base.h`: `TAG_AUTH_TYPE = "authtype"`).
pub const TAG_AUTH_TYPE: &str = "authtype";
/// Capabilities the host advertises (`base.h`: `TAG_SUPPORT_FEATURE = "supportfeatures"`).
pub const TAG_SUPPORT_FEATURES: &str = "supportfeatures";
/// `AuthVerifyType::RSA_3072_SHA512` — the scheme we advertise (`define_enum.h`).
pub const AUTH_VERIFY_RSA_3072_SHA512: u32 = 1;

/// Append one TLV pair: tag padded to 16, length padded to 16, then the value itself.
fn tlv_append(out: &mut String, tag: &str, value: &str) {
    let mut tag = tag.to_string();
    while tag.len() < TLV_TAG_LEN {
        tag.push(' ');
    }
    let mut len = value.len().to_string();
    while len.len() < TLV_VAL_LEN {
        len.push(' ');
    }
    out.push_str(&tag);
    out.push_str(&len);
    out.push_str(value);
}

/// The `buf` a host sends in its opening handshake.
///
/// Two TLVs, exactly as a real host sends them: the auth scheme it can do, and the capability
/// list whose first element is the host version string. The rest of the list names the transport
/// (`TCP`), the host OS token, and optional features — the daemon reads `authtype` and ignores
/// the rest, but sending both keeps the frame byte-compatible with what it expects.
fn opening_buf(version_tag: &str) -> String {
    let mut buf = String::new();
    tlv_append(
        &mut buf,
        TAG_AUTH_TYPE,
        &AUTH_VERIFY_RSA_3072_SHA512.to_string(),
    );
    let features = format!("{version_tag},TCP,win,heartbeat");
    tlv_append(&mut buf, TAG_SUPPORT_FEATURES, &features);
    buf
}

// ── authentication ───────────────────────────────────────────────────────────────────────────

/// Separator between the host name and the PEM key in the public-key `buf`.
///
/// Captured from a real host: `"SURFACE-YCHONG" 0x0c "-----BEGIN PUBLIC KEY-----\n..."`. A
/// newline here is silently accepted by the parser but the key never verifies.
const PUBKEY_SEPARATOR: char = '\u{0c}';

/// Length a host public key must have for the daemon to accept it as known
/// (`HdcDaemon::AlreadyInKnownHosts` in daemon.cpp compares against 625).
pub const KNOWN_HOST_KEY_LEN: usize = 625;

/// The host key pair a device remembers (`auth.cpp`: `hdckey` / `hdckey.pub` under `~/.harmony`).
pub struct HostIdentity {
    pub public_key_pem: String,
    pub private_key: rsa::RsaPrivateKey,
}

impl HostIdentity {
    /// Load the key pair `hdc` itself uses, so no separate pairing is needed.
    pub fn load_from_home() -> Result<Self, String> {
        use rsa::pkcs8::DecodePrivateKey;
        let home = std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .map_err(|_| "cannot locate the home directory".to_string())?;
        let dir = std::path::Path::new(&home).join(".harmony");
        let pub_path = dir.join("hdckey.pub");
        let pri_path = dir.join("hdckey");
        // A device that has never paired has no key of its own; make one instead of
        // failing the first connection.
        if !pub_path.exists() || !pri_path.exists() {
            return Self::generate_in(&dir);
        }
        let public_key_pem = std::fs::read_to_string(&pub_path)
            .map_err(|e| format!("read {}: {e}", pub_path.display()))?;
        // The daemon only treats a key as known when its PEM is exactly 625 bytes
        // (`AlreadyInKnownHosts`), i.e. RSA-3072. Anything shorter re-prompts on every
        // connection, so a pair from an older build is replaced instead of reused.
        if public_key_pem.len() != KNOWN_HOST_KEY_LEN {
            return Self::generate_in(&dir);
        }
        let private_pem = std::fs::read_to_string(&pri_path)
            .map_err(|e| format!("read {}: {e}", pri_path.display()))?;
        let private_key = rsa::RsaPrivateKey::from_pkcs8_pem(&private_pem)
            .map_err(|e| format!("parse {}: {e}", pri_path.display()))?;
        crate::ffi::trace(&format!(
            "identity: loaded {} len={}",
            Self::fingerprint(&public_key_pem),
            public_key_pem.len()
        ));
        Ok(Self {
            public_key_pem,
            private_key,
        })
    }

    /// Short digest of the public key, so the trace shows whether the same pair is being
    /// reused across launches or a new one is minted every time.
    fn fingerprint(pem: &str) -> String {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(pem.as_bytes());
        digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
    }

    /// Writes a fresh RSA host pair under `dir`, the same shape `hdc` keeps in
    /// `~/.harmony`: PKCS#8 private key, SPKI public key.
    fn generate_in(dir: &std::path::Path) -> Result<Self, String> {
        use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey, LineEnding};
        let mut rng = rand::thread_rng();
        let private_key = rsa::RsaPrivateKey::new(&mut rng, 3072)
            .map_err(|e| format!("generate host key: {e}"))?;
        let private_pem = private_key
            .to_pkcs8_pem(LineEnding::LF)
            .map_err(|e| format!("encode host key: {e}"))?
            .to_string();
        let mut public_pem = private_key
            .to_public_key()
            .to_public_key_pem(LineEnding::LF)
            .map_err(|e| format!("encode host public key: {e}"))?;
        // The daemon stores and looks up this string with a hardcoded length test of 625
        // (`AlreadyInKnownHosts`), so a shorter encoding never counts as known and every
        // connection re-prompts. Pad to that length; PEM parsers ignore trailing newlines.
        while public_pem.len() < KNOWN_HOST_KEY_LEN {
            public_pem.push('\n');
        }
        std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        std::fs::write(dir.join("hdckey"), &private_pem)
            .map_err(|e| format!("write hdckey: {e}"))?;
        std::fs::write(dir.join("hdckey.pub"), &public_pem)
            .map_err(|e| format!("write hdckey.pub: {e}"))?;
        crate::ffi::trace(&format!(
            "identity: generated {} len={}",
            Self::fingerprint(&public_pem),
            public_pem.len()
        ));
        Ok(Self {
            public_key_pem: public_pem,
            private_key,
        })
    }

    /// The `buf` that carries this identity to the device.
    fn public_key_buf(&self, hostname: &str) -> String {
        format!("{hostname}{PUBKEY_SEPARATOR}{}", self.public_key_pem)
    }

    /// Sign the device's challenge. The daemon verifies with RSA-PSS over SHA-512 and an
    /// automatic salt length (`daemon.cpp: EVP_PKEY_CTX_set_rsa_padding(RSA_PKCS1_PSS_PADDING)`),
    /// so a PKCS#1 v1.5 signature is rejected with `[E000010]:Auth failed`.
    fn sign_token(&self, token: &[u8]) -> Result<String, String> {
        use base64::Engine as _;
        use rsa::pss::SigningKey;
        use rsa::signature::{RandomizedSigner, SignatureEncoding};
        use sha2::Sha512;

        let signing_key = SigningKey::<Sha512>::new(self.private_key.clone());
        let mut rng = rand::thread_rng();
        let signature = signing_key.sign_with_rng(&mut rng, token);
        Ok(base64::engine::general_purpose::STANDARD.encode(signature.to_bytes()))
    }
}

/// Where the host name lands in the handshake.
fn host_name() -> String {
    if let Ok(name) = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")) {
        if !name.is_empty() {
            return name;
        }
    }
    crate::support::platform::hostname().unwrap_or_else(|| "localhost".to_string())
}

/// What the device's first reply (to the opening capability frame) permits.
///
/// `Ok(true)` means the device already considers the session authenticated (`AUTH_OK`), so
/// there is no token to sign and the handshake is complete. `Ok(false)` means the usual
/// public-key/signature exchange must run. (The TLV report the old `exec` displayed was the
/// only reader of these fields; it retired with the command.)
fn opening_reply_outcome(reply: &SessionHandShake) -> Result<bool, String> {
    match reply.auth_type {
        // 3 = AUTH_PUBLICKEY: the device does not know our key yet and wants it.
        AUTH_PUBLICKEY => Ok(false),
        // 4 = AUTH_OK: the device needs no authentication (the HarmonyOS emulator
        // answers the opening frame this way). The session is usable as-is.
        AUTH_OK => Ok(true),
        // 0 = AUTH_NONE / 2 = AUTH_SIGNATURE: states this client cannot complete
        // from the opening reply. Keep the raw value so the failure is diagnosable.
        auth_type @ (AUTH_NONE | AUTH_SIGNATURE) => Err(format!(
            "expected AUTH_PUBLICKEY or AUTH_OK, device answered auth_type={auth_type} ({})",
            reply.buf
        )),
        other => Err(format!(
            "expected AUTH_PUBLICKEY or AUTH_OK, device answered auth_type={other} ({})",
            reply.buf
        )),
    }
}

/// Open an authenticated connection to `addr` for one command session (connect + handshake).
///
/// The typed command paths (`shell::run`, `file::push`, `file::pull`) take the connection from
/// here; there is no second entry that opens and authenticates.
pub fn open_session(
    addr: &str,
    version: &str,
    identity: &HostIdentity,
    timeout: Duration,
) -> Result<HdcConn, String> {
    Ok(open_session_report(addr, version, Some(identity), timeout)?.0)
}

/// Open a session and keep the daemon's last handshake reply (its version, auth state).
///
/// `identity` is optional so callers that only need the opening capability exchange
/// (`checkserver`, `device list` discovery) can stop there; a daemon that then demands a key
/// fails with a named error instead of signing with an empty identity.
pub fn open_session_report(
    addr: &str,
    version: &str,
    identity: Option<&HostIdentity>,
    timeout: Duration,
) -> Result<(HdcConn, SessionHandShake), String> {
    let mut conn = HdcConn::connect_device(addr, timeout)?;
    let reply = handshake(&mut conn, addr, version, identity)?;
    Ok((conn, reply))
}

/// What a daemon answered to the opening capability frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerProbe {
    /// Protocol version the daemon echoed (empty on old builds).
    pub version: String,
    /// `AuthType` the daemon is in: `AUTH_PUBLICKEY` (3) wants our key, `AUTH_OK` (4) trusts us.
    pub auth_type: u32,
    /// The banner, always `OHOS HDC` for a real daemon.
    pub banner: String,
    /// The connect key the daemon echoed.
    pub connect_key: String,
}

/// Check that an hdc daemon answers at `addr` without authenticating.
///
/// One opening frame, one reply: the `checkserver` and discovery probe. A TCP port that
/// answers with anything other than the hdc banner is rejected, so a random service is never
/// reported as a device.
pub fn probe_server(addr: &str, version: &str, timeout: Duration) -> Result<ServerProbe, String> {
    let mut conn = HdcConn::connect_device(addr, timeout)?;
    let session_id: u32 = rand::random::<u32>() & 0x7fff_ffff;
    conn.set_session_id(session_id);
    let reply = opening_frame(&mut conn, addr, version, session_id)?;
    if reply.banner != HANDSHAKE_MESSAGE {
        return Err(format!(
            "{addr} answered {:?}, not the hdc banner {HANDSHAKE_MESSAGE:?}",
            reply.banner
        ));
    }
    Ok(ServerProbe {
        version: reply.version,
        auth_type: reply.auth_type,
        banner: reply.banner,
        connect_key: reply.connect_key,
    })
}

/// Run a command and hand its output over as it arrives.
///
/// A wrapped command (`shell::run`) can report a remote status because it waits for the task to
/// exit; a follower (`hilog -r`, a log tail) must not be wrapped, because it never returns. The
/// device closes the task channel when the command exits, so an idle stretch that long means
/// the stream stalled and the caller is told to reconnect.
pub fn shell_stream<F>(
    addr: &str,
    version: &str,
    identity: &HostIdentity,
    command: &str,
    idle: Duration,
    stop: &std::sync::atomic::AtomicBool,
    mut on_chunk: F,
) -> Result<(), String>
where
    F: FnMut(&str),
{
    let mut conn = HdcConn::connect_device(addr, Duration::from_secs(10))?;
    handshake(&mut conn, addr, version, Some(identity))?;
    let channel = new_channel_id();
    let protect = PayloadProtect {
        channel_id: channel,
        command_flag: CMD_UNITY_EXECUTE,
        check_sum: 0,
        v_code: V_CODE,
    };
    let mut cmdline = command.as_bytes().to_vec();
    cmdline.push(0);
    conn.send_packet(protect, &cmdline)?;
    conn.set_read_timeout(idle)?;
    loop {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(());
        }
        match conn.recv_packet() {
            Ok((p, payload)) => {
                if p.command_flag == CMD_KERNEL_CHANNEL_CLOSE && p.channel_id == channel {
                    return Ok(());
                }
                if p.channel_id == channel && !payload.is_empty() {
                    on_chunk(&String::from_utf8_lossy(&payload));
                }
            }
            Err(RecvError::Timeout) => return Err("stream idle timeout".to_string()),
            Err(error) => return Err(format!("stream ended: {error}")),
        }
    }
}

/// Install one package on the device and return whatever the installer reports.
///
/// The sequence mirrors `hdc install`: a `TransferConfig` whose `functionName` is `install` and
/// whose destination path is left empty (the daemon picks the staging name), the package bytes,
/// then the result the daemon streams back. There is no explicit finish frame for this flow.
pub fn install(
    addr: &str,
    version: &str,
    identity: &HostIdentity,
    package: &std::path::Path,
    timeout: Duration,
) -> Result<String, String> {
    install_with_options(addr, version, identity, package, "", timeout)
}

/// [`install`] with the option string `hdc install` would forward.
///
/// `hdc install -r -u 100 x.hap` sets `TransferConfig.options = "-r -u 100"` on the host
/// (`src/host/host_app.cpp:BeginInstall` keeps every token that starts with `-`), and the daemon
/// expands that string to `bm install -r -u 100 -p <staging>`
/// (`src/daemon/daemon_app.cpp:PackageShell`). The field is part of a device-side command line:
/// callers pass tokens they built themselves (switches and a numeric user id), never user text.
pub fn install_with_options(
    addr: &str,
    version: &str,
    identity: &HostIdentity,
    package: &std::path::Path,
    options: &str,
    timeout: Duration,
) -> Result<String, String> {
    let mut conn = HdcConn::connect_device(addr, timeout)?;
    handshake(&mut conn, addr, version, Some(identity))?;
    install_on(&mut conn, package, options, timeout)
}

/// The transfer itself on an already authenticated connection: what
/// [`install_with_options`] runs after the handshake, and the test seam for the loopback daemon.
pub(crate) fn install_on(
    conn: &mut HdcConn,
    package: &std::path::Path,
    options: &str,
    timeout: Duration,
) -> Result<String, String> {
    let data = std::fs::read(package).map_err(|e| format!("read {}: {e}", package.display()))?;
    let channel = new_channel_id();
    let frame = |cmd: u16| PayloadProtect {
        channel_id: channel,
        command_flag: cmd,
        check_sum: 0,
        v_code: V_CODE,
    };

    // Direct-TCP daemon session: wake the transfer task first (the daemon
    // creates the task for WAKEUP_SLAVETASK, then routes APP_* frames to it),
    // then announce the install.
    conn.send_packet(frame(CMD_KERNEL_WAKEUP_SLAVETASK), &[])?;
    if Switch::UsbDebug.on() {
        eprintln!("[install] wakeup sent");
    }
    // No ack for the wakeup frame: the daemon creates the task and moves on
    // without replying (its dispatch has no handler), and the next frame on
    // this channel is the one that answers.
    // The daemon stages the streamed bytes under this name and hands it to the installer; keep
    // the package's own extension (`.hap` / `.hsp`) so the staged file is the same kind of
    // package the device is asked to install.
    let extension = package
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("hap");
    let staging = format!("{:x}.{}", rand::random::<u32>(), extension);
    let mut config = Vec::new();
    put_uint(&mut config, 1, data.len() as u64);
    put_uint(&mut config, 2, 0);
    put_uint(&mut config, 3, 0);
    put_str(&mut config, 4, options);
    put_str(&mut config, 5, "");
    put_str(&mut config, 6, &staging);
    put_uint(&mut config, 7, 0);
    put_uint(&mut config, 8, 0);
    put_uint(&mut config, 9, 0);
    put_str(&mut config, 10, "install");
    put_str(&mut config, 11, "");
    if Switch::UsbDebug.on() {
        eprintln!("[install] app_check sending {} bytes", config.len());
    }
    conn.send_packet(frame(CMD_APP_CHECK), &config)?;
    if Switch::UsbDebug.on() {
        eprintln!("[install] app_check sent, waiting ack");
    }
    // The daemon opens the staging file asynchronously and answers APP_BEGIN;
    // streaming before that leaves its fd unset and every write fails with
    // EBADF (device log: `WhenTransferFinish with errno:9`, 0/2782537 bytes).
    let mut opened = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    conn.set_read_timeout(std::time::Duration::from_secs(3))?;
    while std::time::Instant::now() < deadline {
        match conn.recv_packet() {
            Ok((p, ack)) => {
                if p.command_flag == CMD_APP_BEGIN {
                    opened = true;
                    break;
                }
                if p.command_flag != CMD_KERNEL_CHANNEL_CLOSE {
                    let text = String::from_utf8_lossy(&ack);
                    let text = text.trim().trim_start_matches('\0').trim();
                    if !text.is_empty() {
                        return Err(format!(
                            "install refused (flag={}): {}",
                            p.command_flag, text
                        ));
                    }
                }
            }
            Err(RecvError::Timeout) => continue,
            Err(error) => return Err(format!("install: {error}")),
        }
    }
    if !opened {
        return Err("install refused: no APP_BEGIN from the device".to_string());
    }
    conn.set_read_timeout(timeout)?;

    // Stream the package in bounded chunks. No per-chunk acknowledgement: the
    // daemon writes at `header.index` (a byte offset into the file) and sends a
    // result frame only when the transfer completes (modern Rust daemon; the old
    // C++ daemon's per-chunk acks are gone).
    // Header layout (FILE_PACKAGE_HEAD = 64): SerialStruct fields then zero
    // padding; payload follows at offset 64.
    let mut pos: u64 = 0;
    for chunk in data.chunks(FILE_CHUNK) {
        let mut payload = Vec::new();
        put_uint(&mut payload, 1, pos);
        put_uint(&mut payload, 2, 0);
        put_uint(&mut payload, 3, chunk.len() as u64);
        put_uint(&mut payload, 4, chunk.len() as u64);
        payload.resize(FILE_PACKAGE_HEAD, 0);
        payload.extend_from_slice(chunk);
        conn.send_packet(frame(CMD_APP_DATA), &payload)?;
        pos += chunk.len() as u64;
    }
    if Switch::UsbDebug.on() {
        eprintln!("[install] {} bytes sent, awaiting result", pos);
    }
    // The daemon installs once the byte count matches the announced size, then
    // replies with the outcome (mode byte + text).
    let (_, mut reply) = conn.recv_packet().map_err(String::from)?;
    if Switch::UsbDebug.on() {
        eprintln!(
            "[install] result frame {} bytes hex={:02x?}",
            reply.len(),
            &reply[..reply.len().min(24)]
        );
    }
    // A short frame is the daemon's begin/feature marker; the installer's own
    // message is longer, so only wait when the payload is still tiny. Heartbeats
    // (`command:5000`) are never the result.
    if reply.len() <= 8 {
        conn.set_read_timeout(std::time::Duration::from_secs(20))?;
        while let Ok((p, more)) = conn.recv_packet() {
            if p.command_flag != HEARTBEAT_FLAG && more.len() > reply.len() {
                reply = more;
                break;
            }
        }
    }
    // The reply opens with two status bytes before the human-readable text.
    let text = if reply.len() > 2 && reply[0] == 1 {
        String::from_utf8_lossy(&reply[2..]).to_string()
    } else {
        String::from_utf8_lossy(&reply).to_string()
    };
    let text = text.trim().to_string();
    if Switch::UsbDebug.on() {
        eprintln!("[install] device says: {text}");
    }
    // The daemon reports failure as plain text ("error: failed to install …"); a
    // transport-level success without a clean "success" word is not an install.
    let lowered = text.to_ascii_lowercase();
    if lowered.contains("fail") || lowered.contains("error") {
        return Err(format!("device rejected the package: {text}"));
    }
    Ok(text)
}

/// Send only the opening capability frame; the daemon answers with its auth state.
///
/// This buf is mandatory: `HdcDaemon::GetServerCapability` only selects RSA_3072_SHA512 when
/// it can parse a TLV map carrying `authtype=1`; with an empty buf it logs "maybe old version
/// client", verifies against the legacy RSA_ENCRYPT scheme, and our SHA-512 signature fails
/// (`HandDaemonAuthSignature auth failed`).
fn opening_frame(
    conn: &mut HdcConn,
    addr: &str,
    version: &str,
    session_id: u32,
) -> Result<SessionHandShake, String> {
    let message = SessionHandShake {
        banner: HANDSHAKE_MESSAGE.to_string(),
        auth_type: AUTH_NONE,
        session_id,
        connect_key: addr.to_string(),
        buf: opening_buf(version),
        version: version.to_string(),
    };
    exchange(conn, &message)
}

/// The three-step auth exchange on an already-open connection.
fn handshake(
    conn: &mut HdcConn,
    addr: &str,
    version: &str,
    identity: Option<&HostIdentity>,
) -> Result<SessionHandShake, String> {
    // A fresh id every connection: the daemon keeps per-session auth state, and reusing an id
    // that already authenticated makes it answer `... is already, ... refused!`.
    let session_id: u32 = rand::random::<u32>() & 0x7fff_ffff;
    conn.set_session_id(session_id);

    // Step 1: capabilities. The daemon answers with the auth state it wants.
    let mut reply = opening_frame(conn, addr, version, session_id)?;
    if opening_reply_outcome(&reply)? {
        return Ok(reply);
    }
    let identity = identity
        .ok_or_else(|| format!("{addr} requires authentication, but no host identity was given"))?;
    let hostname = host_name();
    let step = |buf: String, auth_type: u32| SessionHandShake {
        banner: HANDSHAKE_MESSAGE.to_string(),
        auth_type,
        session_id,
        connect_key: addr.to_string(),
        buf,
        version: version.to_string(),
    };

    // Step 2: the public key. The daemon answers with a 20-byte challenge token.
    reply = exchange(
        conn,
        &step(identity.public_key_buf(&hostname), AUTH_PUBLICKEY),
    )?;
    // A device that already trusts this key answers the public-key step with AUTH_OK and
    // skips the challenge: the daemon log shows `RsaSignVerify: sign verify success`
    // followed by `auth success`, so treating that as a failure drops a working session.
    if reply.auth_type == AUTH_OK {
        return Ok(reply);
    }
    if reply.auth_type != AUTH_SIGNATURE {
        return Err(format!(
            "expected AUTH_SIGNATURE, device answered auth_type={} ({})",
            reply.auth_type, reply.buf
        ));
    }
    let token = reply.buf.as_bytes().to_vec();
    if token.len() != RSA_TOKEN_SIZE {
        return Err(format!(
            "challenge token is {} bytes, expected {RSA_TOKEN_SIZE}",
            token.len()
        ));
    }

    // Step 3: prove possession of the private key.
    let signature = identity.sign_token(&token)?;
    reply = exchange(conn, &step(signature, AUTH_SIGNATURE))?;
    if reply.auth_type != AUTH_OK {
        return Err(format!(
            "authentication failed: auth_type={} ({})",
            reply.auth_type, reply.buf
        ));
    }

    Ok(reply)
}

fn exchange(conn: &mut HdcConn, message: &SessionHandShake) -> Result<SessionHandShake, String> {
    let encoded = message.encode();
    if Switch::UsbDebug.on() {
        eprintln!(
            "[frame] send handshake {}B tail={:02x?}",
            encoded.len(),
            &encoded[encoded.len().saturating_sub(20)..]
        );
    }
    conn.send_packet(HANDSHAKE_PROTECT, &encoded)?;
    // USB devices emit a short session-notice frame (field1=version, empty
    // auth) before the real handshake reply; skip such lead-in frames.
    for _ in 0..4 {
        let (_, payload) = conn.recv_packet()?;
        let reply = SessionHandShake::decode(&payload)?;
        if reply.auth_type != AUTH_NONE || !reply.buf.is_empty() {
            return Ok(reply);
        }
        if Switch::UsbDebug.on() {
            eprintln!("[frame] skipping lead-in handshake frame {}", payload.len());
        }
    }
    Err("no handshake reply (only lead-in frames)".to_string())
}

// ── transport ────────────────────────────────────────────────────────────────────────────────

/// The byte channel under an `HdcConn`.
///
/// hdc reaches a device over two different transports: TCP to `hdcd`'s listening port, and
/// USB bulk endpoints. Only the frame format is shared, so the connection holds a boxed
/// reader/writer and each transport supplies its own.
pub trait Transport: Read + Write {
    /// Adjust the read timeout mid-session (shell output arrives in bursts on
    /// an open channel). TCP forwards to the socket; USB forwards to nusb.
    fn set_read_timeout(&mut self, _d: Duration) -> Result<(), String> {
        Ok(())
    }

    /// The transport-level session id written into USB packet headers. TCP has
    /// no transport envelope, so only the USB transport implements this.
    fn set_session_id(&mut self, _session_id: u32) {}

    /// How long a single read may block while a caller polls for cancellation.
    ///
    /// TCP can use short slices safely. USB cannot: a bulk transfer that times out half way
    /// through an envelope loses the bytes it already consumed, so it keeps one blocking read
    /// bounded by the operation's own idle budget instead.
    fn poll_slice(&self) -> Option<Duration> {
        Some(Duration::from_millis(250))
    }
}

impl std::fmt::Debug for dyn Transport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Transport")
    }
}

impl Transport for TcpStream {
    fn set_read_timeout(&mut self, d: Duration) -> Result<(), String> {
        TcpStream::set_read_timeout(self, Some(d)).map_err(|e| format!("set read timeout: {e}"))
    }
}

/// Why a frame could not be read.
#[derive(Debug)]
pub enum RecvError {
    /// The read timed out before a complete frame arrived; the connection is still usable.
    Timeout,
    /// The peer closed the connection.
    Closed,
    /// The bytes on the wire are not a frame this protocol understands.
    Protocol(String),
    /// The transport itself failed.
    Io(String),
}

impl std::fmt::Display for RecvError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout => write!(f, "read timed out"),
            Self::Closed => write!(f, "connection closed by the peer"),
            Self::Protocol(e) => write!(f, "protocol error: {e}"),
            Self::Io(e) => write!(f, "transport error: {e}"),
        }
    }
}

impl From<RecvError> for String {
    fn from(e: RecvError) -> Self {
        e.to_string()
    }
}

/// Upper bound on one frame body. Shell frames are at most the daemon's IO buffer and file
/// frames add a 64-byte header to a 60 KiB chunk, so this is far above anything legitimate and
/// still rejects a garbled length before allocating it.
const MAX_FRAME_BODY: usize = 8 * 1024 * 1024;

/// A connection that speaks the hdc frame format over a boxed transport
/// (TCP or USB).
///
/// Frames are assembled in an internal buffer, so a read that times out in the middle of a
/// frame keeps what it already has and the next read continues where it stopped. That is what
/// lets the shell and file paths poll for cancellation without corrupting the stream.
pub struct HdcConn {
    stream: Box<dyn Transport>,
    pending: Vec<u8>,
}

impl HdcConn {
    /// Connect to a device's `hdcd` listening port (`8710` by default on a device).
    pub fn connect(addr: &str, timeout: Duration) -> Result<Self, String> {
        let socket = addr
            .to_socket_addrs()
            .map_err(|e| format!("resolve {addr}: {e}"))?
            .next()
            .ok_or_else(|| format!("{addr} resolved to nothing"))?;
        let stream = TcpStream::connect_timeout(&socket, timeout)
            .map_err(|e| format!("connect {addr}: {e}"))?;
        stream
            .set_read_timeout(Some(timeout))
            .map_err(|e| format!("set read timeout: {e}"))?;
        stream
            .set_write_timeout(Some(timeout))
            .map_err(|e| format!("set write timeout: {e}"))?;
        Ok(Self {
            stream: Box::new(stream),
            pending: Vec::new(),
        })
    }

    /// Connect by target: `<host>:<port>` over TCP, a USB serial over the
    /// native USB transport.
    pub fn connect_device(target: &str, timeout: Duration) -> Result<Self, String> {
        if target.contains(':') {
            return Self::connect(target, timeout);
        }
        #[cfg(feature = "usb")]
        {
            let usb = crate::device::usb::UsbTransport::open(target, timeout)?;
            Ok(Self {
                stream: Box::new(usb),
                pending: Vec::new(),
            })
        }
        #[cfg(not(feature = "usb"))]
        {
            Err(format!(
                "USB transport is not part of this build; give <host>:<port> instead of {target}"
            ))
        }
    }

    /// Wrap an already-connected stream. Test support: the fake daemon owns the other end.
    #[cfg(test)]
    pub(crate) fn from_tcp(stream: TcpStream) -> Self {
        Self {
            stream: Box::new(stream),
            pending: Vec::new(),
        }
    }

    /// Adjust the read timeout mid-session (used for shell output where the
    /// device keeps the channel open after answering).
    pub fn set_read_timeout(&mut self, d: Duration) -> Result<(), String> {
        self.stream.set_read_timeout(d)
    }

    /// Push the handshake session id down to the transport (USB packet headers).
    pub fn set_session_id(&mut self, session_id: u32) {
        self.stream.set_session_id(session_id);
    }

    /// Read granularity for cancellation polling, when the transport supports it.
    pub(crate) fn poll_slice(&self) -> Option<Duration> {
        self.stream.poll_slice()
    }

    /// Send one framed packet: head, then `PayloadProtect`, then the payload.
    pub fn send_packet(&mut self, protect: PayloadProtect, payload: &[u8]) -> Result<(), String> {
        self.stream
            .write_all(&frame_bytes(protect, payload))
            .map_err(|e| format!("send: {e}"))
    }

    /// Read exactly one framed packet, buffering across short reads and timeouts.
    pub fn recv_packet(&mut self) -> Result<(PayloadProtect, Vec<u8>), RecvError> {
        loop {
            if let Some(frame) = self.take_frame()? {
                return Ok(frame);
            }
            self.fill()?;
        }
    }

    fn take_frame(&mut self) -> Result<Option<(PayloadProtect, Vec<u8>)>, RecvError> {
        if self.pending.len() < HEAD_LEN {
            return Ok(None);
        }
        let head = PayloadHead::decode(&self.pending[..HEAD_LEN]).map_err(RecvError::Protocol)?;
        let protect_len = usize::from(head.head_size);
        let body_len = head.data_size as usize;
        if body_len > MAX_FRAME_BODY {
            return Err(RecvError::Protocol(format!(
                "frame body {body_len} bytes exceeds the {MAX_FRAME_BODY}-byte limit"
            )));
        }
        let total = HEAD_LEN + protect_len + body_len;
        if self.pending.len() < total {
            return Ok(None);
        }
        let protect = PayloadProtect::decode(&self.pending[HEAD_LEN..HEAD_LEN + protect_len])
            .map_err(RecvError::Protocol)?;
        let payload = self.pending[HEAD_LEN + protect_len..total].to_vec();
        self.pending.drain(..total);
        Ok(Some((protect, payload)))
    }

    fn fill(&mut self) -> Result<(), RecvError> {
        let mut chunk = [0u8; 64 * 1024];
        match self.stream.read(&mut chunk) {
            Ok(0) => Err(RecvError::Closed),
            Ok(n) => {
                self.pending.extend_from_slice(&chunk[..n]);
                Ok(())
            }
            Err(error) => Err(classify_read_error(error)),
        }
    }
}

/// USB backends collapse every endpoint error into `io::Error::other`, so a timeout is spelled
/// only in the message there; TCP reports `WouldBlock`/`TimedOut` directly.
fn classify_read_error(error: std::io::Error) -> RecvError {
    match error.kind() {
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => RecvError::Timeout,
        std::io::ErrorKind::UnexpectedEof => RecvError::Closed,
        _ => {
            let text = error.to_string();
            let lowered = text.to_ascii_lowercase();
            if lowered.contains("timed out") || lowered.contains("timeout") {
                RecvError::Timeout
            } else {
                RecvError::Io(text)
            }
        }
    }
}

/// Encode one frame. Shared with the fake daemon so tests speak the same bytes.
pub(crate) fn frame_bytes(protect: PayloadProtect, payload: &[u8]) -> Vec<u8> {
    let protect_bytes = protect.encode();
    let head = PayloadHead {
        reserve: [0, 0],
        protocol_ver: VER_PROTOCOL,
        head_size: protect_bytes.len() as u16,
        data_size: payload.len() as u32,
    };
    let mut frame = Vec::with_capacity(HEAD_LEN + protect_bytes.len() + payload.len());
    frame.extend_from_slice(&head.encode());
    frame.extend_from_slice(&protect_bytes);
    frame.extend_from_slice(payload);
    frame
}

/// A random task channel id. Channel 0 is the session channel, so it is never handed out.
pub(crate) fn new_channel_id() -> u32 {
    loop {
        let id = rand::random::<u32>() & 0x7fff_ffff;
        if id != 0 {
            return id;
        }
    }
}

#[cfg(test)]
mod frame_tests {
    use super::*;

    /// The captured 178-byte client handshake was `11 + 8 + 159`; the head must decode to those
    /// two lengths from the bytes that were actually on the wire.
    #[test]
    fn captured_client_frame_head_decodes() {
        let head_bytes = [
            0x48, 0x57, 0x00, 0x00, 0x01, 0x00, 0x08, 0x00, 0x00, 0x00, 0x9f,
        ];
        let head = PayloadHead::decode(&head_bytes).unwrap();
        assert_eq!(head.protocol_ver, 0x01);
        assert_eq!(head.head_size, 8);
        assert_eq!(head.data_size, 159);
    }

    /// The server's 99-byte answer used the same head shape, 8 bytes of protect and 80 of payload.
    #[test]
    fn captured_server_frame_head_decodes() {
        let head_bytes = [
            0x48, 0x57, 0x00, 0x00, 0x01, 0x00, 0x08, 0x00, 0x00, 0x00, 0x50,
        ];
        let head = PayloadHead::decode(&head_bytes).unwrap();
        assert_eq!(head.head_size, 8);
        assert_eq!(head.data_size, 80);
    }

    /// A frame that does not open with `HW` is not ours; refusing it early keeps a stray byte
    /// from being read as a length.
    #[test]
    fn wrong_flag_is_rejected() {
        let bad = [0x00u8; HEAD_LEN];
        assert!(PayloadHead::decode(&bad).is_err());
    }

    /// Encoding a head and decoding it back must round-trip every field.
    #[test]
    fn head_round_trips() {
        let head = PayloadHead {
            reserve: [0, 0],
            protocol_ver: VER_PROTOCOL,
            head_size: 8,
            data_size: 159,
        };
        assert_eq!(PayloadHead::decode(&head.encode()).unwrap(), head);
    }
}

#[cfg(test)]
mod handshake_tests {
    use super::*;

    /// The captured client handshake carried banner, authType=0, sessionId, connectKey, buf and
    /// version. Decoding the captured protobuf prefix must recover those fields.
    #[test]
    fn captured_handshake_prefix_decodes() {
        let mut payload = Vec::new();
        put_str(&mut payload, 1, "OHOS HDC");
        put_uint(&mut payload, 2, 0);
        put_uint(&mut payload, 3, 0);
        put_str(&mut payload, 4, "127.0.0.1:9999");
        let h = SessionHandShake::decode(&payload).unwrap();
        assert_eq!(h.banner, "OHOS HDC");
        assert_eq!(h.auth_type, 0);
        assert_eq!(h.connect_key, "127.0.0.1:9999");
    }

    /// A device that needs no authentication (the HarmonyOS emulator) answers the
    /// opening frame with `AUTH_OK`; that must complete the handshake, not fail with
    /// "expected AUTH_PUBLICKEY".
    #[test]
    fn auth_ok_at_opening_completes_the_handshake() {
        let mut buf = String::new();
        tlv_append(&mut buf, "emgmsg", "0");
        tlv_append(&mut buf, "devname", "localhost");
        tlv_append(&mut buf, "daemonauthstatus", "7 SUCCESS");
        let reply = SessionHandShake::decode(
            &SessionHandShake {
                banner: HANDSHAKE_MESSAGE.into(),
                auth_type: AUTH_OK,
                session_id: 4242,
                connect_key: "127.0.0.1:5555".into(),
                buf,
                version: "Ver: 3.2.0".into(),
            }
            .encode(),
        )
        .expect("device reply decodes");

        assert!(opening_reply_outcome(&reply).expect("AUTH_OK must not be an error"));

        // The normal device (needing the key exchange) must still get the challenge path.
        let mut normal = reply.clone();
        normal.auth_type = AUTH_PUBLICKEY;
        assert!(
            !opening_reply_outcome(&normal).expect("AUTH_PUBLICKEY is not an error"),
            "AUTH_PUBLICKEY must run the exchange"
        );

        // The fix must not become "anything but AUTH_PUBLICKEY is accepted": 2 stays
        // an error that names the value it actually saw.
        let mut wrong = reply.clone();
        wrong.auth_type = AUTH_SIGNATURE;
        let err = opening_reply_outcome(&wrong).unwrap_err();
        assert!(err.contains("auth_type=2"), "{err}");
    }

    /// A round-trip over all six fields keeps the message intact.
    #[test]
    fn handshake_round_trips() {
        let h = SessionHandShake {
            banner: HANDSHAKE_MESSAGE.into(),
            auth_type: 3,
            session_id: 7,
            connect_key: "192.168.1.3:8710".into(),
            buf: "authtype       1           1".into(),
            version: "Ver: 3.2.0".into(),
        };
        assert_eq!(SessionHandShake::decode(&h.encode()).unwrap(), h);
    }

    /// `PayloadProtect` from the captured frame was `08 00 10 01 18 00 20 09`, i.e. channel 0,
    /// commandFlag 1, checkSum 0, vCode 9.
    #[test]
    fn captured_protect_decodes() {
        let bytes = [0x08, 0x00, 0x10, 0x01, 0x18, 0x00, 0x20, 0x09];
        let p = PayloadProtect::decode(&bytes).unwrap();
        assert_eq!(p.channel_id, 0);
        assert_eq!(p.command_flag, 1);
        assert_eq!(p.check_sum, 0);
        assert_eq!(p.v_code, 9);
    }

    /// A varint that never terminates must be an error, not an infinite loop.
    #[test]
    fn unterminated_varint_is_an_error() {
        let bytes = [0x80u8; 12];
        assert!(PayloadProtect::decode(&bytes).is_err());
    }
}

#[cfg(test)]
mod wire_probe {
    use super::*;

    /// Print the exact bytes the handshake puts on the wire, so a failing real-device attempt
    /// can be compared field by field against a working client.
    #[test]
    fn dump_opening_frame() {
        let buf = opening_buf("Ver: 3.2.0");
        let h = SessionHandShake {
            banner: HANDSHAKE_MESSAGE.to_string(),
            auth_type: AUTH_NONE,
            session_id: 123456789,
            connect_key: "192.168.1.3:8710".to_string(),
            buf: buf.clone(),
            version: "Ver: 3.2.0".to_string(),
        };
        let payload = h.encode();
        let protect = HANDSHAKE_PROTECT.encode();
        let head = PayloadHead {
            reserve: [0, 0],
            protocol_ver: VER_PROTOCOL,
            head_size: protect.len() as u16,
            data_size: payload.len() as u32,
        };
        let mut frame = Vec::new();
        frame.extend_from_slice(&head.encode());
        frame.extend_from_slice(&protect);
        frame.extend_from_slice(&payload);
        let hex: String = frame.iter().map(|b| format!("{b:02x}")).collect();
        println!("BUF_LEN={}", buf.len());
        println!("FRAME_LEN={}", frame.len());
        println!("FRAME_HEX={hex}");
    }
}
