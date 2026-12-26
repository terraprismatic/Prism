//! Native update/draw call wrappers for the standalone v1.10c probe.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use serde_json::{Map, Value, json};

use crate::layout;
use crate::versus::{self, Rules};

static MATCH_RULES: OnceLock<Rules> = OnceLock::new();

pub(crate) fn configure_versus() {
    let (Some(native), Some(rules)) = (CALLS.get(), MATCH_RULES.get()) else {
        return;
    };
    let base = native.base;
    let read = |offset| crate::observe::word(&LocalMemory, base + offset);
    if read(layout::MODE) != Some(2) || read(layout::MATCHUP) != Some(0) {
        return;
    }
    let Some(words) = rules.encode() else { return };
    if !versus::roster_enabled(&LocalMemory, base) {
        report(json!({"event":"versus_setup_failed","reason":"incomplete roster override"}));
        return;
    }
    for (offset, value) in versus::RULE_WORDS.into_iter().zip(words) {
        // SAFETY: The standalone v1.10c setup breakpoint runs on the menu
        // thread immediately after copying these aligned active globals.
        // Offsets are fixed here. Menu preferences and score data are separate.
        unsafe { ((base + offset) as *mut u32).write_volatile(value) };
    }
    report(json!({"event":"versus_setup","rules":rules,
        "verified":Rules::read(&LocalMemory,base).as_ref()==Some(rules)}));
}
use crate::observe::{GameMemory, Round, capture, match_task, update_tasks};
use crate::probe::report;
use crate::stage::{
    History,
    trial::{self, Allocations},
};

#[cfg(feature = "offline-lab")]
pub(crate) mod hud;
#[cfg(feature = "offline-lab")]
mod lab;

#[cfg(feature = "offline-lab")]
thread_local! {
    pub(crate) static WORLD_2_FACTORY: Cell<bool> = const { Cell::new(false) };
    pub(crate) static WORLD_2_FREE: Cell<usize> = const { Cell::new(0) };
}

#[cfg(feature = "trial-replay")]
pub(crate) fn tracing_damage() -> bool {
    lab::damage_trace::ENABLED.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(feature = "trial-replay")]
pub(crate) fn tracing_storage() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    tracing_damage()
        && *ENABLED.get_or_init(|| {
            std::env::var_os("PRISM_STORAGE_TRACE").as_deref() == Some(std::ffi::OsStr::new("1"))
        })
}

#[cfg(feature = "enemy-arena")]
thread_local! {static ENEMY_FACTORY_ACTIVE: Cell<bool> = const { Cell::new(false) };}

#[cfg(feature = "enemy-arena")]
pub(crate) fn creating_enemy() -> bool {
    ENEMY_FACTORY_ACTIVE.get()
}

#[cfg(feature = "enemy-arena")]
fn release_enemy_now(addr: usize, live: &mut Allocations, bulk: bool) -> bool {
    crate::stage::replay::retire::release_enemy_now(addr, live, bulk).unwrap_or_else(|reason| {
        report(json!({"event":"replay_end","result":{"Err":reason}}));
        std::process::exit(1);
    })
}

#[cfg(feature = "trial-replay")]
pub(crate) fn creating_damage() -> bool {
    lab::damage_trace::CREATING.get()
}

#[cfg(feature = "offline-lab")]
pub(crate) fn lab_base() -> usize {
    CALLS.get().expect("initialized lab").base
}

#[cfg(feature = "offline-lab")]
pub(crate) fn network_lab() -> bool {
    lab::MODE.get().is_some_and(|m| m.network().is_some())
}

#[cfg(feature = "offline-lab")]
pub(crate) fn trial_bridge() -> bool {
    lab::MODE
        .get()
        .and_then(|mode| mode.network())
        .is_some_and(|s| s.bridge.is_some())
}

#[cfg(feature = "offline-lab")]
pub(crate) fn duel_recording() -> bool {
    lab::MODE
        .get()
        .and_then(|mode| mode.network())
        .is_some_and(|s| s.records_duel())
}

#[cfg(feature = "offline-lab")]
fn track_births() -> bool {
    use crate::stage::replay::Mode;
    lab::MODE
        .get()
        .is_some_and(|mode| !matches!(mode, Mode::Stable | Mode::Order))
}

const MAX_FRAME_REPORTS: u32 = 120;
static CALLS: OnceLock<NativeCalls> = OnceLock::new();
static DRAWS: AtomicU32 = AtomicU32::new(0);
#[cfg(feature = "offline-lab")]
pub(crate) fn draw_count() -> u32 {
    DRAWS.load(Ordering::Relaxed)
}

// On a rejected enemy allocation, log just the game's call sites, relative
// to its image. No stack data or process-specific addresses enter the log.
#[cfg(feature = "offline-lab")]
pub(crate) fn spawn_trace() -> Vec<String> {
    game_callers().map(|rva| format!("{rva:x}")).collect()
}

#[cfg(feature = "offline-lab")]
fn game_callers() -> impl Iterator<Item = usize> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn RtlCaptureStackBackTrace(
            skip: u32,
            count: u32,
            frames: *mut usize,
            hash: *mut u32,
        ) -> u16;
    }
    let native = CALLS.get();
    let mut frames = [0; 24];
    // SAFETY: The buffer holds exactly the requested number of pointers.
    let count = unsafe {
        RtlCaptureStackBackTrace(
            0,
            frames.len() as u32,
            frames.as_mut_ptr(),
            std::ptr::null_mut(),
        )
    };
    frames
        .into_iter()
        .take(count as usize)
        .filter_map(move |address| address.checked_sub(native?.base))
        .filter(|rva| (0x1000..0x180000).contains(rva))
}
static SAMPLES: AtomicU32 = AtomicU32::new(0);
static TRACKED: OnceLock<Mutex<Allocations>> = OnceLock::new();

#[derive(Default)]
struct Trial {
    history: History,
    generations: VecDeque<u64>,
    finished: bool,
}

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
    static TRIAL:RefCell<Trial> = RefCell::new(Trial::default());
}

fn try_restore(base: usize, round: Option<Round>, sample: u32) {
    let Some(registry) = TRACKED.get() else {
        return;
    };
    TRIAL.with(|slot| {
        let Ok(mut state) = slot.try_borrow_mut() else {
            return;
        };
        if state.finished {
            return;
        }
        let Some(round) = round else {
            state.history.clear();
            state.generations.clear();
            return;
        };
        let result = (|| {
            let generation = registry
                .lock()
                .map_err(|_| "registry unavailable")?
                .sequence();
            state.history.capture(&LocalMemory, base, round)?;
            state.generations.push_back(generation);
            if state.generations.len() > 9 {
                state.generations.pop_front();
            }
            let first = state.history.checkpoint(8)?;
            let allocations = registry.lock().map_err(|_| "registry unavailable")?;
            // SAFETY: Opt-in standalone offline probe at the start of the
            // game's serial update, before any player or enemy task runs.
            // Hooked frees cannot proceed until we release this lock.
            let frames: Vec<_> = (0..=8)
                .rev()
                .map(|n| state.history.checkpoint(n))
                .collect::<Result<_, _>>()?;
            let outcome =
                unsafe { trial::round_trip(&frames, &allocations, state.generations[0]) }?;
            Ok::<_, &'static str>((first.frame(), outcome))
        })();
        match result {
            Ok((earlier, stats)) => {
                state.finished = true;
                state.history = History::default();
                report(
                    json!({"event":"native_stage_round_trip","from":round.frame,"to":earlier,
                    "allocations":stats.allocations,"pages":stats.pages,"bytes":stats.bytes}),
                );
            }
            Err(reason) if sample.is_multiple_of(30) => {
                report(json!({"event":"native_stage_skipped","sample":sample,"reason":reason}));
            }
            _ => {}
        }
    });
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
    if let Ok(config) = std::env::var("PRISM_MATCH_RULES") {
        let Ok(rules) = serde_json::from_str::<Rules>(&config) else {
            return false;
        };
        if rules.encode().is_none() || MATCH_RULES.set(rules).is_err() {
            return false;
        }
    }
    if std::env::var_os("PRISM_STAGE_TRIAL").as_deref() == Some(std::ffi::OsStr::new("1")) {
        TRACKED.get_or_init(|| Mutex::new(Allocations::default()));
    }
    CALLS.set(native).is_ok()
}

pub(crate) struct LocalMemory;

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
    #[cfg(feature = "enemy-arena")]
    lab::round_trace::before_update();
    // SAFETY: The wrapper replaces that call site and receives its ECX.
    let result = observe_update(native.base, app as usize, || unsafe {
        (native.update)(app)
    });
    #[cfg(feature = "trial-replay")]
    lab::round_trace::sample(native.base, "after_update");
    result
}

fn observe_update(base: usize, app: usize, step: impl FnOnce() -> i32) -> i32 {
    #[cfg(feature = "offline-lab")]
    if lab::CPU.load(Ordering::Relaxed) {
        lab::cpu_update(base);
        return step();
    }
    #[cfg(feature = "offline-lab")]
    if let Some(&mode) = lab::MODE.get() {
        if let Some(registry) = TRACKED.get() {
            crate::stage::replay::observe(&LocalMemory, base, registry, mode);
        }
        return step();
    }
    if SAMPLES.load(Ordering::Relaxed) >= MAX_FRAME_REPORTS {
        return step();
    }
    #[cfg(feature = "offline-lab")]
    {
        static FIRST: std::sync::Once = std::sync::Once::new();
        FIRST.call_once(||report(json!({"event":"update_started","app_matches":crate::observe::word(&LocalMemory,base+layout::APP_ROOT)==Some(app as u32)})));
    }
    let pre_round = Round::human_versus(&LocalMemory, base);
    if ACTIVITY.with(|a| a.get().is_none()) {
        try_restore(base, pre_round, SAMPLES.load(Ordering::Relaxed) + 1);
    }
    let Some(pre_round) = pre_round else {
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
    #[cfg(feature = "offline-lab")]
    if sample == 1
        && let Some(registry) = TRACKED.get()
        && let Ok(registry) = registry.lock()
    {
        let owners: Vec<_> = tasks
            .iter()
            .map(|&(priority, callback, argument)| {
                json!([
                    priority,
                    callback.wrapping_sub(base),
                    registry.size(argument)
                ])
            })
            .collect();
        report(json!({"event":"owners","tasks":owners,"summary":registry.summary()}));
    }
    if sample == 1 {
        let actual = Rules::read(&LocalMemory, base);
        let full = versus::roster_enabled(&LocalMemory, base);
        report(
            json!({"event":"active_versus_rules","rules":actual,"roster_override":full,
            "matches_requested":MATCH_RULES.get().map(|r| full && actual.as_ref()==Some(r))}),
        );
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
    #[cfg(feature = "trial-replay")]
    lab::round_trace::sample(native.base, "before_draw");
    #[cfg(feature = "offline-lab")]
    if lab::MODE.get() == Some(&crate::stage::replay::Mode::Angles) {
        crate::stage::replay::before_draw(&LocalMemory, native.base);
    }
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
    #[cfg(feature = "offline-lab")]
    if network_lab()
        && crate::stage::watch::supported(size)
        && !(duel_recording() && size == crate::stage::watch::ANIMATION_LEN)
        && let Some(registry) = TRACKED.get()
        && let Ok(mut live) = registry.lock()
        && let Some(ptr) = live.allocate_pool(size)
    {
        return ptr.cast();
    }
    #[cfg(feature = "offline-lab")]
    if track_births()
        && !crate::stage::replay::spawns::effect_size(size)
        && let Some(registry) = TRACKED.get()
        && let Some(address) = crate::stage::replay::spawns::take(size, registry, false)
    {
        return address.cast();
    }
    #[cfg(feature = "enemy-arena")]
    if size == crate::stage::ENEMY_LEN && creating_enemy() {
        let mut live = TRACKED.get().unwrap().lock().unwrap();
        if let Some(ptr) = live.allocate_enemy() {
            #[cfg(feature = "trial-replay")]
            if tracing_storage() {
                report(
                    json!({"event":"storage_enemy_allocate","serial":live.sequence(),
                    "factory":true,"capacity":live.enemy.capacity(),"slot":live.enemy.index(ptr.addr())}),
                );
            }
            if track_births() {
                // SAFETY: the registry owns the slot and no constructor has run.
                unsafe { crate::stage::replay::spawns::record_zeroed_enemy(ptr, live.sequence()) };
            }
            count(|activity| {
                activity.allocations += 1;
                activity.allocated_bytes = activity.allocated_bytes.saturating_add(size);
            });
            return ptr.cast();
        }
    }
    // Consume a recorded birth first. Only fresh overflow slots enter the arena.
    #[cfg(feature = "trial-replay")]
    if size == crate::stage::damage_arena::LEN
        && creating_damage()
        && let Some(registry) = TRACKED.get()
        && let Ok(mut live) = registry.lock()
        && let Some(ptr) = live.damage.allocate()
    {
        // SAFETY: the registry owns the stable slot through deferred release.
        unsafe {
            live.register(ptr, size);
            crate::stage::replay::spawns::record(ptr, size, live.sequence(), false);
        }
        count(|activity| {
            activity.allocations += 1;
            activity.allocated_bytes = activity.allocated_bytes.saturating_add(size);
        });
        return ptr.cast();
    }
    // SAFETY: This forwards the original allocation call's size argument.
    let address = unsafe { (native.allocate)(size) };
    if !address.is_null() {
        if let Some(registry) = TRACKED.get()
            && let Ok(mut registry) = registry.lock()
        {
            #[cfg(feature = "offline-lab")]
            if lab::MODE.get().is_some_and(|m| m.repeats())
                && registry.size(address.addr()).is_none()
                && crate::stage::replay::spawns::extra(address.addr(), size)
            {
                return address;
            }
            // SAFETY: This is the original game's fresh allocation. Its free
            // passes the same registry before returning storage to the heap.
            unsafe { registry.register(address.cast(), size) };
            #[cfg(feature = "trial-replay")]
            if size == crate::stage::ENEMY_LEN && tracing_storage() {
                report(
                    json!({"event":"storage_enemy_allocate","serial":registry.sequence(),
                    "slot":null,"capacity":registry.enemy.capacity(),"factory":creating_enemy() || game_callers().any(|rva| rva == 0x10d458)}),
                );
            }
            #[cfg(feature = "offline-lab")]
            if track_births()
                && !crate::stage::replay::spawns::effect_size(size)
                && (size == crate::stage::ENEMY_LEN || lab::MODE.get().is_some_and(|m| m.is_late()))
            {
                // SAFETY: The game's allocator has just returned this buffer.
                unsafe {
                    crate::stage::replay::spawns::record(
                        address.cast(),
                        size,
                        registry.sequence(),
                        false,
                    );
                }
            }
        }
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
        if let Some(registry) = TRACKED.get() {
            // A poisoned registry can no longer identify the matching
            // allocator. Never pass a dedicated pool to the CRT.
            let Ok(mut registry) = registry.lock() else {
                std::process::abort()
            };
            #[cfg(feature = "offline-lab")]
            if registry.release_pool(address.cast()) {
                return;
            }
            #[cfg(feature = "offline-lab")]
            if lab::MODE.get().is_some_and(|mode| mode.holds_enemies()) {
                match crate::stage::replay::retire::defer(address.addr(), &registry) {
                    Ok(true) => {
                        #[cfg(feature = "trial-replay")]
                        if tracing_damage() {
                            lab::damage_trace::decision(address.addr(), &registry, true);
                        }
                        return;
                    }
                    Ok(false) => {
                        // Only single-pass network corrections construct
                        // fresh objects without replaying their old slots.
                        if lab::MODE
                            .get()
                            .and_then(|m| m.network())
                            .is_some_and(|s| !s.audit)
                        {
                            crate::stage::replay::spawns::releasing(address.addr(), &registry);
                        }
                    }
                    Err(reason) => {
                        report(json!({"event":"replay_end","result":{"Err":reason}}));
                        std::process::exit(1);
                    }
                }
            }
            #[cfg(feature = "trial-replay")]
            if tracing_damage() {
                lab::damage_trace::decision(address.addr(), &registry, false);
            }
            #[cfg(feature = "trial-replay")]
            if registry.damage.index(address.addr()).is_some() {
                let addr = address.addr();
                if let Some(serial) = registry.born(addr)
                    && registry.size(addr) == Some(crate::stage::damage_arena::LEN)
                    && !registry.is_array(addr)
                {
                    registry.damage.withhold(addr, serial);
                } else {
                    report(
                        json!({"event":"replay_end","result":{"Err":"invalid immediate damage free"}}),
                    );
                    std::process::exit(1);
                }
                registry.remove(address.cast());
                count(|activity| activity.frees += 1);
                return;
            }
            #[cfg(feature = "trial-replay")]
            if registry.size(address.addr()) == Some(crate::stage::ENEMY_LEN) && tracing_storage() {
                crate::stage::replay::retire::trace_enemy_free(
                    address.addr(),
                    &registry,
                    "immediate",
                );
            }
            #[cfg(feature = "enemy-arena")]
            if release_enemy_now(address.addr(), &mut registry, false) {
                count(|activity| activity.frees += 1);
                return;
            }
            registry.remove(address.cast());
        }
        count(|activity| activity.frees += 1)
    }
    // SAFETY: This forwards the original caller's pointer to its normal free.
    unsafe { (native.free)(address) }
}

#[cfg(feature = "trial-replay")]
pub(crate) fn damage_boundary(phase: &str, round: u8) {
    if tracing_damage()
        && let Some(registry) = TRACKED.get()
        && let Ok(live) = registry.lock()
        && live.damage.capacity() != 0
    {
        crate::stage::replay::spawns::damage_boundary(&live, phase, round);
    }
}

#[cfg(feature = "trial-replay")]
pub(crate) fn reclaim_damage(round: u8, history_dropped: bool) -> Result<(), &'static str> {
    lab::damage_trace::end_victory(round);
    if !tracing_damage()
        || std::env::var_os("PRISM_DAMAGE_RECLAIM").as_deref() != Some(std::ffi::OsStr::new("1"))
    {
        return Ok(());
    }
    let mut live = TRACKED
        .get()
        .ok_or("missing damage registry")?
        .lock()
        .map_err(|_| "damage registry unavailable")?;
    if live.damage.capacity() != 0 {
        if !history_dropped {
            return Err("round storage still active at teardown");
        }
        for addr in crate::stage::replay::spawns::reclaim_damage(&mut live)? {
            lab::damage_trace::forget_rejected(addr);
        }
        crate::stage::replay::spawns::damage_boundary(&live, "after_reclaim", round);
    }
    Ok(())
}

#[cfg(feature = "offline-lab")]
pub(crate) fn discard_retired(registry: &Mutex<Allocations>) {
    let Ok(mut live) = registry.lock() else {
        std::process::abort()
    };
    let Ok(addresses) = crate::stage::replay::retire::collect(&mut live, None) else {
        std::process::abort()
    };
    drop(live);
    // SAFETY: collect validated the outstanding deferred releases.
    unsafe { release_retired(addresses) };
}

#[cfg(feature = "offline-lab")]
pub(crate) unsafe fn release_retired(addresses: Vec<crate::stage::replay::retire::Release>) {
    use crate::stage::replay::retire::Release;
    let Some(native) = CALLS.get() else {
        std::process::abort()
    };
    for address in addresses {
        #[cfg(feature = "trial-replay")]
        if tracing_damage()
            && let Release::Object(ptr) = &address
        {
            lab::damage_trace::releasing(*ptr, false);
        }
        // SAFETY: The registry exposed this allocation's provenance on
        // registration. Its original free was deferred exactly once.
        unsafe {
            match address {
                #[cfg(feature = "enemy-arena")]
                Release::Enemy => (),
                #[cfg(feature = "trial-replay")]
                Release::Damage(ptr) => lab::damage_trace::releasing(ptr, true),
                Release::Object(ptr) => (native.free)(std::ptr::with_exposed_provenance_mut(ptr)),
                Release::Array(ptr) => {
                    lab::release_array(std::ptr::with_exposed_provenance_mut(ptr))
                }
            }
        };
    }
}
