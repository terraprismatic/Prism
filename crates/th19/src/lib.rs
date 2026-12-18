//! Touhou 19 v1.10c frame layout and diagnostics.

#[cfg(feature = "simulation")]
pub mod bridge;
pub mod input;
pub mod layout;
pub mod movement;
pub mod observe;
#[cfg(feature = "simulation")]
pub mod simulation;
pub mod stage;
pub mod versus;

mod checkpoint;

#[cfg(all(feature = "offline-lab", any(test, all(windows, target_arch = "x86"))))]
mod netlab;

#[cfg(all(windows, target_arch = "x86"))]
mod native;

#[cfg(all(windows, target_arch = "x86"))]
mod probe {
    use std::ffi::c_void;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Instant;

    use serde_json::json;

    pub(crate) static REPORT: OnceLock<PathBuf> = OnceLock::new();
    static INPUT_COUNT: AtomicU32 = AtomicU32::new(0);
    static FIRST_INPUT: OnceLock<Instant> = OnceLock::new();

    pub(crate) fn report(event: serde_json::Value) {
        let Some(path) = REPORT.get() else { return };
        // The network lab emits a record every frame. Serialize into memory
        // before appending so JSON formatting cannot issue a file write for
        // each field. Keep completed lines readable even on abnormal exit.
        let mut line = Vec::with_capacity(2048);
        if serde_json::to_writer(&mut line, &event).is_err() {
            return;
        }
        line.push(b'\n');
        #[cfg(feature = "offline-lab")]
        if crate::native::network_lab() && event["event"] != "offline_lab_loaded" {
            static LOG: OnceLock<std::fs::File> = OnceLock::new();
            if LOG.get().is_none()
                && let Ok(file) = OpenOptions::new().create(true).append(true).open(path)
            {
                let _ = LOG.set(file);
            }
            if let Some(mut file) = LOG.get() {
                let _ = file.write_all(&line);
                return;
            }
        }
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = file.write_all(&line);
        }
    }

    // The 32-bit thcrap plugin ABI uses stdcall for this initialization export.
    #[unsafe(no_mangle)]
    pub extern "system" fn thcrap_plugin_init() -> i32 {
        let Some(path) = std::env::var_os("PRISM_TH19_PROBE_REPORT") else {
            return 1;
        };
        if !PathBuf::from(&path).is_absolute() {
            return 1;
        }
        let _ = REPORT.set(PathBuf::from(path));
        if !crate::native::initialize() {
            report(json!({ "event": "unsupported_native_layout" }));
            return 1;
        }
        report(json!({ "event": "plugin_loaded", "pid": std::process::id() }));
        0
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn prism_mod_post_init(_parameter: *mut c_void) {
        report(json!({ "event": "patches_loaded" }));
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn BP_prism_versus_setup(
        _registers: *mut c_void,
        _breakpoint: *mut c_void,
    ) -> usize {
        crate::native::configure_versus();
        1
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn BP_prism_input_tick(
        _registers: *mut c_void,
        _breakpoint: *mut c_void,
    ) -> usize {
        crate::native::observe_input();
        let frame = INPUT_COUNT.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        if frame == 1 || frame == 60 || frame == 600 {
            let elapsed = FIRST_INPUT.get_or_init(Instant::now).elapsed().as_millis();
            report(json!({ "event": "input_poll", "count": frame, "elapsed_ms": elapsed }));
        }
        // Tell thcrap to execute the relocated original instructions.
        1
    }
}
