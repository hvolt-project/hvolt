//! A scripted stand-in for `hdcd`, used by the device protocol tests.
//!
//! Each test hands the daemon one script. The script reads the frames the client sends and
//! answers with the frames the real daemon would, so the tests pin protocol order as well as the
//! client's parsing. Assertions inside a script run on the daemon thread; [`FakeDaemon::drop`]
//! joins that thread and turns a panic into a test failure.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::thread::JoinHandle;
use std::time::Duration;

use super::hdc_proto::V_CODE;
use super::hdc_proto::{frame_bytes, HdcConn, PayloadHead, PayloadProtect, HEAD_LEN};

/// The daemon end of one connection.
pub(crate) struct FrameIo {
    stream: TcpStream,
}

impl FrameIo {
    pub(crate) fn recv(&mut self) -> (PayloadProtect, Vec<u8>) {
        let mut head = [0u8; HEAD_LEN];
        self.stream
            .read_exact(&mut head)
            .expect("fake daemon: read frame head");
        let head = PayloadHead::decode(&head).expect("fake daemon: decode frame head");
        let mut protect = vec![0u8; usize::from(head.head_size)];
        self.stream
            .read_exact(&mut protect)
            .expect("fake daemon: read payload protect");
        let mut payload = vec![0u8; head.data_size as usize];
        self.stream
            .read_exact(&mut payload)
            .expect("fake daemon: read payload");
        let protect = PayloadProtect::decode(&protect).expect("fake daemon: decode protect");
        (protect, payload)
    }

    pub(crate) fn send(&mut self, channel: u32, command: u16, payload: &[u8]) {
        let protect = PayloadProtect {
            channel_id: channel,
            command_flag: command,
            check_sum: 0,
            v_code: V_CODE,
        };
        self.stream
            .write_all(&frame_bytes(protect, payload))
            .expect("fake daemon: write frame");
        self.stream.flush().expect("fake daemon: flush frame");
    }

    pub(crate) fn close(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// A daemon that accepts one connection, runs the script, then goes away.
pub(crate) struct FakeDaemon {
    addr: String,
    handle: Option<JoinHandle<()>>,
}

impl FakeDaemon {
    pub(crate) fn start<F>(script: F) -> Self
    where
        F: FnOnce(&mut FrameIo) + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("fake daemon: bind loopback");
        let addr = listener
            .local_addr()
            .expect("fake daemon: local address")
            .to_string();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("fake daemon: accept");
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .expect("fake daemon: read timeout");
            stream
                .set_write_timeout(Some(Duration::from_secs(10)))
                .expect("fake daemon: write timeout");
            script(&mut FrameIo { stream });
        });
        Self {
            addr,
            handle: Some(handle),
        }
    }

    /// The address the script listens on, for probes that open their own socket.
    pub(crate) fn addr(&self) -> &str {
        &self.addr
    }

    /// The client end, connected to this daemon.
    pub(crate) fn connect(&self) -> HdcConn {
        let stream = TcpStream::connect(&self.addr).expect("test client: connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("test client: read timeout");
        HdcConn::from_tcp(stream)
    }
}

impl Drop for FakeDaemon {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let failed = handle.join().is_err();
            if failed && !std::thread::panicking() {
                panic!("fake daemon script failed; see the panic above");
            }
        }
    }
}

/// The nonce a shell wrapper embeds, so the fake shell can echo it back verbatim.
pub(crate) fn nonce_of(command: &str) -> String {
    let marker = "__hvolt_n='";
    let start = command
        .find(marker)
        .unwrap_or_else(|| panic!("wrapper embeds the nonce: {command}"))
        + marker.len();
    let rest = &command[start..];
    let end = rest.find('\'').expect("fake daemon: nonce is quoted");
    rest[..end].to_string()
}

/// The exit record the wrapped command prints last.
pub(crate) fn exit_record(nonce: &str, code: u8) -> Vec<u8> {
    format!("\x1eHV.{nonce}.{code}\x1f").into_bytes()
}
