use super::system_service::{SystemService, XpcMessage};
use crate::darwin::Process;
use crate::xpc::{XpcDecoder, XpcReplyBuilder};
use std::io::Write as _;
use std::sync::atomic::{AtomicU32, Ordering};

/// Minimal MobileGestalt peer: the real daemon is always present on iOS, and
/// the client library is not robust against a missing service. Accept the
/// lookup and answer queries with an empty answers dictionary so callers fall
/// back to their default values instead of crashing on the error path.
#[derive(Debug, Default)]
pub struct MobileGestaltService {
    port: AtomicU32,
}

impl MobileGestaltService {
    /// Heuristic: a MobileGestalt query carries one of the known request keys.
    fn looks_like_query(payload: &[u8]) -> bool {
        let Some(root) = XpcDecoder::parse_root(payload) else {
            return false;
        };
        let mut matched = false;
        XpcDecoder::dictionary_for_each(root, |k, _| {
            if matches!(k, b"keys" | b"Questions" | b"MsgType") {
                matched = true;
            }
        });
        matched
    }
}

impl SystemService for MobileGestaltService {
    fn name(&self) -> &'static str {
        "com.apple.mobilegestalt.xpc"
    }

    fn bootstrap_port(&self, process: &Process) -> Option<u32> {
        let existing = self.port.load(Ordering::Acquire);
        if existing != 0 && process.ports.has_receive(existing) {
            return Some(existing);
        }
        let candidate = process.ports.construct(0x10).ok()?;
        match self.port.compare_exchange(0, candidate, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => Some(candidate),
            Err(existing) => {
                process.ports.discard_unpublished(candidate);
                (existing != 0 && process.ports.has_receive(existing)).then_some(existing)
            }
        }
    }

    fn can_handle_xpc(
        &self,
        payload: &[u8],
        remote_dest: u32,
        _process: &Process,
        connections: &[u32],
    ) -> bool {
        let port = self.port.load(Ordering::Acquire);
        if port != 0 && remote_dest == port {
            return true;
        }
        // Connection ports are shared across local services; only claim a
        // connection message when it actually looks like a MobileGestalt
        // query, so we never shadow cfprefsd or runningboard traffic.
        if connections.contains(&remote_dest) && Self::looks_like_query(payload) {
            return true;
        }
        false
    }

    fn handle_xpc(
        &self,
        payload: &[u8],
        reply_port: u32,
        _remote_dest: u32,
        process: &Process,
        reply_buf: &mut [u8],
    ) -> Option<usize> {
        if let Some(console) = process.console {
            let mut writer = crate::darwin::xpc::FixedWriter::<192>::new();
            let _ = write!(writer, "[HarmoniosProbe] mobilegestalt query hex:");
            for byte in payload.iter().take(96) {
                let _ = write!(writer, "{:02x}", byte);
            }
            let _ = writeln!(writer);
            unsafe {
                console(
                    process.host_context,
                    2,
                    writer.as_bytes().as_ptr(),
                    writer.as_bytes().len(),
                );
            }
        }
        let mut builder = XpcReplyBuilder::new_simple(reply_buf, reply_port)?;
        builder.put_empty_dict(b"answers")?;
        builder.put_empty_dict(b"Answers")?;
        builder.finish()
    }

    fn handle(&self, _request: &XpcMessage) -> Option<XpcMessage> {
        None
    }
}
