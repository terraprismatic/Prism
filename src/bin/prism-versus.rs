//! Private Steam v1.10c trial, packaged separately from the preview.
#[cfg(windows)]
#[path = "versus/windows.rs"]
mod app;

#[cfg(windows)]
#[tokio::main(worker_threads = 4)]
async fn main() -> std::process::ExitCode {
    let result = app::run().await;
    if let Err(e) = &result {
        eprintln!("\nTrial stopped. {e}");
    }
    if std::env::args_os().len() == 1 {
        let _ = app::prompt("Press Enter to close");
    }
    if result.is_ok() {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The private Steam trial requires Windows.");
}
