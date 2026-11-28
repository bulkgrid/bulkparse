//! Trusted local child process; never expose this protocol directly to a network.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(error) = bulkparse_pool::worker::run(&args) {
        eprintln!("bulkparse-worker: {error}");
        std::process::exit(1);
    }
}
