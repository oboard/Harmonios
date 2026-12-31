//! Unix domain socket IPC relay (`hub.sock`) for multi-process hosting.
//!
//! In `ExecutionMode::MultiProcess`, each iOS daemon (`launchd`, `backboardd`,
//! `SpringBoard`) runs in an isolated OS process. This relay runs inside the
//! supervisor and gives child workers a minimal, portable coordination bus for:
//! - Process registration (`pid`, service name)
//! - Bootstrap service registration & lookup (name -> owner PID / endpoint)
//! - Latest `IOSurface` scanout descriptor publication for `MirrorServer`
//!
//! Framing: 4-byte little-endian payload length followed by UTF-8 JSON.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SurfaceDescriptor {
    pub pid: u32,
    pub surface_id: u32,
    pub width: u32,
    pub height: u32,
    pub bytes_per_row: u32,
    pub backing_path: String,
    pub seq: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayedOol {
    pub descriptor_address_offset: usize,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayedMachMsg {
    pub seq: u64,
    pub from_pid: u32,
    pub target_pid: u32,
    pub service: String,
    pub msg_id: u32,
    pub bytes: Vec<u8>,
    #[serde(default)]
    pub ool_segments: Vec<RelayedOol>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnJob {
    pub pid: u32,
    pub ppid: u32,
    pub label: String,
    pub executable: String,
    pub argv: Vec<String>,
    pub envp: Vec<String>,
    #[serde(default)]
    pub bootstrap_target: Option<(u32, String)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum HubRequest {
    Ping,
    RegisterProcess {
        pid: u32,
        name: String,
    },
    RegisterService {
        pid: u32,
        service: String,
        endpoint: String,
    },
    LookupService {
        service: String,
    },
    SendMachMsg {
        from_pid: u32,
        target_pid: u32,
        service: String,
        msg_id: u32,
        bytes: Vec<u8>,
        #[serde(default)]
        ool_segments: Vec<RelayedOol>,
    },
    PollMachMsg {
        pid: u32,
        limit: usize,
    },
    PostSurface {
        pid: u32,
        surface_id: u32,
        width: u32,
        height: u32,
        bytes_per_row: u32,
        backing_path: String,
    },
    LatestSurface,
    ListProcesses,
    QueueSpawn {
        job: SpawnJob,
    },
    PollSpawn {
        label: String,
    },
    PollExits,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum HubResponse {
    Pong,
    Ok,
    ServiceFound { pid: u32, endpoint: String },
    NotFound,
    MachMsgs { messages: Vec<RelayedMachMsg> },
    Surface { descriptor: SurfaceDescriptor },
    NoSurface,
    Processes { entries: Vec<(u32, String)> },
    Spawn { job: SpawnJob },
    NoSpawn,
    Exits { entries: Vec<(u32, i32)> },
    Error { message: String },
}

#[derive(Default)]
struct HubState {
    processes: HashMap<u32, String>,
    services: HashMap<String, (u32, String)>,
    mailboxes: HashMap<u32, std::collections::VecDeque<RelayedMachMsg>>,
    mach_msg_seq: u64,
    latest_surface: Option<SurfaceDescriptor>,
    surface_seq: u64,
    pending_spawns: std::collections::VecDeque<SpawnJob>,
    pending_exits: Vec<(u32, i32)>,
}

impl HubState {
    fn handle(&mut self, req: HubRequest) -> HubResponse {
        match req {
            HubRequest::Ping => HubResponse::Pong,
            HubRequest::RegisterProcess { pid, name } => {
                self.processes.insert(pid, name);
                HubResponse::Ok
            }
            HubRequest::RegisterService {
                pid,
                service,
                endpoint,
            } => {
                self.services.insert(service, (pid, endpoint));
                HubResponse::Ok
            }
            HubRequest::LookupService { service } => match self.services.get(&service) {
                Some((pid, endpoint)) => HubResponse::ServiceFound {
                    pid: *pid,
                    endpoint: endpoint.clone(),
                },
                None => HubResponse::NotFound,
            },
            HubRequest::SendMachMsg {
                from_pid,
                target_pid,
                service,
                msg_id,
                bytes,
                ool_segments,
            } => {
                self.mach_msg_seq = self.mach_msg_seq.saturating_add(1);
                let msg = RelayedMachMsg {
                    seq: self.mach_msg_seq,
                    from_pid,
                    target_pid,
                    service,
                    msg_id,
                    bytes,
                    ool_segments,
                };
                self.mailboxes.entry(target_pid).or_default().push_back(msg);
                HubResponse::Ok
            }
            HubRequest::PollMachMsg { pid, limit } => {
                let cap = limit.max(1).min(64);
                let mut messages = Vec::new();
                if let Some(queue) = self.mailboxes.get_mut(&pid) {
                    while messages.len() < cap {
                        match queue.pop_front() {
                            Some(m) => messages.push(m),
                            None => break,
                        }
                    }
                }
                HubResponse::MachMsgs { messages }
            }
            HubRequest::PostSurface {
                pid,
                surface_id,
                width,
                height,
                bytes_per_row,
                backing_path,
            } => {
                self.surface_seq = self.surface_seq.saturating_add(1);
                self.latest_surface = Some(SurfaceDescriptor {
                    pid,
                    surface_id,
                    width,
                    height,
                    bytes_per_row,
                    backing_path,
                    seq: self.surface_seq,
                });
                HubResponse::Ok
            }
            HubRequest::LatestSurface => match &self.latest_surface {
                Some(desc) => HubResponse::Surface {
                    descriptor: desc.clone(),
                },
                None => HubResponse::NoSurface,
            },
            HubRequest::ListProcesses => {
                let mut entries: Vec<(u32, String)> =
                    self.processes.iter().map(|(k, v)| (*k, v.clone())).collect();
                entries.sort_by_key(|(pid, _)| *pid);
                HubResponse::Processes { entries }
            }
            HubRequest::QueueSpawn { job } => {
                self.processes.insert(job.pid, job.executable.clone());
                self.pending_spawns.push_back(job);
                HubResponse::Ok
            }
            HubRequest::PollSpawn { label } => {
                if let Some(pos) = self.pending_spawns.iter().position(|j| j.label == label) {
                    let job = self.pending_spawns.remove(pos).unwrap();
                    HubResponse::Spawn { job }
                } else {
                    HubResponse::NoSpawn
                }
            }
            HubRequest::PollExits => {
                let entries = std::mem::take(&mut self.pending_exits);
                HubResponse::Exits { entries }
            }
        }
    }
}

/// Supervisor-side Unix socket server coordinating multi-process workers.
pub struct HubRelayServer {
    socket_path: PathBuf,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<HubState>>,
    thread: Option<JoinHandle<()>>,
}

impl HubRelayServer {
    pub fn start(socket_path: impl Into<PathBuf>) -> Result<Self, String> {
        let socket_path = socket_path.into();
        if let Some(parent) = socket_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("create hub dir {}: {e}", parent.display()))?;
            }
        }
        let _ = std::fs::remove_file(&socket_path);
        let listener = UnixListener::bind(&socket_path)
            .map_err(|e| format!("bind hub socket {}: {e}", socket_path.display()))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("hub socket nonblocking: {e}"))?;

        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new(HubState::default()));
        let stop_flag = stop.clone();
        let state_ref = state.clone();

        let thread = thread::Builder::new()
            .name("hm-hub-relay".into())
            .spawn(move || {
                use std::os::unix::io::AsRawFd;
                let lfd = listener.as_raw_fd();
                while !stop_flag.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                            if let Ok(req) = read_frame::<HubRequest>(&mut stream) {
                                let resp = match state_ref.lock() {
                                    Ok(mut guard) => guard.handle(req),
                                    Err(_) => HubResponse::Error {
                                        message: "hub state poisoned".into(),
                                    },
                                };
                                let _ = write_frame(&mut stream, &resp);
                            }
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            // Wake in ~2µs on incoming connections instead of sleeping 10ms!
                            let mut pfd = libc::pollfd {
                                fd: lfd,
                                events: libc::POLLIN,
                                revents: 0,
                            };
                            unsafe {
                                libc::poll(&mut pfd, 1, 20);
                            }
                        }
                        Err(_) => {
                            thread::sleep(Duration::from_millis(5));
                        }
                    }
                }
            })
            .map_err(|e| format!("spawn hub relay thread: {e}"))?;

        Ok(Self {
            socket_path,
            stop,
            state,
            thread: Some(thread),
        })
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub fn latest_surface(&self) -> Option<SurfaceDescriptor> {
        self.state.lock().ok().and_then(|s| s.latest_surface.clone())
    }

    pub fn take_any_spawn(&self) -> Option<SpawnJob> {
        self.state
            .lock()
            .ok()
            .and_then(|mut s| s.pending_spawns.pop_front())
    }

    pub fn report_exit(&self, pid: u32, exit_code: i32) {
        if let Ok(mut s) = self.state.lock() {
            s.processes.remove(&pid);
            s.pending_exits.push((pid, exit_code));
        }
    }

    pub fn process_count(&self) -> usize {
        self.state.lock().ok().map(|s| s.processes.len()).unwrap_or(0)
    }

    pub fn service_count(&self) -> usize {
        self.state.lock().ok().map(|s| s.services.len()).unwrap_or(0)
    }

    pub fn mach_msg_count(&self) -> u64 {
        self.state.lock().ok().map(|s| s.mach_msg_seq).unwrap_or(0)
    }
}

impl Drop for HubRelayServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

/// Worker-side client talking to a supervisor's [`HubRelayServer`].
pub struct HubRelayClient {
    socket_path: PathBuf,
}

impl HubRelayClient {
    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
        }
    }

    pub fn call(&self, request: &HubRequest) -> Result<HubResponse, String> {
        let mut stream = UnixStream::connect(&self.socket_path)
            .map_err(|e| format!("connect {}: {e}", self.socket_path.display()))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
        write_frame(&mut stream, request)?;
        read_frame(&mut stream)
    }

    pub fn register_process(&self, pid: u32, name: impl Into<String>) -> Result<(), String> {
        match self.call(&HubRequest::RegisterProcess {
            pid,
            name: name.into(),
        })? {
            HubResponse::Ok => Ok(()),
            other => Err(format!("unexpected register_process response: {other:?}")),
        }
    }

    pub fn register_service(
        &self,
        pid: u32,
        service: impl Into<String>,
        endpoint: impl Into<String>,
    ) -> Result<(), String> {
        match self.call(&HubRequest::RegisterService {
            pid,
            service: service.into(),
            endpoint: endpoint.into(),
        })? {
            HubResponse::Ok => Ok(()),
            other => Err(format!("unexpected register_service response: {other:?}")),
        }
    }

    pub fn lookup_service(&self, service: impl Into<String>) -> Result<Option<(u32, String)>, String> {
        match self.call(&HubRequest::LookupService {
            service: service.into(),
        })? {
            HubResponse::ServiceFound { pid, endpoint } => Ok(Some((pid, endpoint))),
            HubResponse::NotFound => Ok(None),
            other => Err(format!("unexpected lookup_service response: {other:?}")),
        }
    }

    pub fn send_mach_msg(
        &self,
        from_pid: u32,
        target_pid: u32,
        service: impl Into<String>,
        msg_id: u32,
        bytes: Vec<u8>,
    ) -> Result<(), String> {
        self.send_mach_msg_with_ool(from_pid, target_pid, service, msg_id, bytes, Vec::new())
    }

    pub fn send_mach_msg_with_ool(
        &self,
        from_pid: u32,
        target_pid: u32,
        service: impl Into<String>,
        msg_id: u32,
        bytes: Vec<u8>,
        ool_segments: Vec<RelayedOol>,
    ) -> Result<(), String> {
        match self.call(&HubRequest::SendMachMsg {
            from_pid,
            target_pid,
            service: service.into(),
            msg_id,
            bytes,
            ool_segments,
        })? {
            HubResponse::Ok => Ok(()),
            other => Err(format!("unexpected send_mach_msg response: {other:?}")),
        }
    }

    pub fn poll_mach_msgs(&self, pid: u32, limit: usize) -> Result<Vec<RelayedMachMsg>, String> {
        match self.call(&HubRequest::PollMachMsg { pid, limit })? {
            HubResponse::MachMsgs { messages } => Ok(messages),
            other => Err(format!("unexpected poll_mach_msgs response: {other:?}")),
        }
    }

    pub fn post_surface(
        &self,
        pid: u32,
        surface_id: u32,
        width: u32,
        height: u32,
        bytes_per_row: u32,
        backing_path: impl Into<String>,
    ) -> Result<(), String> {
        match self.call(&HubRequest::PostSurface {
            pid,
            surface_id,
            width,
            height,
            bytes_per_row,
            backing_path: backing_path.into(),
        })? {
            HubResponse::Ok => Ok(()),
            other => Err(format!("unexpected post_surface response: {other:?}")),
        }
    }

    pub fn queue_spawn(&self, job: SpawnJob) -> Result<(), String> {
        match self.call(&HubRequest::QueueSpawn { job })? {
            HubResponse::Ok => Ok(()),
            other => Err(format!("unexpected queue_spawn response: {other:?}")),
        }
    }

    pub fn poll_spawn(&self, label: impl Into<String>) -> Result<Option<SpawnJob>, String> {
        match self.call(&HubRequest::PollSpawn { label: label.into() })? {
            HubResponse::Spawn { job } => Ok(Some(job)),
            HubResponse::NoSpawn => Ok(None),
            other => Err(format!("unexpected poll_spawn response: {other:?}")),
        }
    }

    pub fn poll_exits(&self) -> Result<Vec<(u32, i32)>, String> {
        match self.call(&HubRequest::PollExits)? {
            HubResponse::Exits { entries } => Ok(entries),
            other => Err(format!("unexpected poll_exits response: {other:?}")),
        }
    }
}

impl crate::host::process_model::IpcTransport for HubRelayClient {
    fn register_process(&self, pid: u32, name: &str) -> Result<(), String> {
        HubRelayClient::register_process(self, pid, name)
    }

    fn register_service(&self, pid: u32, service: &str, endpoint: &str) -> Result<(), String> {
        HubRelayClient::register_service(self, pid, service, endpoint)
    }

    fn lookup_service(&self, service: &str) -> Result<Option<(u32, String)>, String> {
        HubRelayClient::lookup_service(self, service)
    }

    fn send_mach_msg(
        &self,
        from_pid: u32,
        target_pid: u32,
        service: &str,
        msg_id: u32,
        bytes: Vec<u8>,
    ) -> Result<(), String> {
        HubRelayClient::send_mach_msg(self, from_pid, target_pid, service, msg_id, bytes)
    }

    fn send_mach_msg_with_ool(
        &self,
        from_pid: u32,
        target_pid: u32,
        service: &str,
        msg_id: u32,
        bytes: Vec<u8>,
        ool_segments: Vec<RelayedOol>,
    ) -> Result<(), String> {
        HubRelayClient::send_mach_msg_with_ool(
            self,
            from_pid,
            target_pid,
            service,
            msg_id,
            bytes,
            ool_segments,
        )
    }

    fn poll_mach_msgs(&self, pid: u32, limit: usize) -> Result<Vec<RelayedMachMsg>, String> {
        HubRelayClient::poll_mach_msgs(self, pid, limit)
    }

    fn publish_surface(
        &self,
        pid: u32,
        surface_id: u32,
        width: u32,
        height: u32,
        bytes_per_row: u32,
        backing_path: &str,
    ) -> Result<(), String> {
        HubRelayClient::post_surface(
            self,
            pid,
            surface_id,
            width,
            height,
            bytes_per_row,
            backing_path,
        )
    }
}

fn write_frame<T: Serialize>(stream: &mut UnixStream, value: &T) -> Result<(), String> {
    let payload = serde_json::to_vec(value).map_err(|e| format!("encode hub frame: {e}"))?;
    let len = u32::try_from(payload.len())
        .map_err(|_| "hub frame exceeds u32 max".to_string())?;
    stream
        .write_all(&len.to_le_bytes())
        .and_then(|()| stream.write_all(&payload))
        .and_then(|()| stream.flush())
        .map_err(|e| format!("write hub frame: {e}"))
}

fn read_frame<T: for<'de> Deserialize<'de>>(stream: &mut UnixStream) -> Result<T, String> {
    let mut len_buf = [0u8; 4];
    stream
        .read_exact(&mut len_buf)
        .map_err(|e| format!("read hub frame len: {e}"))?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > 128 * 1024 * 1024 {
        return Err(format!("invalid hub frame length: {len}"));
    }
    let mut payload = vec![0u8; len];
    stream
        .read_exact(&mut payload)
        .map_err(|e| format!("read hub frame body: {e}"))?;
    serde_json::from_slice(&payload).map_err(|e| format!("decode hub frame: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relays_process_service_and_surface_across_socket() {
        let sock = std::env::temp_dir().join(format!("hm_hub_test_{}.sock", std::process::id()));
        let server = HubRelayServer::start(&sock).expect("start hub relay");
        let client = HubRelayClient::new(&sock);

        assert!(matches!(client.call(&HubRequest::Ping).unwrap(), HubResponse::Pong));
        client.register_process(1, "launchd").unwrap();
        client.register_process(2, "backboardd").unwrap();
        client
            .register_service(2, "com.apple.backboard.hid.services", "port:0x503")
            .unwrap();
        assert_eq!(
            client
                .lookup_service("com.apple.backboard.hid.services")
                .unwrap(),
            Some((2, "port:0x503".into()))
        );
        assert_eq!(client.lookup_service("com.apple.missing").unwrap(), None);

        client
            .post_surface(2, 42, 360, 810, 1440, "/tmp/surface_42.raw")
            .unwrap();
        let desc = server.latest_surface().expect("latest surface");
        assert_eq!(desc.pid, 2);
        assert_eq!(desc.surface_id, 42);
        assert_eq!(desc.seq, 1);
        assert_eq!(server.process_count(), 2);
        assert_eq!(server.service_count(), 1);

        client
            .send_mach_msg(
                3,
                2,
                "com.apple.backboard.hid.services",
                0x7730_3074,
                vec![1, 2, 3, 4],
            )
            .unwrap();
        assert_eq!(server.mach_msg_count(), 1);
        let polled = client.poll_mach_msgs(2, 8).unwrap();
        assert_eq!(polled.len(), 1);
        assert_eq!(polled[0].from_pid, 3);
        assert_eq!(polled[0].target_pid, 2);
        assert_eq!(polled[0].msg_id, 0x7730_3074);
        assert_eq!(polled[0].bytes, vec![1, 2, 3, 4]);
        assert!(client.poll_mach_msgs(2, 8).unwrap().is_empty());
    }
}
