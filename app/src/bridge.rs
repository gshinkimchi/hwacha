//! Authenticated localhost transport between the window and the MCP process.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc,
};
use std::thread;
use std::time::{Duration, Instant};

pub const NOT_OPEN: &str = "The Hwacha app is not open. Open Hwacha and try again. The headless tools work without it but do not show in the window.";
const POLL: Duration = Duration::from_millis(20);
const MAX_LINE: usize = 128 * 1024 * 1024;

pub fn bridge_dir() -> PathBuf {
    std::env::var_os("HWACHA_BRIDGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            directories::ProjectDirs::from("", "", "Hwacha")
                .map(|p| p.data_dir().to_owned())
                .unwrap_or_default()
        })
}

#[derive(Deserialize, Serialize)]
struct Info {
    port: u16,
    key: String,
}

fn read_info(dir: &Path) -> io::Result<Info> {
    Ok(serde_json::from_slice(&fs::read(dir.join("bridge.json"))?)?)
}

#[derive(Deserialize)]
struct Request {
    key: String,
    id: u64,
    action: String,
    args: Value,
}

enum Response {
    Progress(Value),
    Reply(Result<Value, String>),
}

pub struct Call {
    pub id: u64,
    pub action: String,
    pub args: Value,
    responses: mpsc::Sender<Response>,
    cancelled: Arc<AtomicBool>,
}

impl Call {
    pub fn reply(self, result: Result<Value, String>) {
        let _ = self.responses.send(Response::Reply(result));
    }

    pub fn progress(&self, progress: Value) {
        let _ = self.responses.send(Response::Progress(progress));
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub(crate) fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancelled.clone()
    }
}

pub struct Server {
    requests: mpsc::Receiver<Call>,
    stop: Arc<AtomicBool>,
    dir: PathBuf,
    key: String,
}

impl Server {
    pub fn start(dir: &Path) -> io::Result<Self> {
        Self::start_with_wake(dir, || {})
    }

    pub(crate) fn start_with_wake(
        dir: &Path,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        if dir.as_os_str().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "No bridge data directory",
            ));
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(io::Error::other)?;
        let key: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let info = Info {
            port: listener.local_addr()?.port(),
            key: key.clone(),
        };
        let (send, requests) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let secret = key.clone();
        let wake = Arc::new(wake);
        thread::Builder::new()
            .name("hwacha-bridge".into())
            .spawn(move || {
                while !stopping.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let (send, secret, stop, wake) =
                                (send.clone(), secret.clone(), stopping.clone(), wake.clone());
                            let _ = thread::Builder::new()
                                .name("hwacha-bridge-client".into())
                                .spawn(move || {
                                    let _ = serve(stream, &secret, &send, &stop, &*wake);
                                });
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(POLL),
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            })?;
        let server = Self {
            requests,
            stop,
            dir: dir.into(),
            key,
        };
        fs::create_dir_all(dir)?;
        let staging = dir.join(format!(".bridge-{}-{}.tmp", std::process::id(), info.port));
        let write_info = (|| {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let file = options.open(&staging)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(0o600))?;
            }
            serde_json::to_writer(file, &info)?;
            fs::rename(&staging, dir.join("bridge.json"))
        })();
        if write_info.is_err() {
            let _ = fs::remove_file(staging);
        }
        write_info?;
        Ok(server)
    }

    pub fn try_next(&self) -> Option<Call> {
        self.requests.try_recv().ok()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if read_info(&self.dir).is_ok_and(|info| info.key == self.key) {
            let _ = fs::remove_file(self.dir.join("bridge.json"));
        }
    }
}

fn write_line(socket: &mut TcpStream, value: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    socket.write_all(&bytes)
}

enum Line {
    Message(Value),
    Pending,
    Closed,
}

// Preserve the partial line across socket timeouts so cancellation can be checked
// even while a large request or response is arriving.
fn read_line(socket: &mut BufReader<TcpStream>, line: &mut Vec<u8>) -> io::Result<Line> {
    match socket.fill_buf() {
        Ok([]) => Ok(Line::Closed),
        Ok(bytes) => {
            let newline = bytes.iter().position(|b| *b == b'\n');
            let len = newline.map_or(bytes.len(), |i| i + 1);
            if line.len() + len > MAX_LINE {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Bridge message too large",
                ));
            }
            line.extend_from_slice(&bytes[..len]);
            socket.consume(len);
            if newline.is_none() {
                return Ok(Line::Pending);
            }
            let value = serde_json::from_slice(line)?;
            line.clear();
            Ok(Line::Message(value))
        }
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(Line::Pending)
        }
        Err(e) => Err(e),
    }
}

fn serve(
    mut stream: TcpStream,
    key: &str,
    sender: &mpsc::Sender<Call>,
    stop: &AtomicBool,
    wake: &dyn Fn(),
) -> io::Result<()> {
    // macOS: an accepted socket inherits the listener's non-blocking mode; a reply larger than the
    // send buffer (a screenshot) then failed with WouldBlock and was cut short
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(POLL))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut reader = BufReader::with_capacity(64 * 1024, stream.try_clone()?);
    let mut line = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    let request = loop {
        if stop.load(Ordering::Relaxed) || Instant::now() >= deadline {
            return Ok(());
        }
        match read_line(&mut reader, &mut line)? {
            Line::Message(value) => {
                if value["key"].as_str() != Some(key) {
                    return write_line(
                        &mut stream,
                        &json!({"ok": false, "error": "Bad bridge key."}),
                    );
                }
                break serde_json::from_value::<Request>(value)?;
            }
            Line::Closed => return Ok(()),
            Line::Pending => {}
        }
    };
    let id = request.id;
    let (responses, replies) = mpsc::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    if sender
        .send(Call {
            id,
            action: request.action,
            args: request.args,
            responses,
            cancelled: cancelled.clone(),
        })
        .is_err()
    {
        return Ok(());
    }
    wake();
    let result = (|| {
        while !stop.load(Ordering::Relaxed) {
            match replies.try_recv() {
                Ok(Response::Progress(progress)) => {
                    write_line(&mut stream, &json!({"id": id, "progress": progress}))?
                }
                Ok(Response::Reply(reply)) => {
                    return write_line(
                        &mut stream,
                        &match reply {
                            Ok(result) => json!({"id": id, "ok": true, "result": result}),
                            Err(error) => json!({"id": id, "ok": false, "error": error}),
                        },
                    );
                }
                Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
                Err(mpsc::TryRecvError::Empty) => {}
            }
            match read_line(&mut reader, &mut line)? {
                Line::Closed => break,
                Line::Message(value)
                    if value["key"].as_str() == Some(request.key.as_str())
                        && value["cancel"].as_u64() == Some(id) =>
                {
                    cancelled.store(true, Ordering::Relaxed);
                    wake();
                }
                _ => {}
            }
        }
        Ok(())
    })();
    cancelled.store(true, Ordering::Relaxed);
    wake();
    result
}

pub fn call(
    dir: &Path,
    action: &str,
    args: &Value,
    timeout: Duration,
    on_progress: &mut dyn FnMut(Value),
    cancel: &AtomicBool,
) -> Result<Value, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled.".into());
    }
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or("Invalid bridge timeout.")?;
    let info = read_info(dir).map_err(|_| NOT_OPEN)?;
    let mut stream = TcpStream::connect_timeout(
        &(Ipv4Addr::LOCALHOST, info.port).into(),
        timeout.min(Duration::from_secs(2)).max(POLL),
    )
    .map_err(|_| NOT_OPEN)?;
    let socket_error = |e: io::Error| format!("Bridge connection closed: {e}");
    stream
        .set_write_timeout(Some(timeout.min(Duration::from_secs(2)).max(POLL)))
        .map_err(socket_error)?;
    stream.set_read_timeout(Some(POLL)).map_err(socket_error)?;
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    write_line(
        &mut stream,
        &json!({"key": info.key, "id": id, "action": action, "args": args}),
    )
    .map_err(socket_error)?;
    let mut reader = BufReader::with_capacity(64 * 1024, stream.try_clone().map_err(socket_error)?);
    let mut line = Vec::new();
    loop {
        if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
            let _ = write_line(&mut stream, &json!({"key": info.key, "cancel": id}));
            return Err(if cancel.load(Ordering::Relaxed) {
                "Cancelled.".into()
            } else {
                format!("Timed out waiting for {action}.")
            });
        }
        match read_line(&mut reader, &mut line).map_err(socket_error)? {
            Line::Closed => return Err("Bridge connection closed.".into()),
            Line::Pending => {}
            Line::Message(mut value) => {
                if let Some(error) = value["error"].as_str() {
                    return Err(error.into());
                }
                if value["id"].as_u64() == Some(id) {
                    if let Some(progress) = value.as_object_mut().and_then(|v| v.remove("progress"))
                    {
                        on_progress(progress);
                    } else if value["ok"] == true {
                        return Ok(value["result"].take());
                    }
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{io::Write, net::TcpListener, sync::atomic::AtomicBool, thread, time::Duration};

    const TIMEOUT: Duration = Duration::from_secs(3);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "hwacha-transport-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn invoke(dir: &Path) -> Result<Value, String> {
        call(
            dir,
            "test.echo",
            &json!({"a": 42}),
            TIMEOUT,
            &mut |_| {},
            &AtomicBool::new(false),
        )
    }

    fn next(server: &Server) -> Call {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(call) = server.try_next() {
                return call;
            }
            assert!(Instant::now() < deadline, "no queued call");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn roundtrip() {
        let dir = TestDir::new();
        let server = Server::start(dir.path()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.path().join("bridge.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        thread::scope(|s| {
            let client = s.spawn(|| invoke(dir.path()));
            let call = next(&server);
            assert_eq!(call.action, "test.echo");
            let reply = json!({"echo": call.args});
            call.reply(Ok(reply.clone()));
            assert_eq!(client.join().unwrap().unwrap(), reply);
        });
        drop(server);
        assert!(!dir.path().join("bridge.json").exists());
    }

    /// A screenshot reply is megabytes: more than the socket's send buffer (macOS accepted
    /// sockets inherit the listener's non-blocking mode, and a full buffer cut the reply short).
    #[test]
    fn large_reply() {
        let dir = TestDir::new();
        let server = Server::start(dir.path()).unwrap();
        thread::scope(|s| {
            let client = s.spawn(|| invoke(dir.path()));
            let reply = json!({"_png": "A".repeat(8 * 1024 * 1024)});
            next(&server).reply(Ok(reply.clone()));
            assert_eq!(client.join().unwrap().unwrap(), reply);
        });
    }

    #[test]
    fn bad_key_refused() {
        let dir = TestDir::new();
        let server = Server::start(dir.path()).unwrap();
        let info = read_info(dir.path()).unwrap();
        let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, info.port)).unwrap();
        socket.set_read_timeout(Some(TIMEOUT)).unwrap();
        writeln!(
            socket,
            "{}",
            json!({"key":"wrong", "id":1, "action":"test.echo", "args":{}})
        )
        .unwrap();
        let mut line = String::new();
        let mut reader = BufReader::new(socket);
        reader.read_line(&mut line).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap()["error"],
            "Bad bridge key."
        );
        assert_eq!(reader.read_line(&mut String::new()).unwrap(), 0);
        assert!(server.try_next().is_none());
    }

    #[test]
    fn stale_file_is_not_open() {
        let dir = TestDir::new();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        fs::write(
            dir.path().join("bridge.json"),
            json!({"port":port,"key":"stale"}).to_string(),
        )
        .unwrap();
        assert_eq!(invoke(dir.path()), Err(NOT_OPEN.into()));
    }

    #[test]
    fn missing_file_is_not_open() {
        assert_eq!(invoke(TestDir::new().path()), Err(NOT_OPEN.into()));
    }

    #[test]
    fn client_errors_when_server_drops() {
        let dir = TestDir::new();
        let server = Server::start(dir.path()).unwrap();
        thread::scope(|s| {
            let client = s.spawn(|| invoke(dir.path()));
            let pending = next(&server);
            drop(server);
            assert!(client.join().unwrap().unwrap_err().contains("closed"));
            drop(pending);
        });
    }

    #[test]
    fn two_clients() {
        let dir = TestDir::new();
        let server = Server::start(dir.path()).unwrap();
        thread::scope(|s| {
            let first = s.spawn(|| invoke(dir.path()));
            let second = s.spawn(|| {
                call(
                    dir.path(),
                    "other",
                    &json!({}),
                    TIMEOUT,
                    &mut |_| {},
                    &AtomicBool::new(false),
                )
            });
            let a = next(&server);
            let b = next(&server);
            for call in [b, a] {
                let action = json!(call.action);
                call.reply(Ok(action));
            }
            assert_eq!(first.join().unwrap().unwrap(), json!("test.echo"));
            assert_eq!(second.join().unwrap().unwrap(), json!("other"));
        });
    }

    #[test]
    fn cancel_reaches_call() {
        let dir = TestDir::new();
        let server = Server::start(dir.path()).unwrap();
        let cancel = AtomicBool::new(false);
        thread::scope(|s| {
            let client = s.spawn(|| {
                call(
                    dir.path(),
                    "test.echo",
                    &json!({}),
                    TIMEOUT,
                    &mut |_| {},
                    &cancel,
                )
            });
            let call = next(&server);
            cancel.store(true, Ordering::Relaxed);
            let deadline = Instant::now() + Duration::from_secs(1);
            while !call.cancelled() {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(5));
            }
            call.reply(Err("Cancelled.".into()));
            assert!(client.join().unwrap().unwrap_err().contains("ancel"));
        });
    }
}
