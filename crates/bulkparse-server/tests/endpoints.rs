//! Endpoint tests against the in-process router. The real parser runs in
//! child processes started from this package's binary (`worker` subcommand);
//! hang/crash faults use the pool's test-only Python protocol peer.
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use bulkparse_server::{router, App, Config};
use http_body_util::BodyExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tower::ServiceExt;

fn config() -> Config {
    Config {
        host: "127.0.0.1".into(),
        port: 0,
        worker: env!("CARGO_BIN_EXE_bulkparse-server").into(),
        worker_args: vec!["worker".into()],
        workers: 1,
        queue: 2,
        deadline: Duration::from_secs(30),
        max_upload_bytes: 4 * 1024 * 1024,
        max_response_bytes: 64 * 1024 * 1024,
        max_jobs_per_worker: 100,
        retry_after_secs: 7,
        write_timeout: Duration::from_secs(30),
        drain_timeout: Duration::from_secs(30),
        temp_dir: std::env::temp_dir(),
        warm_up: false,
    }
}

/// The pool's fault peer: a file named `hang` never finishes, `crash` exits.
fn fault_config() -> Config {
    let mut c = config();
    c.worker = "python3".into();
    c.worker_args = vec![Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../bulkparse-pool/tests/fault_worker.py")
        .to_str()
        .unwrap()
        .into()];
    c
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(name),
    )
    .unwrap()
}

fn multipart(filename: &str, bytes: &[u8], fields: &[(&str, &str)]) -> (String, Vec<u8>) {
    let boundary = "bulkparse-test-boundary-7d1f";
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

fn upload(uri: &str, filename: &str, bytes: &[u8]) -> Request<Body> {
    let (content_type, body) = multipart(filename, bytes, &[]);
    Request::post(uri)
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(body))
        .unwrap()
}

struct Reply {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&self.body)))
    }
}

async fn send(app: &Router, request: Request<Body>) -> Reply {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    Reply {
        status,
        headers,
        body,
    }
}

async fn get(app: &Router, uri: &str) -> Reply {
    send(app, Request::get(uri).body(Body::empty()).unwrap()).await
}

fn start(config: Config) -> (Arc<App>, Router) {
    let app = App::new(config).unwrap();
    (app.clone(), router(app))
}

fn assert_versioned(reply: &Reply) {
    let build = reply.headers["x-bulkparse-version"].to_str().unwrap();
    assert!(build.starts_with(env!("CARGO_PKG_VERSION")), "{build}");
    assert!(reply.headers.contains_key("x-request-id"));
}

#[tokio::test]
async fn health_is_up_and_versioned() {
    let (_, app) = start(config());
    let reply = get(&app, "/health").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()["status"], "ok");
    assert_versioned(&reply);
}

#[tokio::test]
async fn ready_waits_for_a_working_worker() {
    let mut c = config();
    c.warm_up = true;
    let (state, app) = start(c);
    let reply = get(&app, "/ready").await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(reply.json()["reason"], "warming_up");
    tokio::time::timeout(Duration::from_secs(30), state.warm_up())
        .await
        .unwrap();
    let reply = get(&app, "/ready").await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
    assert_versioned(&reply);
}

#[tokio::test]
async fn parse_returns_the_cli_parse_result_plus_server_info() {
    let (_, app) = start(config());
    let bytes = fixture("hello.md");
    let reply = send(
        &app,
        Request::post("/v1/parse")
            .header("x-request-id", "req-42")
            .header(header::CONTENT_TYPE, multipart("hello.md", &bytes, &[]).0)
            .body(Body::from(multipart("hello.md", &bytes, &[]).1))
            .unwrap(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_versioned(&reply);
    assert_eq!(reply.headers["x-request-id"], "req-42");
    let mut body = reply.json();
    let server = body.as_object_mut().unwrap().remove("server").unwrap();
    assert_eq!(server["request_id"], "req-42");
    assert_eq!(server["version"], env!("CARGO_PKG_VERSION"));
    assert!(server["elapsed_ms"].as_f64().unwrap() > 0.);
    assert!(server["git_sha"].as_str().is_some_and(|s| !s.is_empty()));
    // Identical to what the library (and so the CLI with --to json) produces.
    let mut options = bulkparse::Options::default();
    options.limits.max_input_bytes = 4 * 1024 * 1024;
    let expected = bulkparse::Parser::new(options)
        .parse_bytes(&bytes, Some("hello.md"))
        .unwrap();
    assert_eq!(body, serde_json::to_value(&expected).unwrap());
    assert_eq!(body["status"], "complete");
}

#[tokio::test]
async fn pdf_partial_results_are_200_with_partial_status() {
    let (_, app) = start(config());
    let reply = send(
        &app,
        Request::post("/v1/parse")
            .header(header::CONTENT_TYPE, "application/pdf")
            .body(Body::from(fixture("native-and-empty.pdf")))
            .unwrap(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    let body = reply.json();
    assert_eq!(body["status"], "partial");
    assert_eq!(reply.headers["x-bulkparse-status"], "partial");
    assert!(body["document"]["blocks"][0]["source"]["page"].is_number());
    assert!(body["pdf_inspection"]["page_count"].is_number());
}

#[tokio::test]
async fn markdown_output_and_form_options() {
    let (_, app) = start(config());
    let (content_type, body) =
        multipart("hello.md", &fixture("hello.md"), &[("output", "markdown")]);
    let reply = send(
        &app,
        Request::post("/v1/parse")
            .header(header::CONTENT_TYPE, content_type)
            .body(Body::from(body))
            .unwrap(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(reply.headers[header::CONTENT_TYPE]
        .to_str()
        .unwrap()
        .starts_with("text/markdown"));
    assert!(String::from_utf8(reply.body.clone()).unwrap().contains('#'));
    assert_versioned(&reply);
}

#[tokio::test]
async fn oversized_uploads_are_413() {
    let mut c = config();
    c.max_upload_bytes = 1024;
    let (_, app) = start(c);
    let big = vec![b'a'; 4096];
    let reply = send(&app, upload("/v1/parse", "big.txt", &big)).await;
    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(reply.json()["code"], "too_large");
    assert_versioned(&reply);
    // Without Content-Length the streamed byte count still enforces the limit.
    let reply = send(
        &app,
        Request::post("/v1/parse?filename=big.txt")
            .header(header::CONTENT_TYPE, "text/plain")
            .body(Body::from_stream(futures_stream(big)))
            .unwrap(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);
}

fn futures_stream(
    bytes: Vec<u8>,
) -> impl futures_util::Stream<Item = Result<Vec<u8>, std::io::Error>> {
    let chunks: Vec<_> = bytes.chunks(512).map(|c| Ok(c.to_vec())).collect();
    futures_util::stream::iter(chunks)
}

#[tokio::test]
async fn unsupported_malformed_and_bad_parameters_are_4xx() {
    let (_, app) = start(config());
    let reply = send(&app, upload("/v1/parse", "x.xyz", b"random \x00\x01 bytes")).await;
    assert_eq!(reply.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(reply.json()["code"], "unsupported_format");
    let reply = send(&app, upload("/v1/parse", "bad.pdf", b"%PDF-1.4\ngarbage")).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(reply.json()["code"], "malformed");
    for uri in [
        "/v1/parse?output=xml",
        "/v1/parse?pages=1-3",
        "/v1/parse?nope=1",
    ] {
        let reply = send(&app, upload(uri, "hello.md", b"# Hi")).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(reply.json()["code"], "bad_request");
    }
    let reply = send(
        &app,
        Request::post("/v1/parse")
            .header(header::CONTENT_TYPE, multipart("a", b"", &[]).0)
            .body(Body::from("--bulkparse-test-boundary-7d1f--\r\n"))
            .unwrap(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
}

async fn wait_for(app: &Router, field: &str, value: u64) {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if get(app, "/metrics").await.json()[field].as_u64() == Some(value) {
            return;
        }
        assert!(Instant::now() < end, "{field} never reached {value}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn deadline_is_504() {
    let (_, app) = start(fault_config());
    let started = Instant::now();
    let reply = send(&app, upload("/v1/parse?deadline_ms=300", "hang", b"x")).await;
    assert_eq!(reply.status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(reply.json()["code"], "deadline_exceeded");
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_versioned(&reply);
}

#[tokio::test]
async fn a_full_queue_is_503_with_retry_after() {
    let mut c = fault_config();
    c.queue = 1;
    let (_, app) = start(c);
    let busy = |app: Router| {
        tokio::spawn(
            async move { send(&app, upload("/v1/parse?deadline_ms=3000", "hang", b"x")).await },
        )
    };
    let first = busy(app.clone());
    wait_for(&app, "active", 1).await;
    let second = busy(app.clone());
    wait_for(&app, "queued", 1).await;
    let ready = get(&app, "/ready").await;
    assert_eq!(ready.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(ready.json()["reason"], "queue_full");
    let reply = send(&app, upload("/v1/parse", "hello.md", b"# Hi")).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(reply.headers[header::RETRY_AFTER], "7");
    assert_eq!(reply.json()["code"], "queue_full");
    assert_versioned(&reply);
    assert_eq!(get(&app, "/metrics").await.json()["rejected_busy"], 1);
    for task in [first, second] {
        assert_eq!(task.await.unwrap().status, StatusCode::GATEWAY_TIMEOUT);
    }
}

#[tokio::test]
async fn a_worker_crash_is_500_and_the_server_keeps_serving() {
    let (_, app) = start(fault_config());
    let reply = send(&app, upload("/v1/parse", "crash", b"x")).await;
    assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(reply.json()["code"], "worker_failed");
    assert_eq!(get(&app, "/health").await.status, StatusCode::OK);
    // The next job reaches a replacement worker (the fault peer answers
    // every ordinary file with this marker).
    let reply = send(&app, upload("/v1/parse", "next.md", b"# Hi")).await;
    assert!(
        String::from_utf8_lossy(&reply.body).contains("test peer processed request"),
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    let metrics = get(&app, "/metrics").await.json();
    assert_eq!(metrics["worker_failures"], 1);
    assert_eq!(metrics["worker_starts"], 2);
}

#[cfg(unix)]
#[tokio::test]
async fn a_killed_real_worker_is_replaced_transparently() {
    let (_, app) = start(config());
    let bytes = fixture("hello.md");
    assert_eq!(
        send(&app, upload("/v1/parse", "a.md", &bytes)).await.status,
        StatusCode::OK
    );
    let pid = get(&app, "/metrics").await.json()["worker_pids"][0]
        .as_u64()
        .unwrap();
    let killed = std::process::Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    tokio::time::sleep(Duration::from_millis(100)).await;
    let reply = send(&app, upload("/v1/parse", "b.md", &bytes)).await;
    assert_eq!(
        reply.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    assert_eq!(reply.json()["status"], "complete");
    assert_eq!(get(&app, "/metrics").await.json()["worker_starts"], 2);
}

#[tokio::test]
async fn multipart_uploads_above_two_megabytes_are_accepted() {
    let (_, app) = start(config());
    let mut text = String::from("# Large\n\n");
    while text.len() < 3 * 1024 * 1024 {
        text.push_str("A paragraph of protocol text that repeats to make a large upload.\n\n");
    }
    let reply = send(
        &app,
        upload("/v1/parse?output=markdown", "large.md", text.as_bytes()),
    )
    .await;
    assert_eq!(
        reply.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&reply.body[..200.min(reply.body.len())])
    );
}

/// A body that sends one chunk and then never finishes.
fn stalled_body() -> Body {
    use futures_util::StreamExt;
    let first = futures_util::stream::iter([Ok::<_, std::io::Error>(b"# Slow".to_vec())]);
    Body::from_stream(first.chain(futures_util::stream::pending()))
}

fn stalled(uri: &str) -> Request<Body> {
    Request::post(uri)
        .header(header::CONTENT_TYPE, "text/markdown")
        .body(stalled_body())
        .unwrap()
}

#[tokio::test]
async fn a_stalled_upload_times_out_and_frees_its_slot() {
    let spool = tempfile::tempdir().unwrap();
    let mut c = config();
    c.deadline = Duration::from_millis(800);
    c.temp_dir = spool.path().to_path_buf();
    let (_, app) = start(c);
    let started = Instant::now();
    let reply = send(&app, stalled("/v1/parse")).await;
    assert_eq!(reply.status, StatusCode::REQUEST_TIMEOUT);
    assert_eq!(reply.json()["code"], "upload_timeout");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_versioned(&reply);
    // The slot and the spooled bytes are released.
    assert_eq!(std::fs::read_dir(spool.path()).unwrap().count(), 0);
    let reply = send(&app, upload("/v1/parse", "next.md", b"# Next")).await;
    assert_eq!(reply.status, StatusCode::OK);
}

#[tokio::test]
async fn the_deadline_includes_upload_time() {
    let (_, app) = start(config());
    // A body slower than the request's own deadline never reaches a worker.
    let reply = send(&app, stalled("/v1/parse?deadline_ms=300")).await;
    assert_eq!(reply.status, StatusCode::REQUEST_TIMEOUT);
    assert_eq!(get(&app, "/metrics").await.json()["accepted"], 0);
}

#[tokio::test]
async fn readiness_fails_while_uploads_fill_every_slot() {
    let mut c = config();
    c.queue = 1;
    c.deadline = Duration::from_secs(3);
    let (_, app) = start(c);
    let pending: Vec<_> = (0..2)
        .map(|_| {
            let app = app.clone();
            tokio::spawn(async move { send(&app, stalled("/v1/parse")).await })
        })
        .collect();
    wait_for(&app, "admitted", 2).await;
    let ready = get(&app, "/ready").await;
    assert_eq!(ready.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(ready.json()["reason"], "queue_full");
    let reply = send(&app, upload("/v1/parse", "hello.md", b"# Hi")).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    for task in pending {
        assert_eq!(task.await.unwrap().status, StatusCode::REQUEST_TIMEOUT);
    }
    assert_eq!(get(&app, "/ready").await.status, StatusCode::OK);
}

// Markdown flattens the workbook's merged cells; JSON keeps them. Strictness
// and the reported status follow the representation the client asked for.
#[tokio::test]
async fn strictness_and_status_follow_the_requested_output() {
    let (_, app) = start(config());
    let ledger = fixture("office-authored/ledger.xlsx");
    let reply = send(
        &app,
        upload("/v1/parse?strict=true", "ledger.xlsx", &ledger),
    )
    .await;
    assert_eq!(
        reply.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    assert_eq!(reply.json()["status"], "complete");
    let reply = send(
        &app,
        upload(
            "/v1/parse?strict=true&output=markdown",
            "ledger.xlsx",
            &ledger,
        ),
    )
    .await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(reply.json()["code"], "incomplete");
    let reply = send(
        &app,
        upload("/v1/parse?output=markdown", "ledger.xlsx", &ledger),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.headers["x-bulkparse-status"], "partial");
    // A structurally partial document is still rejected under strict JSON.
    let reply = send(
        &app,
        Request::post("/v1/parse?strict=true")
            .header(header::CONTENT_TYPE, "application/pdf")
            .body(Body::from(fixture("native-and-empty.pdf")))
            .unwrap(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(reply.json()["code"], "incomplete");
}

// A response holds its admission slot until its body has been sent, so
// completed results waiting for slow readers count against the bound.
#[tokio::test]
async fn unsent_responses_keep_their_admission_slots() {
    let mut c = config();
    c.queue = 1;
    let (_, app) = start(c);
    let mut held = Vec::new();
    for name in ["a.md", "b.md"] {
        let response = app
            .clone()
            .oneshot(upload("/v1/parse", name, b"# Held"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        held.push(response);
    }
    assert_eq!(get(&app, "/metrics").await.json()["admitted"], 2);
    let reply = send(&app, upload("/v1/parse", "c.md", b"# Refused")).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    drop(held);
    let reply = send(&app, upload("/v1/parse", "d.md", b"# Accepted")).await;
    assert_eq!(reply.status, StatusCode::OK);
}

fn streamed_multipart(content_type: String, body: Vec<u8>) -> Request<Body> {
    // No Content-Length: limits must hold while the body streams.
    Request::post("/v1/parse")
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from_stream(futures_stream(body)))
        .unwrap()
}

#[tokio::test]
async fn multipart_fields_are_bounded_while_reading() {
    let mut c = config();
    c.max_upload_bytes = 1024;
    let (_, app) = start(c);
    // An unknown field is refused by name, before its contents are read.
    let junk = "x".repeat(32 * 1024);
    let (content_type, body) = multipart("a.md", b"# A", &[("junk", &junk)]);
    let reply = send(&app, streamed_multipart(content_type, body)).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(
        reply.json()["message"]
            .as_str()
            .unwrap()
            .contains("unknown parameter"),
        "{:?}",
        reply.json()
    );
    // Many small valid fields still count against the body limit.
    let fields: Vec<(&str, &str)> = (0..5000).map(|_| ("images", "true")).collect();
    let (content_type, body) = multipart("a.md", b"# A", &fields);
    let reply = send(&app, streamed_multipart(content_type, body)).await;
    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(reply.json()["code"], "too_large");
}

fn has_heading(reply: &Reply) -> bool {
    reply.json()["document"]["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["type"] == "heading")
}

// The file part's own name wins over a `filename` field, whatever it is
// called; a `filename` field names an unnamed part, before or after it.
#[tokio::test]
async fn multipart_filename_precedence_is_by_provenance() {
    let (_, app) = start(config());
    let (content_type, body) =
        multipart("document.md", b"# Title", &[("filename", "override.txt")]);
    let reply = send(&app, streamed_multipart(content_type, body)).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(has_heading(&reply), "{:?}", reply.json());

    let boundary = "bulkparse-test-boundary-7d1f";
    let unnamed = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"\r\n\r\n# Title\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"filename\"\r\n\r\nnotes.md\r\n\
         --{boundary}--\r\n"
    );
    let reply = send(
        &app,
        streamed_multipart(
            format!("multipart/form-data; boundary={boundary}"),
            unnamed.into_bytes(),
        ),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(has_heading(&reply), "{:?}", reply.json());
}

#[tokio::test]
async fn an_empty_document_is_400_raw_or_multipart() {
    let (_, app) = start(config());
    let reply = send(
        &app,
        Request::post("/v1/parse?filename=empty.md")
            .header(header::CONTENT_TYPE, "text/markdown")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    let reply = send(&app, upload("/v1/parse", "empty.md", b"")).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.json()["code"], "bad_request");
}

#[tokio::test]
async fn a_long_multibyte_filename_is_accepted() {
    let (_, app) = start(config());
    let name = format!(
        "{}.md",
        "临床试验方案"
            .repeat(15)
            .chars()
            .take(86)
            .collect::<String>()
    );
    let reply = send(&app, upload("/v1/parse", &name, b"# Title")).await;
    assert_eq!(
        reply.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    assert!(has_heading(&reply));
}

#[tokio::test]
async fn error_responses_carry_the_documented_headers() {
    let (_, app) = start(config());
    let reply = send(&app, upload("/v1/parse?nope=1", "a.md", b"# A")).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_versioned(&reply);
    assert_eq!(reply.headers["x-bulkparse-status"], "failed");
    let reply = get(&app, "/v2/parse").await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert_versioned(&reply);
    let reply = send(
        &app,
        Request::get("/v1/parse")
            .header("x-request-id", "probe-405")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_versioned(&reply);
    assert_eq!(reply.headers["x-request-id"], "probe-405");
}

#[tokio::test]
async fn a_form_deadline_cannot_extend_the_query_deadline() {
    let (_, app) = start(fault_config());
    let started = Instant::now();
    let (content_type, body) = multipart("hang", b"x", &[("deadline_ms", "1500")]);
    let reply = send(
        &app,
        Request::post("/v1/parse?deadline_ms=300")
            .header(header::CONTENT_TYPE, content_type)
            .body(Body::from(body))
            .unwrap(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::GATEWAY_TIMEOUT);
    assert!(
        started.elapsed() < Duration::from_millis(1200),
        "{:?}",
        started.elapsed()
    );
}
#[tokio::test]
async fn strict_markdown_errors_count_the_parser_diagnostics() {
    let (_, app) = start(config());
    let reply = send(
        &app,
        Request::post("/v1/parse?strict=true&output=markdown")
            .header(header::CONTENT_TYPE, "application/pdf")
            .body(Body::from(fixture("native-and-empty.pdf")))
            .unwrap(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    let message = reply.json()["message"].as_str().unwrap().to_owned();
    assert!(!message.contains("(0 diagnostics)"), "{message}");
}
#[tokio::test]
async fn raw_upload_filenames_follow_content_disposition_syntax() {
    let (_, app) = start(config());
    for disposition in [
        "attachment; filename=\"sample.csv\"",
        "attachment; filename=\"sample; final.csv\"",
        "attachment; Filename=\"sample.csv\"",
        "attachment; filename*=UTF-8''r%C3%A9sum%C3%A9.csv",
    ] {
        let reply = send(
            &app,
            Request::post("/v1/parse")
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .header(header::CONTENT_DISPOSITION, disposition)
                .body(Body::from("a,b\n1,2\n3,4\n"))
                .unwrap(),
        )
        .await;
        assert_eq!(
            reply.status,
            StatusCode::OK,
            "{disposition}: {}",
            String::from_utf8_lossy(&reply.body)
        );
        assert_eq!(reply.json()["document"]["format"], "csv", "{disposition}");
    }
}
// A cancelled request keeps its slot until its worker job and spool are gone.
#[tokio::test]
async fn a_cancelled_request_releases_its_slot_after_cleanup() {
    let spool = tempfile::tempdir().unwrap();
    let mut c = fault_config();
    c.temp_dir = spool.path().to_path_buf();
    let (state, app) = start(c);
    let task = {
        let app = app.clone();
        tokio::spawn(
            async move { send(&app, upload("/v1/parse?deadline_ms=5000", "hang", b"x")).await },
        )
    };
    wait_for(&app, "active", 1).await;
    task.abort();
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        // Read the spool first: the slot may only free after it is empty.
        let files = std::fs::read_dir(spool.path()).unwrap().count();
        if state.admitted() == 0 {
            assert_eq!(files, 0, "slot released while the spool still existed");
            break;
        }
        assert!(Instant::now() < end, "slot never released");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}
/// One in-memory connection for `serve_with`.
struct OneConnection(Option<tokio::io::DuplexStream>);

impl axum::serve::Listener for OneConnection {
    type Io = tokio::io::DuplexStream;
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

fn large_markdown() -> Vec<u8> {
    let mut text = String::from("# Large\n\n");
    while text.len() < 300_000 {
        text.push_str("A paragraph of protocol text repeated to make a large response.\n\n");
    }
    text.into_bytes()
}

/// Start `serve_with` on one in-memory connection with a small buffer and
/// send a raw request for a large Markdown response.
async fn serve_one(
    c: Config,
) -> (
    Arc<App>,
    tokio::io::DuplexStream,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    use tokio::io::AsyncWriteExt;
    let state = App::new(c).unwrap();
    let (server_io, mut client) = tokio::io::duplex(4096);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(bulkparse_server::serve_with(
        state.clone(),
        OneConnection(Some(server_io)),
        async move {
            let _ = stopped.await;
        },
    ));
    let body = large_markdown();
    let head = format!(
        "POST /v1/parse?output=markdown&filename=large.md HTTP/1.1\r\nHost: test\r\n\
         Content-Type: text/markdown\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let writer = async {
        client.write_all(head.as_bytes()).await.unwrap();
        client.write_all(&body).await.unwrap();
    };
    tokio::time::timeout(Duration::from_secs(20), writer)
        .await
        .unwrap();
    (state, client, stop, server)
}

// The slot covers the response until the transport has taken all of it,
// not only until the body stream reaches its end.
#[tokio::test]
async fn the_slot_is_held_while_the_transport_still_holds_the_response() {
    use tokio::io::AsyncReadExt;
    let (state, mut client, _stop, _server) = serve_one(config()).await;
    let mut prefix = [0u8; 12];
    client.read_exact(&mut prefix).await.unwrap();
    assert_eq!(&prefix, b"HTTP/1.1 200");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        state.admitted(),
        1,
        "slot released with most of the response unsent"
    );
    let mut rest = Vec::new();
    let mut buf = [0u8; 65536];
    while rest.len() < 300_000 {
        let n = client.read(&mut buf).await.unwrap();
        assert!(n > 0);
        rest.extend_from_slice(&buf[..n]);
    }
    let end = Instant::now() + Duration::from_secs(5);
    while state.admitted() != 0 {
        assert!(Instant::now() < end, "slot not released after delivery");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
// Graceful shutdown has its own budget: a reader that keeps making slow
// progress cannot hold the server open past it.
#[tokio::test]
async fn graceful_shutdown_stops_after_its_drain_budget() {
    use tokio::io::AsyncReadExt;
    let mut c = config();
    c.write_timeout = Duration::from_millis(400);
    c.drain_timeout = Duration::from_millis(500);
    let (_state, mut client, stop, server) = serve_one(c).await;
    let mut prefix = [0u8; 12];
    client.read_exact(&mut prefix).await.unwrap();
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
