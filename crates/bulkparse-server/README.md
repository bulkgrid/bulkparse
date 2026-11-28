# bulkparse-server

HTTP service for BulkParse. POST a document, get the BulkParse `ParseResult` JSON
back: the same structure `bulkparse parse FILE --to json` writes, plus a `server`
object. Parsing runs in persistent worker processes managed by
[`bulkparse-pool`](../bulkparse-pool/README.md), with bounded concurrency, a bounded
queue, per-request deadlines and automatic replacement of crashed workers. Uploads
are streamed to a private temporary directory, never buffered in memory.

The server is one binary. It starts its parser workers as child processes of
itself (`bulkparse-server worker`), so the image needs nothing else. It needs no
network access, OCR models or Python.

## Run locally

```sh
cargo run --release -p bulkparse-server
# or
docker build -f crates/bulkparse-server/Dockerfile \
  --build-arg BULKPARSE_GIT_SHA=$(git rev-parse --short=12 HEAD) -t bulkparse-server .
docker run --rm -p 5003:5003 bulkparse-server
```

```sh
curl -s localhost:5003/health
curl -s localhost:5003/ready
# Multipart upload; the filename is kept for format detection.
curl -s -F file=@CDISCPILOT01_SAP_final.pdf localhost:5003/v1/parse > sap.json
# Raw body with a content type (and optionally a filename).
curl -s -H 'Content-Type: application/pdf' --data-binary @protocol.pdf \
  'localhost:5003/v1/parse?filename=protocol.pdf' > protocol.json
# Markdown instead of JSON.
curl -s -F file=@protocol.pdf -F output=markdown localhost:5003/v1/parse
```

## API

| Method and path | Purpose |
| --- | --- |
| `GET /health` | Liveness: `200` while the process is serving. |
| `GET /ready` | Readiness: `200` once a worker has completed a start-up parse and while an admission slot is free, otherwise `503` with `reason` (`warming_up`, `queue_full`). Uploads in progress hold slots too. |
| `GET /metrics` | JSON counters: accepted, admitted (requests holding a slot), rejected_busy, queued, active, peaks, complete/partial/failed, deadline_exceeded, worker_failures, worker_starts, worker_pids. |
| `POST /v1/parse` | Parse one document. |

### `POST /v1/parse`

The document goes in either as:

- multipart field `file`, where the part's filename is kept for format detection; or
- a raw body, where the format comes from the `filename` parameter, `Content-Disposition`, `Content-Type` (`application/pdf`, DOCX/XLSX/PPTX types, `text/markdown`, `text/csv`, `text/plain`) or the content signature.

Parameters can be query parameters or multipart text fields. Unknown parameters are rejected with `400`.

| Parameter | Default | Meaning |
| --- | --- | --- |
| `output` | `json` | `json` (ParseResult) or `markdown` (`text/markdown` body). |
| `filename` | from upload | Name used for format detection with raw bodies, or for a multipart `file` part that has no filename of its own (the part's own filename always wins). |
| `input_format` | detected | Force an input format, e.g. `pdf`, `docx`. |
| `images` | `true` | Include embedded images (base64) in `document.assets`, as the CLI does by default. `false` keeps responses small. |
| `strict` | `false` | Fail (`422 incomplete`) instead of returning a partial result, judged for the requested `output`: JSON fails on parser-reported loss, Markdown also on loss from flattening (such as merged cells), as `bulkparse parse --strict --to <output>` does. |
| `pdf_normalize_unicode` | `true` | As the CLI option of the same name. |
| `max_pages` | 2000 | Lower the page limit for this request. Page ranges are not supported. |
| `deadline_ms` | server deadline | Shorter deadline for this request; it cannot exceed the server's. The query value bounds the upload; a multipart field can only shorten the deadline further. |

The `200` response is the `ParseResult` JSON: `pdf_inspection`, `document` (blocks with `source.page` and, for PDF running headers/footers, `furniture`), `status`, `diagnostics`, `coverage` and `parser_version`. Two more parts are added:

```json
"server": {
  "name": "bulkparse-server", "version": "0.1.4", "git_sha": "52ac6e2f480e",
  "request_id": "1a21f45aae7-2", "elapsed_ms": 148.3, "queue_ms": 0.02, "parse_ms": 145.6
}
```

`status: "partial"` is normal for PDFs. BulkParse reports formatting limitations it cannot rule out, and the response is still `200`. Every response, including errors, carries the `X-BulkParse-Version: <version>+<git sha>` and `X-Request-Id` headers. Parse responses also carry `X-BulkParse-Status`: `complete` or `partial` for the representation returned, `failed` on a parse error. A caller-supplied `X-Request-Id` (up to 64 characters from `[A-Za-z0-9-_.:]`) is echoed back.

Errors return `{"code": "...", "message": "...", "server": {...}}`:

| HTTP | `code` | When |
| --- | --- | --- |
| 400 | `bad_request` | Unknown or invalid parameter, missing `file`, empty body or empty `file` |
| 413 | `too_large` | Upload over `BULKPARSE_MAX_UPLOAD_BYTES` |
| 415 | `unsupported_format` | Format not supported or not detectable |
| 422 | `malformed`, `encrypted`, `incomplete`, `resource_limit` | Document cannot be parsed within its limits |
| 503 | `queue_full` (with `Retry-After`), `shutting_down` | All workers busy and queue full; server stopping |
| 408 | `upload_timeout` | The upload did not finish within the request deadline |
| 504 | `deadline_exceeded` | Upload, queue and parse time passed the deadline; the worker is stopped and replaced |
| 500 | `worker_failed`, `internal` | A worker crashed (it is replaced automatically) or an unexpected server error |

## Configuration

| Variable | Default | Meaning |
| --- | --- | --- |
| `BULKPARSE_HOST` | `0.0.0.0` | Bind address |
| `BULKPARSE_PORT` | `5003` | Bind port |
| `BULKPARSE_WORKERS` | available CPUs (cgroup-aware) | Parser worker processes, at most 256 |
| `BULKPARSE_QUEUE` | `16` | Waiting requests beyond the active ones; more get `503` |
| `BULKPARSE_DEADLINE_SECS` | `120` | Per-request deadline covering upload, queue and parse time |
| `BULKPARSE_MAX_UPLOAD_BYTES` | `52428800` (50 MiB) | Maximum document size |
| `BULKPARSE_MAX_RESPONSE_BYTES` | `268435456` (256 MiB) | Maximum serialized result from a worker |
| `BULKPARSE_MAX_JOBS_PER_WORKER` | `500` | Recycle a worker process after this many jobs |
| `BULKPARSE_RETRY_AFTER_SECS` | `5` | `Retry-After` on `503` |
| `BULKPARSE_WRITE_TIMEOUT_SECS` | `30` | Close a connection whose response write makes no progress for this long |
| `BULKPARSE_DRAIN_SECS` | deadline + 10 | After SIGTERM, how long in-flight requests may finish before the workers stop and the server exits |
| `BULKPARSE_TMPDIR` | system temp (`/tmp` in the image) | Upload spool. Needs about (workers + queue) × max upload of free space. Workers stage replies over 64 KiB in their own temporary directory (`TMPDIR`), up to workers × max response; on a shared volume plan for both |
| `BULKPARSE_WORKER_PATH` | this binary | Use a separately built `bulkparse-worker` instead |

At most `workers + queue` requests are admitted at once, from the start of the upload until the response has been sent. Further requests get `503` immediately, before their upload is read. A request keeps its slot while it is cancelled and cleaned up, and its response keeps it until the connection has written or dropped the last byte. A client that stops reading its response is disconnected after `BULKPARSE_WRITE_TIMEOUT_SECS`, which releases its slot. Memory therefore scales with workers + queue, not with the number of clients: each worker process holds its document while parsing, and each admitted request can hold one decoded result and its encoded response (up to `BULKPARSE_MAX_RESPONSE_BYTES` each) while it is answered.

## Logs

One JSON object per line on stdout. Each request logs `ts`, `level`, `event: "parse"`, `request_id`, `filename`, `bytes`, `pages`, `http_status`, `status`, `error_code` and `elapsed_ms`. Start-up logs the configuration (`event: "listening"`) and readiness. Document text is never logged.

## Kubernetes notes

- Probes: liveness `GET /health`, readiness `GET /ready`.
- On `SIGTERM` the server fails readiness, stops accepting connections and lets in-flight requests finish for at most `BULKPARSE_DRAIN_SECS`. It then closes the connections still open, stops the workers and exits, which takes up to about 10 more seconds. Set `terminationGracePeriodSeconds` to at least `BULKPARSE_DRAIN_SECS` + 15.
- The image runs as UID 65532 with no shell. With `readOnlyRootFilesystem: true`, mount an `emptyDir` at `/tmp`, sized to (workers + queue) × max upload + workers × max response (uploads and the workers' staged replies share it).
- Workers default to the CPU limit, so a `2` CPU limit gives 2 parallel parses.

## Scope and limits

- **OCR is not available in this server.** Enabling it later is more than a build flag. The worker would need to construct the native OCR provider (`bulkparse-ocr-native`, as the CLI's `ocr` feature does) and pass it to the parser, and the image would need the ONNX Runtime library and model files. Both clinical PDFs have native text.
- **No authentication or TLS.** Run it inside the cluster network, behind your ingress or mesh policy.
- **Page ranges are not supported** by the parser. Use `max_pages` to bound the work.
