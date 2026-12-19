//! Private v1.10c trial, packaged separately from the preview.
#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(windows)]
#[path = "versus/windows.rs"]
mod app;

#[cfg(windows)]
#[tokio::main(worker_threads = 4)]
async fn main() -> std::process::ExitCode {
    let result = app::run().await;
    if let Err(e) = &result {
        eprintln!("\nTrial stopped. {e}");
        if std::env::args_os().len() == 1 {
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title("Prism Versus could not start")
                .set_description(e.to_string())
                .show();
        }
    }
    if result.is_ok() {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The private trial requires Windows.");
}
