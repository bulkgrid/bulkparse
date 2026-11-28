//! `bulkparse-server`: HTTP service. `bulkparse-server worker ...` runs the
//! private parser worker that the server starts as child processes.
use bulkparse_server::{build_id, log, serve, Config};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("worker") => {
            if let Err(error) = bulkparse_pool::worker::run(&args[1..]) {
                eprintln!("bulkparse-server worker: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some("--version" | "-V") => {
            println!("bulkparse-server {}", build_id());
            return;
        }
        Some("--help" | "-h") => {
            println!(
                "bulkparse-server {}\n\nHTTP service for BulkParse. Configure with BULKPARSE_* \
                 environment variables; see crates/bulkparse-server/README.md.",
                build_id()
            );
            return;
        }
        Some(other) => {
            eprintln!("unknown argument {other:?}; try --help");
            std::process::exit(2);
        }
        None => {}
    }
    let config = match Config::from_env() {
        Ok(config) => config,
        Err(error) => {
            log(&serde_json::json!({"event": "config_error", "level": "error", "error": error}));
            std::process::exit(2);
        }
    };
    // The HTTP side only moves bytes and waits; parsing happens in workers.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(config.workers.clamp(2, 4))
        .max_blocking_threads(config.workers + config.queue + 8)
        .enable_all()
        .build()
        .expect("tokio runtime");
    let result = runtime.block_on(serve(config));
    // Connections still open after the drain budget are dropped with the
    // runtime; do not wait on them.
    runtime.shutdown_timeout(std::time::Duration::from_secs(5));
    if let Err(error) = result {
        log(&serde_json::json!({"event": "fatal", "level": "error", "error": error.to_string()}));
        std::process::exit(1);
    }
}
