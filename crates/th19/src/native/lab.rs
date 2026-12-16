//! Local Human vs Human test module for the th19loader ABI.
//! Never included in the distributed DLL. Only the v1.10c Steam executable
//! and the specific original call instructions below are supported.
use super::*;
use std::sync::atomic::AtomicBool;

const STEAM: [u8; 28] = [
    0xa2, 0xbb, 0xb4, 0xff, 0x6c, 0x7e, 0xe5, 0xbd, 0x11, 0x26, 0xb5, 0x36, 0x41, 0x67, 0x62, 0xf2,
    0xbe, 0xa3, 0xb8, 0x3e, 0xbf, 0x35, 0x1f, 0x24, 0xcb, 0x66, 0xaf, 0x64,
];
pub(super) static SPAWNS: AtomicBool = AtomicBool::new(false);
pub(super) static BULLETS: AtomicBool = AtomicBool::new(false);
pub(super) static REPLAY: AtomicBool = AtomicBool::new(false);
static VERIFIED: AtomicBool = AtomicBool::new(false);

#[unsafe(no_mangle)]
unsafe extern "C" fn CheckVersion(hash: *const u8, len: usize) -> bool {
    // SAFETY: th19loader passes the executable's SHA3-224 digest.
    let ok = len == STEAM.len()
        && !hash.is_null()
        && unsafe { std::slice::from_raw_parts(hash, len) } == STEAM;
    VERIFIED.store(ok, Ordering::Release);
    ok
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualProtect(address: *mut c_void, len: usize, protection: u32, old: *mut u32) -> i32;
    fn FlushInstructionCache(process: *mut c_void, address: *const c_void, len: usize) -> i32;
}

#[unsafe(no_mangle)]
extern "C" fn Initialize(_graphics: *mut c_void) -> bool {
    if !VERIFIED.swap(false, Ordering::AcqRel) {
        return false;
    }
    let Ok(folder) = std::env::current_dir() else {
        return false;
    };
    let Ok(mode) = std::fs::read_to_string(folder.join("modules/prism-lab.txt")) else {
        return false;
    };
    match mode.trim() {
        "offline-versus" => (),
        "offline-replay" => REPLAY.store(true, Ordering::Release),
        "offline-spawns" => {
            SPAWNS.store(true, Ordering::Release);
            REPLAY.store(true, Ordering::Release);
        }
        "offline-projectiles" => {
            BULLETS.store(true, Ordering::Release);
            REPLAY.store(true, Ordering::Release);
        }
        _ => return false,
    }
    if CALLS.get().is_some() {
        return true;
    }
    let _ = crate::probe::REPORT.set(folder.join("modules/prism-lab.jsonl"));
    if !initialize() {
        return false;
    }
    let Some(native) = CALLS.get() else {
        return false;
    };
    let mut sites = vec![
        (layout::UPDATE, prism_run_update as *const ()),
        (layout::DRAW, prism_run_draw as *const ()),
        (layout::ALLOCATE, prism_allocate as *const ()),
        (layout::FREE, prism_free as *const ()),
    ];
    // The presentation modes have separate frame loops. All four pass
    // the same application object in ECX and use the same task dispatcher.
    for (update, draw) in [(0xb5d90, 0xb5e32), (0xb60d9, 0xb6189), (0xb6547, 0xb65e5)] {
        for (mut site, rva, callback) in [
            (layout::UPDATE, update, prism_run_update as *const ()),
            (layout::DRAW, draw, prism_run_draw as *const ()),
        ] {
            site.rva = rva;
            site.instruction[1..].copy_from_slice(&((site.target - rva - 5) as u32).to_le_bytes());
            sites.push((site, callback));
        }
    }
    for &(site, _) in &sites {
        let mut bytes = [0; 5];
        if !LocalMemory.read(native.base + site.rva, &mut bytes) || bytes != site.instruction {
            report(json!({"event":"unsupported_call","site":site.name}));
            return false;
        }
    }
    TRACKED.get_or_init(|| Mutex::new(Allocations::default()));
    // Only change the destination of these existing game calls during
    // single-threaded startup. The original ABI and instruction size stay fixed.
    // Never let the loader unload a partially installed module.
    for (site, callback) in sites {
        let call = native.base + site.rva;
        let dest = (call + 1) as *mut c_void;
        let mut saved = 0;
        let mut unused = 0;
        // SAFETY: Verified executable and instruction above. Startup precedes
        // the frame loop. Each displacement fits entirely within one code page.
        unsafe {
            if VirtualProtect(dest, 4, 0x40, &mut saved) == 0 {
                std::process::abort();
            }
            dest.cast::<usize>()
                .write_unaligned((callback as usize).wrapping_sub(call + 5));
            if VirtualProtect(dest, 4, saved, &mut unused) == 0
                || FlushInstructionCache(GetCurrentProcess(), dest, 4) == 0
            {
                std::process::abort();
            }
        }
    }
    report(json!({"event":"offline_lab_loaded","pid":std::process::id()}));
    true
}
