//! HTTP/1 lifecycle tests over in-memory connections through `serve_with`:
//! admission while the transport holds a response, and the drain budget.
//! Workers are the pool's test peer, whose `large` job returns a converted
//! result with about 300 KiB of Markdown.
use super::*;
use std::path::Path;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn config() -> Config {
    Config {
        host: "127.0.0.1".into(),
        port: 0,
        worker: "python3".into(),
        worker_args: vec![Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../bulkparse-pool/tests/fault_worker.py")
            .to_str()
            .unwrap()
            .into()],
        workers: 1,
        queue: 2,
        deadline: Duration::from_secs(30),
        max_upload_bytes: 1024 * 1024,
        max_response_bytes: 64 * 1024 * 1024,
        max_jobs_per_worker: 100,
        retry_after_secs: 7,
        write_timeout: Duration::from_secs(30),
        drain_timeout: Duration::from_secs(30),
        temp_dir: std::env::temp_dir(),
        warm_up: false,
    }
}

/// One in-memory connection.
struct OneConnection<T>(Option<T>);

impl<T> axum::serve::Listener for OneConnection<T>
where
    T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    type Io = T;
    type Addr = ();
    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.0.take() {
            Some(io) => (io, ()),
            None => std::future::pending().await,
        }
    }
    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(())
    }
}

/// An in-memory transport that reports vectored-write support or not; hyper
/// copies response bytes into its own buffer for scalar-only transports.
struct Transport {
    io: tokio::io::DuplexStream,
    vectored: bool,
}

impl AsyncRead for Transport {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl AsyncWrite for Transport {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.io).poll_write(cx, buf)
    }
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.io).poll_write_vectored(cx, bufs)
    }
    fn is_write_vectored(&self) -> bool {
        self.vectored
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

/// Serve one in-memory connection with a 4 KiB buffer and request the test
/// peer's large result as Markdown.
async fn serve_one(
    c: Config,
    vectored: bool,
) -> (
    Arc<App>,
    tokio::io::DuplexStream,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let app = App::new(c).unwrap();
    let (server_io, mut client) = tokio::io::duplex(4096);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(serve_with(
        app.clone(),
        OneConnection(Some(Transport {
            io: server_io,
            vectored,
        })),
        async move {
            let _ = stopped.await;
        },
    ));
    let request = "POST /v1/parse?output=markdown&filename=large HTTP/1.1\r\nHost: test\r\n\
                   Content-Type: text/plain\r\nContent-Length: 1\r\n\r\nx";
    client.write_all(request.as_bytes()).await.unwrap();
    (app, client, stop, server)
}

async fn read_prefix(client: &mut tokio::io::DuplexStream) {
    let mut prefix = [0u8; 12];
    tokio::time::timeout(Duration::from_secs(20), client.read_exact(&mut prefix))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&prefix, b"HTTP/1.1 200");
}

// The slot covers the response until the transport has taken all of it,
// not only until the body stream reaches its end.
#[tokio::test]
async fn the_slot_is_held_while_the_transport_still_holds_the_response() {
    for vectored in [true, false] {
        slot_held_until_delivered(vectored).await;
    }
}

async fn slot_held_until_delivered(vectored: bool) {
    let (app, mut client, _stop, _server) = serve_one(config(), vectored).await;
    read_prefix(&mut client).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        app.admitted(),
        1,
        "slot released with most of the response unsent (vectored: {vectored})"
    );
    // Read to the end of the chunked body.
    let mut rest = Vec::new();
    let mut buf = [0u8; 65536];
    while !rest.ends_with(b"\r\n0\r\n\r\n") {
        let n = client.read(&mut buf).await.unwrap();
        assert!(n > 0);
        rest.extend_from_slice(&buf[..n]);
    }
    assert!(rest.len() > 300_000);
    let end = Instant::now() + Duration::from_secs(5);
    while app.admitted() != 0 {
        assert!(Instant::now() < end, "slot not released after delivery");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

// Graceful shutdown has its own budget: a reader that keeps making slow
// progress cannot hold the server open past it.
#[tokio::test]
async fn graceful_shutdown_stops_after_its_drain_budget() {
    let mut c = config();
    c.write_timeout = Duration::from_millis(400);
    c.drain_timeout = Duration::from_millis(500);
    let (_app, mut client, stop, server) = serve_one(c, true).await;
    read_prefix(&mut client).await;
    // Read slowly while the server drains; once it has returned, read what
    // the pipe still buffers at full speed until the stream ends.
    let returned = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let fast = returned.clone();
    let reader = tokio::spawn(async move {
        let mut total = 12;
        let mut buf = vec![0u8; 65536];
        loop {
            let size = if fast.load(Ordering::Acquire) {
                buf.len()
            } else {
                tokio::time::sleep(Duration::from_millis(100)).await;
                16
            };
            match client.read(&mut buf[..size]).await {
                Ok(0) | Err(_) => return (Instant::now(), total),
                Ok(n) => total += n,
            }
        }
    });
    let started = Instant::now();
    stop.send(()).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("server still draining after its budget");
    result.unwrap().unwrap();
    let done = Instant::now();
    returned.store(true, Ordering::Release);
    assert!(
        done - started < Duration::from_secs(2),
        "{:?}",
        done - started
    );
    // The cut-off connection is closed, not left serving the slow reader:
    // the stream ends promptly, well short of the full response.
    let (closed, total) = tokio::time::timeout(Duration::from_secs(2), reader)
        .await
        .expect("connection still open after the drain budget")
        .unwrap();
    assert!(closed - done < Duration::from_secs(1));
    assert!(
        total < 300_000,
        "{total} bytes: the response was not cut off"
    );
}

// A drain cutoff that lands mid-upload ends that request without panicking
// the detached connection task (a panic there is otherwise invisible).
#[tokio::test]
async fn a_cutoff_during_an_upload_closes_it_cleanly() {
    static CLOSE_PANICS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let previous = Arc::new(std::panic::take_hook());
    let chained = previous.clone();
    std::panic::set_hook(Box::new(move |info| {
        if info.to_string().contains("after completion") {
            CLOSE_PANICS.fetch_add(1, Ordering::SeqCst);
        } else {
            chained(info);
        }
    }));

    let spool = tempfile::tempdir().unwrap();
    let mut c = config();
    c.drain_timeout = Duration::from_millis(100);
    c.temp_dir = spool.path().to_path_buf();
    let app = App::new(c).unwrap();
    let (server_io, mut client) = tokio::io::duplex(4096);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(serve_with(
        app.clone(),
        OneConnection(Some(Transport {
            io: server_io,
            vectored: true,
        })),
        async move {
            let _ = stopped.await;
        },
    ));
    let head = "POST /v1/parse?filename=a.txt HTTP/1.1\r\nHost: test\r\n\
                Content-Type: text/plain\r\nContent-Length: 12\r\n\r\nhalf a";
    client.write_all(head.as_bytes()).await.unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while app.admitted() == 0 {
        assert!(Instant::now() < end, "upload never admitted");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    // Let the connection task see the close and finish.
    let mut buf = vec![0u8; 4096];
    let ended = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match client.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
        }
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let panics = CLOSE_PANICS.load(Ordering::SeqCst);
    // Remove this hook (releasing its clone) before restoring the previous.
    drop(std::panic::take_hook());
    if let Ok(hook) = Arc::try_unwrap(previous) {
        std::panic::set_hook(hook);
    }
    assert!(ended.is_ok(), "connection still open after the cutoff");
    assert_eq!(panics, 0, "a connection task panicked at the cutoff");
    assert_eq!(app.admitted(), 0);
    assert_eq!(std::fs::read_dir(spool.path()).unwrap().count(), 0);
}
