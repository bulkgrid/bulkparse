//! HTTP front end for the BulkParse process pool.
//!
//! Uploads are streamed to a private temporary directory (never held in
//! memory), parsed by persistent `bulkparse` worker processes with bounded
//! concurrency, queueing and deadlines, and returned as the same `ParseResult`
//! JSON the CLI writes with `--to json`, plus a `server` object.
#![forbid(unsafe_code)]

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, FromRequest, Multipart, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use bulkparse::{Conversion, Options, ParseResult, Status};
use bulkparse_pool::{JobError, JobReport, JobStatus, Pool, PoolConfig, SubmitError};
use http_body_util::BodyExt;
use serde::Serialize;
use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GIT_SHA: &str = env!("BULKPARSE_GIT_SHA");

/// `<crate version>+<git sha>`, sent on every response.
pub fn build_id() -> String {
    format!("{VERSION}+{GIT_SHA}")
}

/// Service configuration. [`Config::from_env`] documents every variable.
#[derive(Debug, Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    /// Worker executable and its leading arguments. The pool appends
    /// `--max-response-bytes N`.
    pub worker: PathBuf,
    pub worker_args: Vec<String>,
    pub workers: usize,
    pub queue: usize,
    pub deadline: Duration,
    pub max_upload_bytes: usize,
    pub max_response_bytes: usize,
    pub max_jobs_per_worker: usize,
    pub retry_after_secs: u64,
    /// A connection whose response write makes no progress for this long is
    /// closed, releasing the response and its admission slot.
    pub write_timeout: Duration,
    /// After a shutdown signal, how long in-flight requests may finish before
    /// the workers are stopped and the server returns, closing what remains.
    pub drain_timeout: Duration,
    pub temp_dir: PathBuf,
    /// Run one tiny conversion at startup before reporting ready.
    pub warm_up: bool,
}

fn env_or<T: std::str::FromStr>(name: &str, default: T) -> Result<T, String> {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => value
            .trim()
            .parse()
            .map_err(|_| format!("{name}: invalid value {value:?}")),
        _ => Ok(default),
    }
}

impl Config {
    /// Defaults suit one container: workers = available CPUs (cgroup-aware).
    ///
    /// | Variable | Default |
    /// | --- | --- |
    /// | `BULKPARSE_HOST` / `BULKPARSE_PORT` | `0.0.0.0` / `5003` |
    /// | `BULKPARSE_WORKERS` | available CPUs |
    /// | `BULKPARSE_QUEUE` | `16` waiting jobs |
    /// | `BULKPARSE_DEADLINE_SECS` | `120` (queue + parse) |
    /// | `BULKPARSE_MAX_UPLOAD_BYTES` | `52428800` (50 MiB) |
    /// | `BULKPARSE_MAX_RESPONSE_BYTES` | `268435456` (256 MiB) |
    /// | `BULKPARSE_MAX_JOBS_PER_WORKER` | `500` (then recycle) |
    /// | `BULKPARSE_RETRY_AFTER_SECS` | `5` |
    /// | `BULKPARSE_WRITE_TIMEOUT_SECS` | `30` |
    /// | `BULKPARSE_DRAIN_SECS` | deadline + 10 |
    /// | `BULKPARSE_TMPDIR` | system temp dir |
    /// | `BULKPARSE_WORKER_PATH` | this executable, `worker` subcommand |
    pub fn from_env() -> Result<Self, String> {
        let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
        let (worker, worker_args) = match std::env::var_os("BULKPARSE_WORKER_PATH") {
            Some(path) if !path.is_empty() => (PathBuf::from(path), vec![]),
            _ => (
                std::env::current_exe().map_err(|e| format!("current executable: {e}"))?,
                vec!["worker".into()],
            ),
        };
        let mut config = Self {
            host: env_or("BULKPARSE_HOST", "0.0.0.0".to_string())?,
            port: env_or("BULKPARSE_PORT", 5003)?,
            worker,
            worker_args,
            workers: env_or("BULKPARSE_WORKERS", cpus)?,
            queue: env_or("BULKPARSE_QUEUE", 16)?,
            deadline: Duration::from_secs(env_or("BULKPARSE_DEADLINE_SECS", 120)?),
            max_upload_bytes: env_or("BULKPARSE_MAX_UPLOAD_BYTES", 50 * 1024 * 1024)?,
            max_response_bytes: env_or("BULKPARSE_MAX_RESPONSE_BYTES", 256 * 1024 * 1024)?,
            max_jobs_per_worker: env_or("BULKPARSE_MAX_JOBS_PER_WORKER", 500)?,
            retry_after_secs: env_or("BULKPARSE_RETRY_AFTER_SECS", 5)?,
            write_timeout: Duration::from_secs(env_or("BULKPARSE_WRITE_TIMEOUT_SECS", 30)?),
            drain_timeout: Duration::ZERO,
            temp_dir: std::env::var_os("BULKPARSE_TMPDIR")
                .filter(|v| !v.is_empty())
                .map_or_else(std::env::temp_dir, PathBuf::from),
            warm_up: true,
        };
        // By default a request admitted just before the signal can finish:
        // its deadline plus time to send the response.
        config.drain_timeout = Duration::from_secs(env_or(
            "BULKPARSE_DRAIN_SECS",
            config.deadline.as_secs() + 10,
        )?);
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), String> {
        if !(1..=256).contains(&self.workers) {
            return Err("BULKPARSE_WORKERS must be 1-256".into());
        }
        if self.queue == 0 || self.queue > 10_000 {
            return Err("BULKPARSE_QUEUE must be 1-10000".into());
        }
        if self.deadline.is_zero() {
            return Err("BULKPARSE_DEADLINE_SECS must be positive".into());
        }
        if self.max_upload_bytes == 0 {
            return Err("BULKPARSE_MAX_UPLOAD_BYTES must be positive".into());
        }
        if !(1024..=1024 * 1024 * 1024).contains(&self.max_response_bytes) {
            return Err("BULKPARSE_MAX_RESPONSE_BYTES must be 1 KiB-1 GiB".into());
        }
        if self.drain_timeout.is_zero() {
            return Err("BULKPARSE_DRAIN_SECS must be positive".into());
        }
        if self.write_timeout.is_zero() {
            return Err("BULKPARSE_WRITE_TIMEOUT_SECS must be positive".into());
        }
        if self.max_jobs_per_worker == 0 {
            return Err("BULKPARSE_MAX_JOBS_PER_WORKER must be positive".into());
        }
        Ok(())
    }

    fn pool_config(&self) -> PoolConfig {
        let mut pool = PoolConfig::new(&self.worker);
        pool.worker_args = self.worker_args.clone();
        pool.workers = self.workers;
        pool.queue_capacity = self.queue;
        pool.max_input_bytes = self.max_upload_bytes;
        pool.max_response_bytes = self.max_response_bytes;
        pool.max_jobs_per_worker = self.max_jobs_per_worker;
        pool
    }
}

/// Shared service state. Dropping it shuts the pool down.
pub struct App {
    config: Config,
    pool: Pool,
    /// Requests admitted to upload or wait: bounds temporary disk use and
    /// blocking threads to (workers + queue) × max upload size.
    admission: Arc<Semaphore>,
    ready: AtomicBool,
    next_request: AtomicU64,
    /// Requests refused with 503 because workers and queue were full.
    rejected_busy: AtomicU64,
}

impl App {
    pub fn new(config: Config) -> std::io::Result<Arc<Self>> {
        config
            .validate()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
        std::fs::create_dir_all(&config.temp_dir)?;
        let pool = Pool::new(config.pool_config())?;
        Ok(Arc::new(Self {
            admission: Arc::new(Semaphore::new(config.workers + config.queue)),
            ready: AtomicBool::new(!config.warm_up),
            next_request: AtomicU64::new(1),
            rejected_busy: AtomicU64::new(0),
            config,
            pool,
        }))
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Requests holding an admission slot: uploading, queued, parsing or
    /// sending their response.
    pub fn admitted(&self) -> usize {
        (self.config.workers + self.config.queue).saturating_sub(self.admission.available_permits())
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    /// Parse a tiny document through the pool until one succeeds, proving the
    /// worker executable starts and answers. Readiness stays false until then.
    pub async fn warm_up(self: &Arc<Self>) {
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            let app = self.clone();
            let result = tokio::task::spawn_blocking(move || -> Result<JobStatus, String> {
                let dir = tempfile::Builder::new()
                    .prefix("bulkparse-warmup-")
                    .tempdir_in(&app.config.temp_dir)
                    .map_err(|e| e.to_string())?;
                let path = dir.path().join("warmup.md");
                std::fs::write(&path, b"# Ready\n\nBulkParse worker check.\n")
                    .map_err(|e| e.to_string())?;
                let handle = app
                    .pool
                    .try_submit(&path, Options::default(), Duration::from_secs(30))
                    .map_err(|e| e.to_string())?;
                let report = handle.wait().map_err(|e| e.to_string())?;
                match report.error {
                    None => Ok(report.status),
                    Some(error) => Err(format!("{error:?}")),
                }
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            match result {
                Ok(JobStatus::Complete | JobStatus::Partial) => {
                    self.ready.store(true, Ordering::Release);
                    log(&serde_json::json!({"event": "ready", "attempt": attempt}));
                    return;
                }
                other => {
                    log(&serde_json::json!({
                        "event": "warm_up_failed", "level": "error", "attempt": attempt,
                        "error": format!("{other:?}"),
                    }));
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        }
    }

    pub fn shutdown(&self) {
        self.ready.store(false, Ordering::Release);
        self.pool.shutdown();
    }

    fn request_id(&self, headers: &HeaderMap) -> String {
        if let Some(id) = headers
            .get("x-request-id")
            .and_then(|v| v.to_str().ok())
            .filter(|v| {
                !v.is_empty()
                    && v.len() <= 64
                    && v.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
            })
        {
            return id.to_owned();
        }
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        format!(
            "{millis:x}-{}",
            self.next_request.fetch_add(1, Ordering::Relaxed)
        )
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.pool.shutdown();
    }
}

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/ready", get(ready))
        .route("/metrics", get(metrics))
        .route("/v1/parse", post(parse))
        // Upload size is enforced while streaming to disk (`receive`), not by
        // axum's 2 MB default for buffered extractors such as `Multipart`.
        .layer(DefaultBodyLimit::disable())
        // Router-generated responses (404, 405) get the same version and
        // request-id headers as the handlers' own.
        .layer(axum::middleware::from_fn_with_state(app.clone(), versioned))
        .with_state(app)
}

async fn versioned(
    State(app): State<Arc<App>>,
    request: Request,
    next: axum::middleware::Next,
) -> Response {
    let id = app.request_id(request.headers());
    let mut response = next.run(request).await;
    if !response.headers().contains_key("x-request-id") {
        common_headers(response.headers_mut(), &id);
    }
    response
}

/// Bind, serve until SIGTERM/SIGINT, then drain in-flight requests and stop
/// the workers.
pub async fn serve(config: Config) -> std::io::Result<()> {
    let address = format!("{}:{}", config.host, config.port);
    let app = App::new(config)?;
    let listener = tokio::net::TcpListener::bind(&address).await?;
    let c = &app.config;
    log(&serde_json::json!({
        "event": "listening", "address": listener.local_addr()?.to_string(),
        "write_timeout_secs": c.write_timeout.as_secs(),
        "drain_timeout_secs": c.drain_timeout.as_secs(),
        "build": build_id(), "workers": c.workers, "queue": c.queue,
        "deadline_secs": c.deadline.as_secs(), "max_upload_bytes": c.max_upload_bytes,
        "max_response_bytes": c.max_response_bytes,
    }));
    if app.config.warm_up {
        let warm = app.clone();
        tokio::spawn(async move { warm.warm_up().await });
    }
    serve_with(app, listener, shutdown_signal()).await
}

/// Serve `app` on any axum listener until `shutdown` completes, then drain.
/// Each connection's writes time out after `write_timeout` without progress.
/// Internal: `serve` is the public entry point; tests drive this one over
/// in-memory connections.
async fn serve_with<L>(
    app: Arc<App>,
    listener: L,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()>
where
    L: axum::serve::Listener,
    L::Addr: std::fmt::Debug,
{
    let closer = Arc::new(Closer::default());
    let listener = StallListener {
        inner: listener,
        limit: app.config.write_timeout,
        closer: closer.clone(),
    };
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(listener, router(app.clone())).with_graceful_shutdown(async move {
        let _ = stopped.await;
    });
    let mut server = tokio::spawn(async move { server.await });
    tokio::select! {
        result = &mut server => {
            app.shutdown();
            return result.map_err(std::io::Error::other)?;
        }
        () = shutdown => {}
    }
    // Fail readiness first so the load balancer stops routing here, then
    // give in-flight requests at most the drain budget.
    app.ready.store(false, Ordering::Release);
    log(&serde_json::json!({"event": "shutting_down"}));
    let _ = stop.send(());
    let result = match tokio::time::timeout(app.config.drain_timeout, &mut server).await {
        Ok(result) => result.map_err(std::io::Error::other).and_then(|r| r),
        Err(_) => {
            // Close the remaining connections so their tasks end and drop
            // their responses and slots, then let axum's drain finish.
            log(&serde_json::json!({"event": "drain_timeout", "level": "warn"}));
            closer.close();
            if tokio::time::timeout(Duration::from_secs(5), &mut server)
                .await
                .is_err()
            {
                server.abort();
            }
            Ok(())
        }
    };
    app.shutdown();
    result
}

/// Accepts connections whose writes time out when the peer stops reading,
/// so a stalled client cannot hold a response open indefinitely.
struct StallListener<L> {
    inner: L,
    limit: Duration,
    closer: Arc<Closer>,
}

impl<L: axum::serve::Listener> axum::serve::Listener for StallListener<L> {
    type Io = StallTimeout<L::Io>;
    type Addr = L::Addr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let (io, addr) = axum::serve::Listener::accept(&mut self.inner).await;
        (StallTimeout::new(io, self.limit, self.closer.clone()), addr)
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

/// An I/O stream whose writes fail with `TimedOut` after `limit` without
/// progress. Reads are untouched (idle keep-alive connections are fine).
struct StallTimeout<T> {
    inner: T,
    limit: Duration,
    stalled: Option<Pin<Box<tokio::time::Sleep>>>,
    /// Completes when the server closes all connections (drain cutoff);
    /// `None` once it has, so it is never polled after completion.
    closing: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
}

/// Closes every accepted connection at once: their next read or write
/// fails, so hyper drops them (and the responses they hold).
#[derive(Default)]
struct Closer {
    closed: AtomicBool,
    notify: tokio::sync::Notify,
}

impl Closer {
    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    async fn closed(self: Arc<Self>) {
        loop {
            // Created before the check, so a close in between still wakes it.
            let notified = self.notify.notified();
            if self.closed.load(Ordering::Acquire) {
                return;
            }
            notified.await;
        }
    }
}

impl<T> StallTimeout<T> {
    fn new(inner: T, limit: Duration, closer: Arc<Closer>) -> Self {
        Self {
            inner,
            limit,
            stalled: None,
            closing: Some(Box::pin(closer.closed())),
        }
    }

    /// Fails once the server has closed all connections.
    fn check_open(&mut self, cx: &mut Context<'_>) -> std::io::Result<()> {
        let open = match self.closing.as_mut() {
            Some(closing) => closing.as_mut().poll(cx).is_pending(),
            None => false,
        };
        if open {
            return Ok(());
        }
        self.closing = None;
        Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            "server closed the connection at shutdown",
        ))
    }

    /// Called when a write is pending: arm the timer, fail once it fires.
    fn pending<R>(&mut self, cx: &mut Context<'_>) -> Poll<std::io::Result<R>> {
        let limit = self.limit;
        let timer = self
            .stalled
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(limit)));
        match timer.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "response write stalled",
            ))),
            Poll::Pending => Poll::Pending,
        }
    }

    fn progress<R>(
        &mut self,
        poll: Poll<std::io::Result<R>>,
        cx: &mut Context<'_>,
    ) -> Poll<std::io::Result<R>> {
        match poll {
            Poll::Pending => self.pending(cx),
            ready => {
                self.stalled = None;
                ready
            }
        }
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for StallTimeout<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        self.check_open(cx)?;
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for StallTimeout<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        self.check_open(cx)?;
        let poll = Pin::new(&mut self.inner).poll_write(cx, buf);
        self.progress(poll, cx)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> Poll<std::io::Result<usize>> {
        self.check_open(cx)?;
        let poll = if self.inner.is_write_vectored() {
            Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
        } else {
            let first = bufs
                .iter()
                .find(|b| !b.is_empty())
                .map_or(&[][..], |b| &b[..]);
            Pin::new(&mut self.inner).poll_write(cx, first)
        };
        self.progress(poll, cx)
    }

    /// Always vectored, so hyper queues the response's own `Bytes` instead of
    /// copying them into its buffer and dropping them: the admission permit
    /// those bytes own is then held until they are written, whatever the
    /// transport supports.
    fn is_write_vectored(&self) -> bool {
        true
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        self.check_open(cx)?;
        let poll = Pin::new(&mut self.inner).poll_flush(cx);
        self.progress(poll, cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Response bytes that own the request's admission permit.
struct Admitted {
    bytes: Vec<u8>,
    _permit: OwnedSemaphorePermit,
}

impl AsRef<[u8]> for Admitted {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

/// A response body sent in bounded chunks. Every chunk is a view of one
/// allocation that owns the admission permit, so the slot frees only when
/// the transport has dropped the last chunk (written or abandoned), not when
/// the body stream ends.
fn admitted_body(body: Vec<u8>, permit: OwnedSemaphorePermit) -> Body {
    const CHUNK: usize = 256 * 1024;
    let whole = Bytes::from_owner(Admitted {
        bytes: body,
        _permit: permit,
    });
    let chunks = futures_util::stream::unfold(whole, |mut rest| async move {
        if rest.is_empty() {
            return None;
        }
        let chunk = rest.split_to(rest.len().min(CHUNK));
        Some((Ok::<_, std::convert::Infallible>(chunk), rest))
    });
    Body::from_stream(chunks)
}

async fn shutdown_signal() {
    let interrupt = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        let mut term =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        let terminate = async {
            match term.as_mut() {
                Some(signal) => {
                    signal.recv().await;
                }
                None => std::future::pending().await,
            }
        };
        tokio::select! { _ = interrupt => {}, _ = terminate => {} }
    }
    #[cfg(not(unix))]
    {
        let _ = interrupt.await;
    }
}

// ---------------------------------------------------------------- responses

#[derive(Serialize, Clone)]
struct ServerInfo {
    name: &'static str,
    version: &'static str,
    git_sha: &'static str,
    request_id: String,
    /// Wall time inside the server: upload, queue, parse and response encoding.
    elapsed_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    queue_ms: Option<f64>,
    /// Worker execution time, including any worker start or replacement.
    #[serde(skip_serializing_if = "Option::is_none")]
    parse_ms: Option<f64>,
}

impl ServerInfo {
    fn new(request_id: &str, started: Instant, report: Option<&JobReport>) -> Self {
        Self {
            name: "bulkparse-server",
            version: VERSION,
            git_sha: GIT_SHA,
            request_id: request_id.to_owned(),
            elapsed_ms: millis(started.elapsed()),
            queue_ms: report.map(|r| r.queue_ms),
            parse_ms: report.map(|r| r.execution_ms),
        }
    }
}

fn millis(d: Duration) -> f64 {
    (d.as_secs_f64() * 1e6).round() / 1e3
}

/// The `ParseResult` fields exactly as the CLI serializes them, then `server`.
#[derive(Serialize)]
struct ParseBody<'a> {
    #[serde(flatten)]
    result: &'a ParseResult,
    server: &'a ServerInfo,
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    code: &'a str,
    message: &'a str,
    server: &'a ServerInfo,
}

struct Failure {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl Failure {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }
}

fn common_headers(headers: &mut HeaderMap, request_id: &str) {
    if let Ok(id) = HeaderValue::from_str(request_id) {
        headers.insert(HeaderName::from_static("x-request-id"), id);
    }
    if let Ok(build) = HeaderValue::from_str(&build_id()) {
        headers.insert(HeaderName::from_static("x-bulkparse-version"), build);
    }
}

fn json_response(status: StatusCode, body: Vec<u8>, request_id: &str) -> Response {
    let mut response = (status, body).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    common_headers(headers, request_id);
    response
}

fn error_response(failure: &Failure, info: &ServerInfo, retry_after: Option<u64>) -> Response {
    let body = serde_json::to_vec(&ErrorBody {
        code: failure.code,
        message: &failure.message,
        server: info,
    })
    .unwrap_or_default();
    let mut response = json_response(failure.status, body, &info.request_id);
    if let Some(seconds) = retry_after {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
    }
    response
}

// ---------------------------------------------------------------- handlers

async fn health(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let id = app.request_id(&headers);
    let body = serde_json::json!({"status": "ok", "version": VERSION, "git_sha": GIT_SHA});
    json_response(StatusCode::OK, body.to_string().into_bytes(), &id)
}

async fn ready(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let id = app.request_id(&headers);
    let metrics = app.pool.metrics();
    let reason = if !app.is_ready() {
        Some("warming_up")
    } else if app.admission.available_permits() == 0 || metrics.queued >= app.config.queue {
        // Uploads in progress hold admission slots as well as queued jobs.
        Some("queue_full")
    } else {
        None
    };
    let body = serde_json::json!({
        "status": if reason.is_some() { "not_ready" } else { "ready" },
        "reason": reason, "queued": metrics.queued, "active": metrics.active,
        "workers": app.config.workers, "queue_capacity": app.config.queue,
        "version": VERSION, "git_sha": GIT_SHA,
    });
    let status = if reason.is_some() {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    };
    json_response(status, body.to_string().into_bytes(), &id)
}

async fn metrics(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let id = app.request_id(&headers);
    let m = app.pool.metrics();
    let body = serde_json::json!({
        "accepted": m.accepted,
        "admitted": app.admitted(),
        "rejected_busy": app.rejected_busy.load(Ordering::Relaxed) + m.rejected_full,
        "queued": m.queued,
        "active": m.active, "peak_queued": m.peak_queued, "peak_active": m.peak_active,
        "complete": m.complete, "partial": m.partial, "failed": m.failed,
        "deadline_exceeded": m.deadline_exceeded, "worker_failures": m.worker_failures,
        "worker_starts": m.worker_starts, "worker_pids": m.worker_pids,
        "version": VERSION, "git_sha": GIT_SHA,
    });
    json_response(StatusCode::OK, body.to_string().into_bytes(), &id)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Output {
    Json,
    Markdown,
}

/// Per-request options, from the query string and/or multipart text fields.
#[derive(Debug, Default)]
struct Params {
    output: Option<Output>,
    filename: Option<String>,
    input_format: Option<bulkparse::Format>,
    strict: Option<bool>,
    images: Option<bool>,
    pdf_normalize_unicode: Option<bool>,
    max_pages: Option<usize>,
    deadline_ms: Option<u64>,
}

fn bad(message: impl Into<String>) -> Failure {
    Failure::new(StatusCode::BAD_REQUEST, "bad_request", message)
}

/// Multipart framing and option fields allowed beyond the file limit.
const MULTIPART_OVERHEAD: usize = 64 * 1024;
/// Longest accepted option value.
const MAX_FIELD_BYTES: usize = 1024;

impl Params {
    /// Names `set` accepts (including the refused page-range names, which get
    /// their own message).
    fn known(key: &str) -> bool {
        [
            "output",
            "to",
            "filename",
            "input_format",
            "strict",
            "images",
            "pdf_normalize_unicode",
            "max_pages",
            "deadline_ms",
            "pages",
            "page_range",
        ]
        .contains(&key)
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), Failure> {
        let flag = |v: &str| match v {
            "true" | "1" | "yes" => Ok(true),
            "false" | "0" | "no" => Ok(false),
            _ => Err(bad(format!("{key}: expected true or false"))),
        };
        let number = |v: &str| {
            v.parse::<u64>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| bad(format!("{key}: expected a positive integer")))
        };
        match key {
            "output" | "to" => {
                self.output = Some(match value {
                    "json" => Output::Json,
                    "markdown" | "md" => Output::Markdown,
                    _ => return Err(bad("output: expected json or markdown")),
                })
            }
            "filename" => self.filename = Some(value.to_owned()),
            "input_format" => {
                self.input_format = Some(
                    bulkparse::Format::from_name(value)
                        .ok_or_else(|| bad(format!("input_format: unknown format {value:?}")))?,
                )
            }
            "strict" => self.strict = Some(flag(value)?),
            "images" => self.images = Some(flag(value)?),
            "pdf_normalize_unicode" => self.pdf_normalize_unicode = Some(flag(value)?),
            "max_pages" => self.max_pages = Some(number(value)? as usize),
            "deadline_ms" => self.deadline_ms = Some(number(value)?),
            "pages" | "page_range" => {
                return Err(bad(
                    "page ranges are not supported; use max_pages to bound the work",
                ))
            }
            _ => return Err(bad(format!("unknown parameter {key:?}"))),
        }
        Ok(())
    }

    fn options(&self, config: &Config) -> Options {
        let mut options = Options {
            format: self.input_format,
            strict: self.strict.unwrap_or(false),
            extract_images: self.images.unwrap_or(true),
            ..Default::default()
        };
        if let Some(normalize) = self.pdf_normalize_unicode {
            options.pdf_normalize_unicode = normalize;
        }
        options.limits.max_input_bytes = config.max_upload_bytes;
        if let Some(pages) = self.max_pages {
            options.limits.max_pages = options.limits.max_pages.min(pages);
        }
        options
    }

    fn deadline(&self, config: &Config) -> Duration {
        self.deadline_ms.map_or(config.deadline, |ms| {
            Duration::from_millis(ms).min(config.deadline)
        })
    }
}

/// Keep a safe basename for format detection and logging. Path separators,
/// control characters and leading dots are removed; length is bounded in
/// bytes.
fn safe_filename(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "._-+() ".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_start_matches('.');
    if cleaned.is_empty() {
        return None;
    }
    // Bound the name in bytes (file systems limit components to 255 bytes,
    // and multibyte text reaches that long before 120 characters), keeping
    // a short extension for format detection.
    if cleaned.len() <= MAX_NAME_BYTES {
        return Some(cleaned.to_owned());
    }
    let ext = cleaned
        .rsplit_once('.')
        .map(|(_, e)| e)
        .filter(|e| !e.is_empty() && e.len() <= 16)
        .unwrap_or("");
    let budget = MAX_NAME_BYTES - if ext.is_empty() { 0 } else { ext.len() + 1 };
    let mut end = budget.min(cleaned.len());
    while !cleaned.is_char_boundary(end) {
        end -= 1;
    }
    let mut name = cleaned[..end].trim_end().to_owned();
    if !ext.is_empty() {
        name.push('.');
        name.push_str(ext);
    }
    Some(name)
}

/// Longest spooled file name, in bytes.
const MAX_NAME_BYTES: usize = 120;

/// Decode an RFC 5987 extended value, `charset'language'percent-encoded`,
/// in UTF-8 or ISO-8859-1. `None` if it is malformed or another charset.
fn decode_extended(value: &str) -> Option<String> {
    let mut parts = value.splitn(3, '\'');
    let (charset, _language, encoded) = (parts.next()?, parts.next()?, parts.next()?);
    let raw = encoded.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' {
            // Exactly two hex digits; anything else makes the value unusable.
            let hex = raw.get(i + 1..i + 3)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            bytes.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            i += 3;
        } else {
            bytes.push(raw[i]);
            i += 1;
        }
    }
    if charset.eq_ignore_ascii_case("utf-8") {
        String::from_utf8(bytes).ok()
    } else if charset.eq_ignore_ascii_case("iso-8859-1") {
        Some(bytes.into_iter().map(char::from).collect())
    } else {
        None
    }
}

/// The filename in a Content-Disposition value: `filename*` (RFC 5987,
/// UTF-8 or ISO-8859-1) if present, else `filename`, quoted or not.
/// Parameter names are case-insensitive and quoted values may contain `;`.
fn disposition_filename(value: &str) -> Option<String> {
    let mut params = Vec::new();
    let (mut current, mut quoted, mut escaped) = (String::new(), false, false);
    for c in value.chars() {
        match c {
            _ if escaped => {
                current.push(c);
                escaped = false;
            }
            '\\' if quoted => {
                current.push(c);
                escaped = true;
            }
            '"' => {
                quoted = !quoted;
                current.push(c);
            }
            ';' if !quoted => params.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    params.push(current);
    let find = |name: &str| {
        params.iter().skip(1).find_map(|p| {
            let (key, value) = p.split_once('=')?;
            key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
        })
    };
    // An extended name that cannot be decoded, or decodes to nothing usable,
    // must not hide a valid plain name.
    if let Some(name) = find("filename*")
        .and_then(decode_extended)
        .filter(|n| safe_filename(n).is_some())
    {
        return Some(name);
    }
    let plain = find("filename")?;
    match plain.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        Some(inner) => {
            let mut out = String::new();
            let mut chars = inner.chars();
            while let Some(c) = chars.next() {
                out.push(if c == '\\' { chars.next()? } else { c });
            }
            Some(out)
        }
        None => Some(plain.to_owned()),
    }
}

fn filename_for_type(content_type: Option<&str>) -> &'static str {
    let mime = content_type
        .and_then(|v| v.split(';').next())
        .map(|v| v.trim().to_ascii_lowercase());
    match mime.as_deref() {
        Some("application/pdf") => "document.pdf",
        Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document") => {
            "document.docx"
        }
        Some("application/msword") => "document.doc",
        Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet") => {
            "document.xlsx"
        }
        Some("application/vnd.openxmlformats-officedocument.presentationml.presentation") => {
            "document.pptx"
        }
        Some("text/markdown") => "document.md",
        Some("text/csv") => "document.csv",
        Some("text/plain") => "document.txt",
        _ => "document",
    }
}

struct Upload {
    dir: tempfile::TempDir,
    path: PathBuf,
    filename: String,
    bytes: u64,
}

fn too_large(limit: usize) -> Failure {
    Failure::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "too_large",
        format!("upload exceeds the {limit}-byte limit"),
    )
}

async fn create_upload(
    temp_dir: &std::path::Path,
    filename: String,
) -> Result<(Upload, tokio::fs::File), Failure> {
    let internal = |e: std::io::Error| {
        Failure::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            format!("temporary storage: {e}"),
        )
    };
    // Uploaded documents are readable by the server user only, whatever the
    // umask or the spool root's permissions.
    let mut builder = tempfile::Builder::new();
    builder.prefix("bulkparse-req-");
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
        options.mode(0o600);
    }
    let dir = builder.tempdir_in(temp_dir).map_err(internal)?;
    let path = dir.path().join(&filename);
    let file = options.open(&path).await.map_err(internal)?;
    Ok((
        Upload {
            dir,
            path,
            filename,
            bytes: 0,
        },
        file,
    ))
}

async fn write_chunk(
    file: &mut tokio::fs::File,
    upload: &mut Upload,
    chunk: &Bytes,
    limit: usize,
) -> Result<(), Failure> {
    upload.bytes += chunk.len() as u64;
    if upload.bytes > limit as u64 {
        return Err(too_large(limit));
    }
    file.write_all(chunk).await.map_err(|e| {
        Failure::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            format!("temporary storage: {e}"),
        )
    })
}

fn body_error(error: impl std::fmt::Display, limit: usize) -> Failure {
    let text = error.to_string();
    if text.contains("length limit") || text.contains("too large") {
        too_large(limit)
    } else {
        bad(format!("could not read request body: {text}"))
    }
}

/// Multipart errors wrap the body's own error; axum reports a length limit
/// hit anywhere in the stream as 413.
fn multipart_error(error: axum::extract::multipart::MultipartError, limit: usize) -> Failure {
    if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
        too_large(limit)
    } else {
        body_error(error, limit)
    }
}

/// Stream the document to disk, collecting any multipart option fields.
async fn receive(app: &App, request: Request, params: &mut Params) -> Result<Upload, Failure> {
    let limit = app.config.max_upload_bytes;
    let headers = request.headers().clone();
    if let Some(length) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
    {
        // Allow multipart framing overhead; the file itself is checked exactly.
        if length > (limit + MULTIPART_OVERHEAD) as u64 {
            return Err(too_large(limit));
        }
    }
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    if content_type
        .as_deref()
        .is_some_and(|t| t.to_ascii_lowercase().starts_with("multipart/form-data"))
    {
        // Count the whole multipart stream, framing and option fields
        // included, even without Content-Length; the file is checked exactly.
        let (parts, body) = request.into_parts();
        let body = Body::new(http_body_util::Limited::new(
            body,
            limit + MULTIPART_OVERHEAD,
        ));
        let request = Request::from_parts(parts, body);
        let mut multipart = Multipart::from_request(request, &())
            .await
            .map_err(|e| bad(format!("invalid multipart body: {e}")))?;
        let mut upload = None;
        let mut part_named = false;
        while let Some(mut field) = multipart
            .next_field()
            .await
            .map_err(|e| multipart_error(e, limit))?
        {
            let name = field.name().unwrap_or_default().to_owned();
            if name == "file" {
                if upload.is_some() {
                    return Err(bad("only one file field is allowed"));
                }
                let named = field.file_name().and_then(safe_filename);
                part_named = named.is_some();
                let filename =
                    named.unwrap_or_else(|| filename_for_type(field.content_type()).to_owned());
                let (mut current, mut file) = create_upload(&app.config.temp_dir, filename).await?;
                while let Some(chunk) =
                    field.chunk().await.map_err(|e| multipart_error(e, limit))?
                {
                    write_chunk(&mut file, &mut current, &chunk, limit).await?;
                }
                file.flush().await.map_err(|e| body_error(e, limit))?;
                upload = Some(current);
            } else {
                // Refuse unknown names before reading, and cap values while
                // reading rather than after collecting them.
                if !Params::known(&name) {
                    return Err(bad(format!("unknown parameter {name:?}")));
                }
                let mut value = Vec::new();
                while let Some(chunk) =
                    field.chunk().await.map_err(|e| multipart_error(e, limit))?
                {
                    if value.len() + chunk.len() > MAX_FIELD_BYTES {
                        return Err(bad(format!("{name}: value too long")));
                    }
                    value.extend_from_slice(&chunk);
                }
                let value = String::from_utf8(value)
                    .map_err(|_| bad(format!("{name}: value is not UTF-8")))?;
                params.set(&name, value.trim())?;
            }
        }
        let mut upload = upload.ok_or_else(|| bad("multipart body has no `file` field"))?;
        if upload.bytes == 0 {
            return Err(bad("empty file"));
        }
        // A form `filename` names an unnamed file part, wherever it appears;
        // a part's own name always wins.
        if let Some(name) = params.filename.as_deref().and_then(safe_filename) {
            if !part_named {
                let renamed = upload.dir.path().join(&name);
                tokio::fs::rename(&upload.path, &renamed)
                    .await
                    .map_err(|e| body_error(e, limit))?;
                upload.path = renamed;
                upload.filename = name;
            }
        }
        return Ok(upload);
    }
    let filename = params
        .filename
        .as_deref()
        .and_then(safe_filename)
        .or_else(|| {
            headers
                .get(header::CONTENT_DISPOSITION)
                .and_then(|v| v.to_str().ok())
                .and_then(disposition_filename)
                .as_deref()
                .and_then(safe_filename)
        })
        .unwrap_or_else(|| filename_for_type(content_type.as_deref()).to_owned());
    let (mut upload, mut file) = create_upload(&app.config.temp_dir, filename).await?;
    let mut body: Body = request.into_body();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|e| body_error(e, limit))?;
        if let Ok(chunk) = frame.into_data() {
            write_chunk(&mut file, &mut upload, &chunk, limit).await?;
        }
    }
    file.flush().await.map_err(|e| body_error(e, limit))?;
    if upload.bytes == 0 {
        return Err(bad("empty request body"));
    }
    Ok(upload)
}

/// Cancels the pool job if the client goes away before the report arrives.
struct CancelOnDrop(Option<bulkparse_pool::CancelHandle>);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.cancel();
        }
    }
}

fn conversion_failure(code: &str, message: &str) -> Failure {
    let (status, code) = match code {
        "unsupported" | "feature_disabled" => {
            (StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_format")
        }
        "malformed" => (StatusCode::UNPROCESSABLE_ENTITY, "malformed"),
        "encrypted" => (StatusCode::UNPROCESSABLE_ENTITY, "encrypted"),
        "incomplete" => (StatusCode::UNPROCESSABLE_ENTITY, "incomplete"),
        "resource_limit" if message.contains("max_input_bytes") => {
            (StatusCode::PAYLOAD_TOO_LARGE, "too_large")
        }
        "resource_limit" | "output_limit" => (StatusCode::UNPROCESSABLE_ENTITY, "resource_limit"),
        "cancelled" => (StatusCode::SERVICE_UNAVAILABLE, "cancelled"),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
    };
    Failure::new(status, code, message)
}

fn job_failure(error: Option<&JobError>) -> Failure {
    match error {
        Some(JobError::Conversion { code, message }) => conversion_failure(code, message),
        Some(JobError::DeadlineExceeded) => Failure::new(
            StatusCode::GATEWAY_TIMEOUT,
            "deadline_exceeded",
            "the request deadline passed before the parse finished",
        ),
        Some(JobError::Worker { message }) => Failure::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "worker_failed",
            format!("parser worker failed and was replaced: {message}"),
        ),
        Some(JobError::Shutdown) => Failure::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "shutting_down",
            "the server is shutting down",
        ),
        Some(JobError::Cancelled) => Failure::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "cancelled",
            "the request was cancelled",
        ),
        None => Failure::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "parse failed without a reported error",
        ),
    }
}

struct Outcome {
    http: StatusCode,
    status: &'static str,
    code: Option<&'static str>,
    pages: Option<usize>,
}

async fn parse(
    State(app): State<Arc<App>>,
    Query(query): Query<BTreeMap<String, String>>,
    request: Request,
) -> Response {
    let started = Instant::now();
    let request_id = app.request_id(request.headers());
    let mut filename = None;
    let mut bytes = None;
    let (response, outcome) = match handle_parse(
        &app,
        query,
        request,
        &request_id,
        started,
        &mut filename,
        &mut bytes,
    )
    .await
    {
        Ok(done) => done,
        Err((failure, report)) => {
            let info = ServerInfo::new(&request_id, started, report.as_ref());
            let retry = (failure.status == StatusCode::SERVICE_UNAVAILABLE)
                .then_some(app.config.retry_after_secs);
            let outcome = Outcome {
                http: failure.status,
                status: "failed",
                code: Some(failure.code),
                pages: None,
            };
            let mut response = error_response(&failure, &info, retry);
            response.headers_mut().insert(
                HeaderName::from_static("x-bulkparse-status"),
                HeaderValue::from_static("failed"),
            );
            (response, outcome)
        }
    };
    log(&serde_json::json!({
        "event": "parse", "request_id": request_id, "filename": filename, "bytes": bytes,
        "pages": outcome.pages, "http_status": outcome.http.as_u16(), "status": outcome.status,
        "error_code": outcome.code, "elapsed_ms": millis(started.elapsed()),
    }));
    response
}

type ParseOutcome = Result<(Response, Outcome), (Failure, Option<JobReport>)>;

async fn handle_parse(
    app: &Arc<App>,
    query: BTreeMap<String, String>,
    request: Request,
    request_id: &str,
    started: Instant,
    filename_out: &mut Option<String>,
    bytes_out: &mut Option<u64>,
) -> ParseOutcome {
    let mut params = Params::default();
    for (key, value) in &query {
        params.set(key, value).map_err(|f| (f, None))?;
    }
    let busy = || {
        app.rejected_busy.fetch_add(1, Ordering::Relaxed);
        Failure::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "queue_full",
            "all workers are busy and the queue is full; retry later",
        )
    };
    let permit = app
        .admission
        .clone()
        .try_acquire_owned()
        .map_err(|_| (busy(), None))?;
    // One budget covers upload, queueing and parsing. The query deadline (or
    // the server's) bounds the upload; a multipart `deadline_ms`, known only
    // once the form is read, can shorten what remains but never extend it.
    let budget = params.deadline(&app.config);
    let upload = tokio::time::timeout(budget, receive(app, request, &mut params))
        .await
        .map_err(|_| {
            (
                Failure::new(
                    StatusCode::REQUEST_TIMEOUT,
                    "upload_timeout",
                    "the upload did not finish within the request deadline",
                ),
                None,
            )
        })?
        .map_err(|f| (f, None))?;
    let remaining = budget
        .min(params.deadline(&app.config))
        .checked_sub(started.elapsed())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| (job_failure(Some(&JobError::DeadlineExceeded)), None))?;
    *filename_out = Some(upload.filename.clone());
    *bytes_out = Some(upload.bytes);
    // Strictness applies to the representation returned, so the worker
    // parses leniently and the result is checked below: Markdown can lose
    // structure (merged cells) that JSON keeps, and the reverse never holds.
    let mut options = params.options(&app.config);
    let strict = std::mem::take(&mut options.strict);
    let output = params.output.unwrap_or(Output::Json);
    let handle = match app.pool.try_submit(&upload.path, options, remaining) {
        Ok(handle) => handle,
        // The pool counts its own refusals (rejected_full, added to
        // rejected_busy in /metrics); counting here too would double it.
        Err(SubmitError::QueueFull) => {
            return Err((
                Failure::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "queue_full",
                    "all workers are busy and the queue is full; retry later",
                ),
                None,
            ))
        }
        Err(SubmitError::Closed) => {
            return Err((
                Failure::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "shutting_down",
                    "the server is shutting down",
                ),
                None,
            ))
        }
        Err(SubmitError::Invalid(message)) => {
            return Err((
                Failure::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", message),
                None,
            ))
        }
    };
    let mut guard = CancelOnDrop(Some(handle.cancellation_handle()));
    // The job owns the upload until its terminal report; the temporary
    // directory is removed only after that, even if the client disconnects.
    // The admission permit travels with it, so a cancelled request keeps its
    // slot until its worker job and spool are gone.
    let waited = tokio::task::spawn_blocking(move || {
        let report = handle.wait();
        drop(upload);
        (report, permit)
    })
    .await;
    // The job reached a terminal state; nothing is left to cancel.
    guard.0 = None;
    let (mut report, permit) = match waited {
        Ok((Ok(report), permit)) => (report, permit),
        _ => {
            return Err((
                Failure::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal",
                    "the pool did not return a report",
                ),
                None,
            ))
        }
    };
    match (report.status, report.conversion.take()) {
        (JobStatus::Complete | JobStatus::Partial, Some(conversion)) => {
            let structural = conversion.result.status == Status::Partial;
            let (partial, diagnostics) = match output {
                Output::Json => (structural, conversion.result.diagnostics.len()),
                // Markdown inherits the parser's losses and adds its own.
                Output::Markdown => (
                    structural || conversion.render_diagnostics.iter().any(|d| d.content_loss),
                    conversion.result.diagnostics.len() + conversion.render_diagnostics.len(),
                ),
            };
            if strict && partial {
                let message = bulkparse::Error::Incomplete(diagnostics).to_string();
                return Err((conversion_failure("incomplete", &message), Some(report)));
            }
            Ok(render(
                conversion, report, output, partial, permit, request_id, started,
            )
            .await)
        }
        _ => Err((job_failure(report.error.as_ref()), Some(report))),
    }
}

async fn render(
    conversion: Box<Conversion>,
    report: JobReport,
    output: Output,
    partial: bool,
    permit: OwnedSemaphorePermit,
    request_id: &str,
    started: Instant,
) -> (Response, Outcome) {
    let pages = conversion
        .result
        .pdf_inspection
        .as_ref()
        .map(|i| i.page_count);
    let status = if partial { "partial" } else { "complete" };
    let id = request_id.to_owned();
    // Encoding owns the permit while it owns the result, and hands it on to
    // the response bytes.
    let encoded = tokio::task::spawn_blocking(move || {
        let info = ServerInfo::new(&id, started, Some(&report));
        let body = match output {
            Output::Json => serde_json::to_vec(&ParseBody {
                result: &conversion.result,
                server: &info,
            })
            .map(|body| (body, "application/json")),
            Output::Markdown => Ok((
                conversion.markdown.into_bytes(),
                "text/markdown; charset=utf-8",
            )),
        };
        body.map(|(body, content_type)| (admitted_body(body, permit), content_type))
    })
    .await;
    let outcome = |http| Outcome {
        http,
        status,
        code: None,
        pages,
    };
    match encoded {
        Ok(Ok((body, content_type))) => {
            let mut response = (StatusCode::OK, body).into_response();
            let headers = response.headers_mut();
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
            headers.insert(
                HeaderName::from_static("x-bulkparse-status"),
                HeaderValue::from_static(status),
            );
            common_headers(headers, request_id);
            (response, outcome(StatusCode::OK))
        }
        _ => {
            let failure = Failure::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "could not encode the result",
            );
            let info = ServerInfo::new(request_id, started, None);
            (
                error_response(&failure, &info, None),
                Outcome {
                    http: failure.status,
                    status: "failed",
                    code: Some(failure.code),
                    pages,
                },
            )
        }
    }
}

// ---------------------------------------------------------------- logging

/// One JSON object per line on stdout. Never pass document text here.
pub fn log(fields: &serde_json::Value) {
    let mut line = serde_json::Map::new();
    line.insert("ts".into(), timestamp().into());
    line.insert(
        "level".into(),
        fields
            .get("level")
            .cloned()
            .unwrap_or_else(|| "info".into()),
    );
    if let serde_json::Value::Object(map) = fields {
        for (k, v) in map {
            if k != "level" {
                line.insert(k.clone(), v.clone());
            }
        }
    }
    println!("{}", serde_json::Value::Object(line));
}

/// RFC 3339 UTC timestamp with milliseconds, without a date-time dependency.
fn timestamp() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        now.subsec_millis()
    )
}

#[cfg(test)]
mod transport_tests;

#[cfg(test)]
mod tests {
    // After the closer fires, every later read, write and flush fails;
    // none may poll the completed close future again (that panics).
    #[tokio::test]
    async fn a_closed_connection_fails_every_later_poll() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let closer = std::sync::Arc::new(super::Closer::default());
        let (near, _far) = tokio::io::duplex(64);
        let mut io = super::StallTimeout::new(near, Duration::from_secs(5), closer.clone());
        closer.close();
        for _ in 0..3 {
            let mut buf = [0u8; 4];
            assert_eq!(
                io.read(&mut buf).await.unwrap_err().kind(),
                std::io::ErrorKind::ConnectionAborted
            );
            assert_eq!(
                io.write(b"x").await.unwrap_err().kind(),
                std::io::ErrorKind::ConnectionAborted
            );
            assert_eq!(
                io.flush().await.unwrap_err().kind(),
                std::io::ErrorKind::ConnectionAborted
            );
        }
    }

    #[test]
    fn content_disposition_filenames_are_parsed_by_syntax() {
        use super::disposition_filename as name;
        assert_eq!(
            name("attachment; filename=\"a; b.csv\"").as_deref(),
            Some("a; b.csv")
        );
        assert_eq!(
            name("attachment; FILENAME=plain.csv").as_deref(),
            Some("plain.csv")
        );
        assert_eq!(
            name("attachment; filename=\"q\\\"x.csv\"").as_deref(),
            Some("q\"x.csv")
        );
        assert_eq!(
            name("attachment; filename=\"fallback.csv\"; filename*=UTF-8''r%C3%A9sum%C3%A9.csv")
                .as_deref(),
            Some("résumé.csv")
        );
        assert_eq!(
            name("attachment; filename*=iso-8859-1''caf%E9.csv").as_deref(),
            Some("café.csv")
        );
        // A malformed escape or unknown charset makes the extended name
        // unusable; `filename` applies if present.
        assert_eq!(name("attachment; filename*=UTF-8''bad%E").as_deref(), None);
        assert_eq!(
            name("attachment; filename*=koi8-r''x.csv; filename=y.csv").as_deref(),
            Some("y.csv")
        );
        assert_eq!(name("inline").as_deref(), None);
        // An unusable extended name falls back to a valid plain one.
        for broken in [
            "UTF-8''r%GGsum.csv",
            "broken",
            "UTF-8''",
            "UTF-8''%2F%2F",
            "UTF-8''report%E",
            "UTF-8''report%",
            "UTF-8''r%+Asum.csv",
        ] {
            let header = format!("attachment; filename=\"fallback.csv\"; filename*={broken}");
            assert_eq!(name(&header).as_deref(), Some("fallback.csv"), "{header}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn spooled_uploads_are_private_to_the_server_user() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let (upload, _file) = super::create_upload(root.path(), "doc.pdf".into())
            .await
            .ok()
            .unwrap();
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(upload.dir.path()), 0o700);
        assert_eq!(mode(&upload.path), 0o600);
    }

    #[tokio::test]
    async fn a_write_without_progress_times_out() {
        use tokio::io::AsyncWriteExt;
        // The far end never reads, so the 64-byte pipe fills and stalls.
        let (near, _far) = tokio::io::duplex(64);
        let mut io = super::StallTimeout::new(near, Duration::from_millis(100), Default::default());
        let started = std::time::Instant::now();
        let error = io.write_all(&[0u8; 4096]).await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn a_reader_that_keeps_up_never_times_out() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (near, mut far) = tokio::io::duplex(64);
        let reader = tokio::spawn(async move {
            let mut all = Vec::new();
            far.read_to_end(&mut all).await.unwrap();
            all.len()
        });
        let mut io = super::StallTimeout::new(near, Duration::from_millis(100), Default::default());
        io.write_all(&[1u8; 64 * 1024]).await.unwrap();
        io.shutdown().await.unwrap();
        drop(io);
        assert_eq!(reader.await.unwrap(), 64 * 1024);
    }

    use super::*;

    #[test]
    fn filenames_are_reduced_to_safe_basenames() {
        assert_eq!(safe_filename("../../etc/passwd").as_deref(), Some("passwd"));
        assert_eq!(
            safe_filename("C:\\docs\\SAP v2.pdf").as_deref(),
            Some("SAP v2.pdf")
        );
        assert_eq!(safe_filename("..").as_deref(), None);
        assert_eq!(safe_filename("a\u{0}b.pdf").as_deref(), Some("a_b.pdf"));
        let long = format!("{}.pdf", "x".repeat(300));
        assert!(safe_filename(&long).unwrap().ends_with(".pdf"));
        assert!(safe_filename(&long).unwrap().len() <= super::MAX_NAME_BYTES);
        // Bounded in bytes: 86 CJK characters are 258 bytes in UTF-8, over
        // the usual 255-byte file-name limit.
        let wide = format!(
            "{}.pdf",
            "临床试验方案"
                .repeat(15)
                .chars()
                .take(86)
                .collect::<String>()
        );
        let safe = safe_filename(&wide).unwrap();
        assert!(safe.len() <= 120, "{} bytes", safe.len());
        assert!(safe.ends_with(".pdf"));
    }

    #[test]
    fn timestamps_are_rfc3339() {
        let ts = timestamp();
        assert_eq!(ts.len(), 24, "{ts}");
        assert!(ts.ends_with('Z') && ts.as_bytes()[10] == b'T');
    }

    #[test]
    fn conversion_errors_map_to_client_statuses() {
        assert_eq!(
            conversion_failure("unsupported", "").status,
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
        assert_eq!(
            conversion_failure("malformed", "").status,
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            conversion_failure("resource_limit", "Resource limit exceeded: max_input_bytes").status,
            StatusCode::PAYLOAD_TOO_LARGE
        );
        assert_eq!(
            conversion_failure("io", "").status,
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }
}
