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

/// Serve one in-memory connection with a 4 KiB buffer and request the test
/// peer's large result as Markdown.
async fn serve_one(
    c: Config,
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
        OneConnection(Some(server_io)),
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
    let (app, mut client, _stop, _server) = serve_one(config()).await;
    read_prefix(&mut client).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        app.admitted(),
        1,
        "slot released with most of the response unsent"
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
    let (_app, mut client, stop, server) = serve_one(c).await;
    read_prefix(&mut client).await;
    let reader = tokio::spawn(async move {
        let mut byte = [0u8; 16];
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if client.read(&mut byte).await.map_or(true, |n| n == 0) {
                return;
            }
        }
    });
    let started = Instant::now();
    stop.send(()).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("server still draining after its budget");
    result.unwrap().unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    reader.abort();
}
