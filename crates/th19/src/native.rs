//! Native update/draw call wrappers for the standalone v1.10c probe.

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use serde_json::{Map, Value, json};

use crate::layout;
use crate::observe::{GameMemory, Round, capture, match_task, update_tasks};
use crate::probe::report;

const MAX_FRAME_REPORTS: u32 = 120;
static CALLS: OnceLock<NativeCalls> = OnceLock::new();
static DRAWS: AtomicU32 = AtomicU32::new(0);
static SAMPLES: AtomicU32 = AtomicU32::new(0);

type Update = unsafe extern "thiscall" fn(*mut c_void) -> i32;
type Draw = unsafe extern "C" fn() -> i32;
type Allocate = unsafe extern "C" fn(usize) -> *mut c_void;
type Free = unsafe extern "C" fn(*mut c_void);

struct NativeCalls {
    base: usize,
    update: Update,
    draw: Draw,
    allocate: Allocate,
    free: Free,
}

#[derive(Clone, Copy, Default)]
struct Activity {
    allocations: usize,
    allocated_bytes: usize,
    frees: usize,
    input_polls: usize,
    draws: usize,
}

thread_local! {
    static ACTIVITY: Cell<Option<Activity>> = const { Cell::new(None) };
}

fn count(update: impl FnOnce(&mut Activity)) {
    ACTIVITY.with(|slot| {
        if let Some(mut activity) = slot.get() {
            update(&mut activity);
            slot.set(Some(activity));
        }
    });
}

pub(crate) fn observe_input() {
    count(|activity| activity.input_polls += 1);
}

pub(crate) fn initialize() -> bool {
    // SAFETY: Null asks for the current executable's mapped base.
    let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
    if base == 0 {
        return false;
    }
    for site in layout::CALLS {
        let mut bytes = [0; 6];
        let prefix = &mut bytes[..site.target_prefix.len()];
        if !LocalMemory.read(base + site.target, prefix) || prefix != site.target_prefix {
            return false;
        }
    }
    // SAFETY: The launcher verifies the standalone executable hash and the
    // call instructions. Each mapped callee's prologue was checked above.
    let native = unsafe {
        NativeCalls {
            base,
            update: std::mem::transmute::<usize, Update>(base + layout::UPDATE.target),
            draw: std::mem::transmute::<usize, Draw>(base + layout::DRAW.target),
            allocate: std::mem::transmute::<usize, Allocate>(base + layout::ALLOCATE.target),
            free: std::mem::transmute::<usize, Free>(base + layout::FREE.target),
        }
    };
    CALLS.set(native).is_ok()
}

struct LocalMemory;

impl GameMemory for LocalMemory {
    fn read(&self, address: usize, bytes: &mut [u8]) -> bool {
        let mut read = 0;
        // SAFETY: The destination is the slice. Windows validates the source
        // for each read within the current process.
        unsafe {
            ReadProcessMemory(
                GetCurrentProcess(),
                address as *const c_void,
                bytes.as_mut_ptr().cast(),
                bytes.len(),
                &mut read,
            ) != 0
                && read == bytes.len()
        }
    }
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn GetCurrentProcess() -> *mut c_void;
    fn ReadProcessMemory(
        process: *mut c_void,
        address: *const c_void,
        buffer: *mut c_void,
        size: usize,
        read: *mut usize,
    ) -> i32;
}

#[unsafe(no_mangle)]
pub unsafe extern "thiscall" fn prism_run_update(app: *mut c_void) -> i32 {
    let Some(native) = CALLS.get() else { return 0 };
    // SAFETY: The wrapper replaces that call site and receives its ECX.
    observe_update(native.base, app as usize, || unsafe {
        (native.update)(app)
    })
}

fn observe_update(base: usize, app: usize, step: impl FnOnce() -> i32) -> i32 {
    if SAMPLES.load(Ordering::Relaxed) >= MAX_FRAME_REPORTS {
        return step();
    }
    let Some(pre_round) = Round::human_versus(&LocalMemory, base) else {
        return step();
    };
    let Some(tasks) = update_tasks(&LocalMemory, app) else {
        return step();
    };
    let Some(task) = match_task(&tasks, base) else {
        return step();
    };
    let Some(before) = capture(&LocalMemory, base, pre_round, task) else {
        return step();
    };
    let armed = ACTIVITY.with(|slot| {
        if slot.get().is_some() {
            return false;
        }
        slot.set(Some(Activity::default()));
        true
    });
    if !armed {
        return step();
    }
    let started = Instant::now();
    let result = step();
    let micros = started.elapsed().as_micros() as u64;
    let activity = ACTIVITY.with(|slot| slot.take()).unwrap_or_default();
    let sample = SAMPLES.fetch_add(1, Ordering::Relaxed) + 1;
    if sample == 1 {
        let callbacks: Vec<_> = tasks.into_iter().map(|(priority, callback, _)| {
            json!({ "priority": priority, "rva": callback.checked_sub(base).filter(|rva| *rva < 0x180000) })
        }).collect();
        report(json!({ "event": "update_tasks", "callbacks": callbacks }));
    }
    let post_round = Round::human_versus(&LocalMemory, base);
    let Some(post_round) = post_round.filter(|round| {
        result > 0
            && round.address == pre_round.address
            && round.frame == pre_round.frame.wrapping_add(1)
    }) else {
        report(
            json!({ "event": "versus_boundary", "sample": sample, "before": pre_round.frame, "after": post_round.map(|round| round.frame), "native_result": result }),
        );
        return result;
    };
    let new_task = update_tasks(&LocalMemory, app).and_then(|tasks| match_task(&tasks, base));
    let after = new_task.and_then(|task| capture(&LocalMemory, base, post_round, task));
    let Some(after) = after else {
        report(
            json!({ "event": "checkpoint_unavailable", "sample": sample, "frame": pre_round.frame }),
        );
        return result;
    };
    let Ok(delta) = after.changed_from(&before) else {
        report(
            json!({ "event": "checkpoint_layout_changed", "sample": sample, "frame": pre_round.frame }),
        );
        return result;
    };
    let mut shadow = after.clone();
    let verified = delta.undo(&mut shadow).is_ok()
        && shadow == before
        && delta.redo(&mut shadow).is_ok()
        && shadow == after;
    let changed: Map<String, Value> = delta
        .changed_bytes()
        .into_iter()
        .map(|(name, count)| (name.to_owned(), json!(count)))
        .collect();
    report(json!({
        "event": "versus_update", "sample": sample, "before": pre_round.frame, "after": post_round.frame,
        "inputs": post_round.inputs, "native_result": result, "update_us": micros,
        "input_replay_matches": after.poll().map(|poll| poll.first_difference().is_none()),
        "input_polls": activity.input_polls, "draws_inside_update": activity.draws, "draws_total": DRAWS.load(Ordering::Relaxed),
        "allocations_in_game_allocator": activity.allocations, "allocated_bytes": activity.allocated_bytes,
        "frees_in_game_allocator": activity.frees, "changed_bytes": changed, "shadow_round_trip": verified,
    }));
    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn prism_run_draw() -> i32 {
    let Some(native) = CALLS.get() else { return 0 };
    DRAWS.fetch_add(1, Ordering::Relaxed);
    count(|activity| activity.draws += 1);
    // SAFETY: The original cdecl call has no arguments.
    unsafe { (native.draw)() }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn prism_allocate(size: usize) -> *mut c_void {
    let Some(native) = CALLS.get() else {
        return std::ptr::null_mut();
    };
    // SAFETY: This forwards the original allocation call's size argument.
    let address = unsafe { (native.allocate)(size) };
    if !address.is_null() {
        count(|activity| {
            activity.allocations += 1;
            activity.allocated_bytes = activity.allocated_bytes.saturating_add(size);
        });
    }
    address
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn prism_free(address: *mut c_void) {
    let Some(native) = CALLS.get() else { return };
    if !address.is_null() {
        count(|activity| activity.frees += 1)
    }
    // SAFETY: This forwards the original caller's pointer to its normal free.
    unsafe { (native.free)(address) }
}
