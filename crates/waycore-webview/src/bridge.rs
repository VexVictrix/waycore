//! Blocking IPC runs on workers, with bounded queues on both sides of GTK.
use std::{
    io::{BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use waycore_ipc::{Reply, Request, encode};

const MAX_REQUEST: usize = 60 * 1024;
const MAX_REPLY: usize = 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Call {
    pub id: String,
    pub request: Request,
}

impl Call {
    pub fn parse(body: &str) -> Result<Self> {
        if body.len() > MAX_REQUEST {
            bail!("request too large");
        }
        let call: Self = serde_json::from_str(body)?;
        if call.id.is_empty() || call.id.len() > 128 {
            bail!("invalid request id");
        }
        if !matches!(call.request, Request::Query(_) | Request::Command(_)) {
            bail!("only queries and commands are available to webviews");
        }
        Ok(call)
    }
}

pub(crate) struct Delivery {
    pub target: Option<u64>,
    pub payload: Value,
}

#[derive(Clone)]
pub(crate) struct Sender {
    requests: SyncSender<(u64, Call)>,
    deliveries: SyncSender<Delivery>,
}

impl Sender {
    pub fn reject(&self, target: u64, id: String, error: String) {
        let _ = self.deliveries.try_send(Delivery {
            target: Some(target),
            payload: json!({"kind":"reply", "id":id, "error":error}),
        });
    }
    pub fn send(&self, target: u64, call: Call) -> Result<()> {
        self.requests
            .try_send((target, call))
            .map_err(|_| anyhow::anyhow!("IPC request queue is full or closed"))
    }
}

pub(crate) struct Bridge {
    pub sender: Sender,
    pub receiver: Receiver<Delivery>,
    alive: Arc<AtomicBool>,
}

impl Bridge {
    pub fn start(path: PathBuf) -> Self {
        let (requests, incoming) = mpsc::sync_channel::<(u64, Call)>(64);
        let (outgoing, receiver) = mpsc::sync_channel(256);
        let alive = Arc::new(AtomicBool::new(true));
        let worker_alive = alive.clone();
        let worker_path = path.clone();
        let replies = outgoing.clone();
        thread::spawn(move || {
            while worker_alive.load(Ordering::Relaxed) {
                let (target, call) = match incoming.recv_timeout(Duration::from_millis(100)) {
                    Ok(call) => call,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(_) => break,
                };
                let payload = match exchange(&worker_path, &call.request) {
                    Ok(Reply::Error(error)) => json!({"kind":"reply", "id":call.id, "error":error}),
                    Ok(reply) => json!({"kind":"reply", "id":call.id, "reply":reply}),
                    Err(error) => json!({"kind":"reply", "id":call.id, "error":error.to_string()}),
                };
                if replies
                    .send(Delivery {
                        target: Some(target),
                        payload,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let deliveries = outgoing.clone();
        let subscription_alive = alive.clone();
        thread::spawn(move || {
            while subscription_alive.load(Ordering::Relaxed) {
                if let Err(error) = subscribe(&path, &subscription_alive, &outgoing) {
                    let _ = outgoing.send(Delivery {
                        target: None,
                        payload: json!({"kind":"connection", "connected":false, "error":error.to_string()}),
                    });
                }
                // Reconnect after a compositor-side disconnect, including plugin reloads.
                for _ in 0..10 {
                    if !subscription_alive.load(Ordering::Relaxed) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
        });
        Self {
            sender: Sender { requests, deliveries },
            receiver,
            alive,
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
    }
}

pub(crate) fn socket_path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os(waycore_ipc::SOCKET_ENV).filter(|p| !p.is_empty()) {
        return Ok(path.into());
    }
    let display = std::env::var("WAYLAND_DISPLAY")
        .context("WAYLAND_DISPLAY is not set; start this client inside Waycore")?;
    // An absolute WAYLAND_DISPLAY still has a basename such as wayland-1.
    let name = Path::new(&display)
        .file_name()
        .and_then(|s| s.to_str())
        .context("invalid WAYLAND_DISPLAY")?;
    waycore_ipc::socket_path(name).context("XDG_RUNTIME_DIR is not set")
}

fn exchange(path: &Path, request: &Request) -> Result<Reply> {
    let mut stream =
        UnixStream::connect(path).with_context(|| format!("cannot connect to {}", path.display()))?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    stream.write_all(&encode(request))?;
    read_reply(&mut BufReader::new(stream))
}

fn read_reply(reader: &mut impl BufRead) -> Result<Reply> {
    let mut line = Vec::new();
    reader.take(MAX_REPLY as u64 + 1).read_until(b'\n', &mut line)?;
    if line.len() > MAX_REPLY || !line.ends_with(b"\n") {
        bail!("oversized or incomplete IPC reply");
    }
    Ok(serde_json::from_slice(&line)?)
}

fn subscribe(path: &Path, alive: &AtomicBool, sender: &SyncSender<Delivery>) -> Result<()> {
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    stream.write_all(&encode(&Request::Subscribe(vec![])))?;
    let mut reader = BufReader::new(stream);
    if read_reply(&mut reader)? != Reply::Ok {
        bail!("event subscription rejected");
    }
    reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(250)))?;
    sender.send(Delivery {
        target: None,
        payload: json!({"kind":"connection", "connected":true}),
    })?;
    let mut pending = Vec::new();
    let mut chunk = [0; 8192];
    while alive.load(Ordering::Relaxed) {
        match reader.read(&mut chunk) {
            Ok(0) => bail!("compositor disconnected"),
            Ok(n) => pending.extend_from_slice(&chunk[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e.into()),
        }
        while let Some(end) = pending.iter().position(|b| *b == b'\n') {
            if end >= MAX_REPLY {
                bail!("oversized IPC event");
            }
            if let Reply::Event(event) = serde_json::from_slice::<Reply>(&pending[..end])? {
                sender.send(Delivery {
                    target: None,
                    payload: json!({"kind":"event", "event":event}),
                })?;
            }
            pending.drain(..=end);
        }
        if pending.len() > MAX_REPLY {
            bail!("oversized IPC event");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use waycore_ipc::Query;
    #[test]
    fn bridge_only_accepts_bounded_queries_and_commands() {
        assert!(Call::parse(r#"{"id":"test:1","request":{"query":"windows"}}"#).is_ok());
        assert!(Call::parse(r#"{"id":"test:2","request":{"command":{"focus":3}}}"#).is_ok());
        assert!(Call::parse(r#"{"id":"test:3","request":{"subscribe":[]}}"#).is_err());
        assert!(Call::parse(r#"{"id":"test:4","request":{"screenshot":"/tmp/a.png"}}"#).is_err());
        assert!(Call::parse(&"x".repeat(MAX_REQUEST + 1)).is_err());
    }
    #[test]
    fn ipc_reply_requires_a_complete_bounded_line() {
        assert_eq!(read_reply(&mut &b"\"ok\"\n"[..]).unwrap(), Reply::Ok);
        assert!(read_reply(&mut &b"\"ok\""[..]).is_err());
        assert!(read_reply(&mut &b""[..]).is_err());
        assert!(read_reply(&mut &vec![b' '; MAX_REPLY + 1][..]).is_err());
    }
    #[test]
    fn event_subscription_keeps_partial_lines_across_read_timeouts() {
        use std::os::unix::net::UnixListener;
        let path = std::env::temp_dir().join(format!("waycore-webview-events-{}.sock", std::process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            assert_eq!(
                serde_json::from_str::<Request>(&request).unwrap(),
                Request::Subscribe(vec![])
            );
            let stream = reader.get_mut();
            stream.write_all(b"\"ok\"\n{\"event\":").unwrap();
            // Longer than the subscription's 250ms read timeout.
            thread::sleep(Duration::from_millis(400));
            stream
                .write_all(b"{\"type\":\"window_closed\",\"id\":42}}\n")
                .unwrap();
        });
        let (sender, receiver) = mpsc::sync_channel(4);
        let alive = Arc::new(AtomicBool::new(true));
        let worker_alive = alive.clone();
        let worker_path = path.clone();
        let worker = thread::spawn(move || subscribe(&worker_path, &worker_alive, &sender));
        assert_eq!(
            receiver.recv_timeout(IO_TIMEOUT).unwrap().payload["connected"],
            true
        );
        let delivery = receiver.recv_timeout(IO_TIMEOUT).unwrap();
        assert_eq!(delivery.payload["event"]["type"], "window_closed");
        assert_eq!(delivery.payload["event"]["id"], 42);
        assert!(delivery.target.is_none());
        alive.store(false, Ordering::Relaxed);
        server.join().unwrap();
        let _ = worker.join().unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn socket_round_trip() {
        use std::os::unix::net::UnixListener;
        let path = std::env::temp_dir().join(format!("waycore-webview-ipc-{}.sock", std::process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(
                serde_json::from_str::<Request>(&line).unwrap(),
                Request::Query(Query::Windows)
            );
            reader
                .get_mut()
                .write_all(&encode(&Reply::Windows(vec![])))
                .unwrap();
        });
        assert_eq!(
            exchange(&path, &Request::Query(Query::Windows)).unwrap(),
            Reply::Windows(vec![])
        );
        server.join().unwrap();
        std::fs::remove_file(path).unwrap();
    }
}
