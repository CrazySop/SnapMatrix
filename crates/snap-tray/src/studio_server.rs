//! A single local editor session. The browser is launched through the system
//! handler and is never owned or terminated by the tray.
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::studio_host::{render_studio, studio_data};
use crate::{CursorController, SnapMatrixConfig, StudioHostManager};

pub(crate) struct Session {
    config_path: PathBuf,
    pub cursor_path: Option<PathBuf>,
    pub config: SnapMatrixConfig,
    pub cursor: CursorController,
}

pub(crate) type SharedSession = Arc<Mutex<Session>>;

impl Session {
    pub fn load(path: &Path, cursor_path: Option<&Path>) -> io::Result<SharedSession> {
        let config = SnapMatrixConfig::load(path)?;
        let profile = config.active_profile().map_err(io::Error::other)?;
        let mut cursor = CursorController::new(profile.file_sink.map_or(1, |f| f.seq_start));
        if let Some(file) = cursor_path {
            match CursorController::load(file) {
                Ok(saved) => cursor = saved,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    if let Some(parent) = file.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(Arc::new(Mutex::new(Self {
            config_path: path.to_owned(),
            cursor_path: cursor_path.map(Path::to_owned),
            config,
            cursor,
        })))
    }

    pub fn step(&mut self, action: &str) -> io::Result<()> {
        let mut next = self.cursor;
        let layout = self.config.session_layout().map_err(io::Error::other)?;
        next.apply_action(action, &layout).map_err(invalid)?;
        if let Some(path) = &self.cursor_path {
            next.save(path)?;
        }
        self.cursor = next;
        Ok(())
    }

    fn state(&self) -> io::Result<Value> {
        let layout = self.config.session_layout().map_err(io::Error::other)?;
        let mut data = studio_data(&self.config, &self.cursor.snapshot_for_profile(&layout));
        data["cursor"] = json!(self.cursor);
        Ok(data)
    }
}

fn invalid(message: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_string())
}

fn session_token() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    #[cfg(windows)]
    {
        use windows_sys::Win32::Security::Cryptography::{
            BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        };
        // The system-preferred provider requires a null algorithm handle.
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                bytes.as_mut_ptr(),
                bytes.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status < 0 {
            return Err(io::Error::other(format!(
                "BCryptGenRandom failed ({status})"
            )));
        }
    }
    #[cfg(not(windows))]
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}

struct Request {
    method: String,
    path: String,
    token: Option<String>,
    body: Vec<u8>,
}

impl Request {
    fn read(stream: &TcpStream) -> io::Result<Self> {
        const HEADER_LIMIT: u64 = 16 * 1024;
        const BODY_LIMIT: usize = 1024 * 1024;
        let mut input = BufReader::new(stream);
        let mut head = String::new();
        let mut reader = (&mut input).take(HEADER_LIMIT);
        while !head.ends_with("\r\n\r\n") {
            if reader.read_line(&mut head)? == 0 {
                return Err(invalid("incomplete or oversized HTTP headers"));
            }
        }
        let mut lines = head.lines();
        let mut parts = lines.next().unwrap_or_default().split_ascii_whitespace();
        let (Some(method), Some(path), Some("HTTP/1.1"), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(invalid("expected HTTP/1.1 request"));
        };
        let mut token = None;
        let mut length = None;
        for line in lines.take_while(|l| !l.is_empty()) {
            let (key, value) = line
                .split_once(':')
                .ok_or_else(|| invalid("invalid header"))?;
            let value = value.trim();
            match key.to_ascii_lowercase().as_str() {
                "x-snapmatrix-token" => {
                    if token.replace(value.to_owned()).is_some() {
                        return Err(invalid("duplicate token header"));
                    }
                }
                "content-length" => {
                    let size = value.parse::<usize>().map_err(invalid)?;
                    if size > BODY_LIMIT || length.replace(size).is_some() {
                        return Err(invalid("invalid or oversized content length"));
                    }
                }
                "transfer-encoding" => return Err(invalid("transfer encoding unsupported")),
                "host" if !matches!(value.split(':').next(), Some("127.0.0.1" | "localhost")) => {
                    return Err(invalid("expected loopback host"));
                }
                _ => {}
            }
        }
        let mut body = vec![0; length.unwrap_or(0)];
        input.read_exact(&mut body)?;
        Ok(Self {
            method: method.into(),
            path: path.into(),
            token,
            body,
        })
    }
}

struct Response {
    status: &'static str,
    kind: &'static str,
    body: String,
}

impl Response {
    fn json(status: &'static str, data: Value) -> Self {
        Self {
            status,
            kind: "application/json",
            body: data.to_string(),
        }
    }

    fn error(status: &'static str, message: impl ToString) -> Self {
        Self::json(status, json!({"ok":false, "error":message.to_string()}))
    }

    fn send(self, mut stream: &TcpStream) -> io::Result<()> {
        write!(
            stream,
            "HTTP/1.1 {}\r\nContent-Type: {}; charset=utf-8\r\nContent-Length: {}\r\n\
            Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Frame-Options: DENY\r\n\
            X-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n{}",
            self.status,
            self.kind,
            self.body.len(),
            self.body
        )
    }
}

pub struct StudioServer {
    listener: TcpListener,
    token: String,
    session: SharedSession,
    stop: Arc<AtomicBool>,
    on_update: Option<Box<dyn Fn() + Send>>,
}

impl StudioServer {
    pub fn bind(config_path: &Path, cursor_path: Option<&Path>, port: u16) -> io::Result<Self> {
        Self::with_session(Session::load(config_path, cursor_path)?, port, None)
    }

    pub(crate) fn with_session(
        session: SharedSession,
        port: u16,
        on_update: Option<Box<dyn Fn() + Send>>,
    ) -> io::Result<Self> {
        Ok(Self {
            listener: TcpListener::bind(("127.0.0.1", port))?,
            token: session_token()?,
            session,
            stop: Arc::new(AtomicBool::new(false)),
            on_update,
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn url(&self) -> io::Result<String> {
        Ok(format!(
            "http://{}/?token={}",
            self.local_addr()?,
            self.token
        ))
    }

    fn route(&self, request: Request) -> io::Result<Response> {
        let method = request.method.as_str();
        let path = request.path.as_str();
        let root = method == "GET" && (path == "/" || path.starts_with("/?"));
        let link = root && path.strip_prefix("/?token=") == Some(self.token());
        if !link && request.token.as_deref() != Some(self.token()) {
            return Ok(Response::error(
                "403 Forbidden",
                "missing or invalid session token",
            ));
        }
        if (method, path) == ("POST", "/api/shutdown") {
            self.stop.store(true, Ordering::Release);
            return Ok(Response::json("200 OK", json!({"ok":true})));
        }
        let mut session = self
            .session
            .lock()
            .map_err(|_| io::Error::other("session unavailable"))?;
        // A standalone editor may share cursor.json with separate CLI invocations.
        // In the daemon the in-memory copy also includes partially completed shots.
        if self.on_update.is_none() {
            if let Some(file) = &session.cursor_path {
                match CursorController::load(file) {
                    Ok(saved) => session.cursor = saved,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
            }
        }
        if root {
            let mut data = session.state()?;
            data["apiToken"] = json!(self.token);
            return Ok(Response {
                status: "200 OK",
                kind: "text/html",
                body: render_studio(&data),
            });
        }
        match (method, path) {
            ("GET", "/api/state") => return Ok(Response::json("200 OK", session.state()?)),
            ("POST", "/api/config") => {
                let config: SnapMatrixConfig =
                    serde_json::from_slice(&request.body).map_err(invalid)?;
                config.validate().map_err(invalid)?;
                config.save(&session.config_path)?;
                session.config = config;
            }
            ("POST", "/api/cursor") => {
                #[derive(Deserialize)]
                struct Step {
                    action: String,
                }
                let step: Step = serde_json::from_slice(&request.body).map_err(invalid)?;
                session.step(&step.action)?;
            }
            _ => return Ok(Response::error("404 Not Found", "unknown route")),
        }
        let mut data = session.state()?;
        drop(session);
        if let Some(notify) = &self.on_update {
            notify();
        }
        data["ok"] = json!(true);
        Ok(Response::json("200 OK", data))
    }

    /// Serve one bounded request per connection. A dropped client cannot end the session.
    pub fn serve(self) -> io::Result<()> {
        while !self.stop.load(Ordering::Acquire) {
            let (stream, _) = self.listener.accept()?;
            if self.stop.load(Ordering::Acquire) {
                break;
            }
            stream.set_read_timeout(Some(Duration::from_secs(2)))?;
            stream.set_write_timeout(Some(Duration::from_secs(2)))?;
            let response = match Request::read(&stream) {
                Err(e) => Response::error("400 Bad Request", e),
                Ok(request) => self.route(request).unwrap_or_else(|e| {
                    if e.kind() == io::ErrorKind::InvalidInput {
                        Response::error("400 Bad Request", e)
                    } else {
                        Response::error("500 Internal Server Error", e)
                    }
                }),
            };
            let _ = response.send(&stream);
        }
        Ok(())
    }

    pub(crate) fn start(
        self,
        host: &mut StudioHostManager,
        on_exit: impl FnOnce() + Send + 'static,
    ) -> io::Result<()> {
        let wake = self.local_addr()?;
        let stop = Arc::clone(&self.stop);
        host.open_studio(|| {
            let mut worker = Some(thread::Builder::new().name("Rule Studio".into()).spawn(
                move || {
                    let result = self.serve();
                    on_exit();
                    result
                },
            )?);
            Ok((None, move || {
                if !stop.swap(true, Ordering::AcqRel) {
                    // Wake a blocking accept on tray exit, without a polling timer.
                    let _ = TcpStream::connect_timeout(&wake, Duration::from_secs(1));
                }
                if let Some(handle) = worker.take() {
                    handle
                        .join()
                        .map_err(|_| io::Error::other("Studio worker panicked"))??;
                }
                Ok(())
            }))
        })?;
        Ok(())
    }
}

pub(crate) fn open_browser(url: &str) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
        let url: Vec<u16> = url.encode_utf16().chain([0]).collect();
        let result = unsafe {
            ShellExecuteW(
                null_mut(),
                windows_sys::core::w!("open"),
                url.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        if result as isize <= 32 {
            return Err(io::Error::other("cannot launch default browser"));
        }
    }
    #[cfg(not(windows))]
    {
        let program = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        if !std::process::Command::new(program)
            .arg(url)
            .status()?
            .success()
        {
            return Err(io::Error::other("cannot launch default browser"));
        }
    }
    Ok(())
}

/// Explorer entry points edit the resident session whenever one is available.
pub fn open_studio(config: Option<PathBuf>, cursor: Option<PathBuf>) -> io::Result<()> {
    #[cfg(windows)]
    if crate::daemon_win32::activate_studio()? {
        return Ok(());
    }
    let (path, default_cursor) = match config {
        Some(path) => {
            let cursor = path.with_file_name("cursor.json");
            (path, cursor)
        }
        None => crate::resolve_default_paths()?,
    };
    run_studio(
        &path,
        Some(cursor.as_deref().unwrap_or(&default_cursor)),
        0,
        false,
    )
}

pub fn run_studio(path: &Path, cursor: Option<&Path>, port: u16, no_open: bool) -> io::Result<()> {
    let server = StudioServer::bind(path, cursor, port)?;
    let url = server.url()?;
    let mut host = StudioHostManager::new(&server.session.lock().unwrap().config);
    let (tx, rx) = mpsc::channel();
    server.start(&mut host, move || {
        let _ = tx.send(());
    })?;
    println!("{url}");
    io::stdout().flush()?;
    if !no_open {
        open_browser(&url)?;
    }
    rx.recv().map_err(io::Error::other)?;
    host.unload()
}
