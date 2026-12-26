//! Local Human vs Human test module for the th19loader ABI.
//! Included in the opt-in private trial DLL. Only the verified v1.10c
//! builds and the specific original call instructions below are supported.
use super::*;
use std::sync::atomic::AtomicBool;

const STEAM: [u8; 28] = [
    0xa2, 0xbb, 0xb4, 0xff, 0x6c, 0x7e, 0xe5, 0xbd, 0x11, 0x26, 0xb5, 0x36, 0x41, 0x67, 0x62, 0xf2,
    0xbe, 0xa3, 0xb8, 0x3e, 0xbf, 0x35, 0x1f, 0x24, 0xcb, 0x66, 0xaf, 0x64,
];
// Standalone with only IMAGE_FILE_LARGE_ADDRESS_AWARE enabled.
const LARGE_ADDRESS: [u8; 28] = [
    0x1c, 0x63, 0x0, 0xdc, 0x63, 0xf3, 0xf5, 0xfd, 0xb7, 0x77, 0xf8, 0x55, 0xdb, 0x11, 0x2e, 0x35,
    0x1b, 0x7e, 0x27, 0x57, 0xc9, 0x6a, 0x31, 0xc0, 0xdd, 0x39, 0xc1, 0xd4,
];
const STANDALONE: [u8; 28] = [
    0xf7, 0xcf, 0xd5, 0xdc, 0x38, 0xa4, 0xca, 0xb6, 0xef, 0xd9, 0x16, 0x46, 0x26, 0x4b, 0x09, 0xf2,
    0x1c, 0xd7, 0x94, 0x09, 0xd5, 0x68, 0xf2, 0x3b, 0x7c, 0xbf, 0xd3, 0x59,
];
pub(super) static MODE: OnceLock<crate::stage::replay::Mode> = OnceLock::new();
#[cfg(feature = "trial-replay")]
pub(super) mod damage_trace;
mod playback;
#[cfg(feature = "enemy-arena")]
pub(super) mod round_trace;
mod roster;
mod scope;
mod selection;

#[cfg(feature = "trial-replay")]
const FRAME_LOOP: layout::CallSite = layout::CallSite {
    name: "replay_frame_loop",
    rva: 0xb777b,
    instruction: [0xe8, 0x60, 0xe8, 0xff, 0xff],
    target: 0xb5fe0,
    target_prefix: &[0x53, 0x8b, 0xdc, 0x83, 0xec, 0x08],
};

#[cfg(feature = "trial-replay")]
unsafe extern "thiscall" fn replay_frame_loop(window: usize) -> i32 {
    type FrameLoop = unsafe extern "thiscall" fn(usize) -> i32;
    let base = lab_base();
    if window == base + 0x22cdf0 && crate::stage::replay::network::uncapped_poll() {
        // B603F saves the previous real sample. Use it as the next deadline
        // instead of waiting for B60A3's 1/60 s increment. B6074 still checks
        // the real clock, and the native update, draw and Present all run.
        // SAFETY: verified v1.10c window singleton on its own dispatch thread.
        unsafe {
            let last = ((window + 0x20d0) as *const f64).read_volatile();
            ((window + 0x20d8) as *mut f64).write_volatile(last);
        }
    }
    // SAFETY: original thiscall target and prefix verified at installation.
    unsafe { std::mem::transmute::<usize, FrameLoop>(base + FRAME_LOOP.target)(window) }
}
pub(super) static CPU: AtomicBool = AtomicBool::new(false);
static AUTO_MENU: AtomicBool = AtomicBool::new(false);
static VERIFIED: AtomicBool = AtomicBool::new(false);

// 0x1567f8 copies the player's saved versus settings over the active
// block. The first character cursor is initialized immediately afterwards,
// before 0x156f32 builds the selectors from the active card rule.
const TRIAL_CHARACTER: layout::CallSite = layout::CallSite {
    name: "trial_character_cursor",
    rva: 0x1568ae,
    instruction: [0xe8, 0xbd, 0x3d, 0xeb, 0xff],
    target: 0xa670,
    target_prefix: &[0x55, 0x8b, 0xec, 0x53, 0x57],
};
const TRIAL_CARD: layout::CallSite = layout::CallSite {
    name: "trial_card_cursor",
    rva: 0xe3c68,
    instruction: [0xe8, 0x03, 0x6a, 0xf2, 0xff],
    ..TRIAL_CHARACTER
};
const TRIAL_GUEST_CHARACTER: layout::CallSite = layout::CallSite {
    name: "trial_guest_character_cursor",
    rva: 0x1569cf,
    instruction: [0xe8, 0x9c, 0x3c, 0xeb, 0xff],
    ..TRIAL_CHARACTER
};
type SelectCursor = unsafe extern "thiscall" fn(usize, u32) -> u32;

const WORLD_FACTORY: layout::CallSite = layout::CallSite {
    name: "world_2_factory",
    rva: 0x11c694,
    instruction: [0xe8, 0xb7, 0xa4, 0xfb, 0xff],
    target: 0xd6b50,
    target_prefix: &[0x55, 0x8b, 0xec, 0x6a, 0xff],
};

unsafe extern "thiscall" fn world_factory(
    this: *mut c_void,
    len: usize,
    align: usize,
) -> *mut c_void {
    type Factory = unsafe extern "thiscall" fn(*mut c_void, usize, usize) -> *mut c_void;
    // Keep the verified D6B50 allocator wrapper and its locking intact.
    let original =
        unsafe { std::mem::transmute::<usize, Factory>(lab_base() + WORLD_FACTORY.target) };
    let prior = WORLD_2_FACTORY.replace(len == 0x6ec && align == 4);
    let ptr = unsafe { original(this, len, align) };
    WORLD_2_FACTORY.set(prior);
    ptr
}

unsafe extern "C" fn world_free(ptr: *mut c_void) {
    let prior = WORLD_2_FREE.replace(ptr.addr());
    unsafe { prism_free(ptr) };
    WORLD_2_FREE.set(prior);
}

// The Versus rematch path destroys the old stage at 0x132f8f then
// constructs the next one at 0x132faa, inside the same dispatcher tick.
const TRIAL_RESET: layout::CallSite = layout::CallSite {
    name: "trial_round_reset",
    rva: 0x132f8f,
    instruction: [0xe8, 0x5c, 0x3d, 0xfe, 0xff],
    target: 0x116cf0,
    target_prefix: &[0x56, 0x8b, 0x35],
};
#[cfg(feature = "enemy-arena")]
const ENEMY_FACTORY: layout::CallSite = layout::CallSite {
    name: "trial_enemy_factory",
    rva: 0x10d453,
    instruction: [0xe8, 0xf8, 0x96, 0xfc, 0xff],
    target: 0xd6b50,
    target_prefix: &[0x55, 0x8b, 0xec, 0x6a, 0xff],
};

#[cfg(feature = "enemy-arena")]
unsafe extern "thiscall" fn enemy_factory(
    this: *mut c_void,
    len: usize,
    align: usize,
) -> *mut c_void {
    type Factory = unsafe extern "thiscall" fn(*mut c_void, usize, usize) -> *mut c_void;
    // Preserve the native wrapper's locking and cleanup around D6BA2.
    let original =
        unsafe { std::mem::transmute::<usize, Factory>(lab_base() + ENEMY_FACTORY.target) };
    if len != crate::stage::ENEMY_LEN || align != 4 || ENEMY_FACTORY_ACTIVE.replace(true) {
        std::process::abort();
    }
    let ptr = unsafe { original(this, len, align) };
    ENEMY_FACTORY_ACTIVE.set(false);
    ptr
}

#[cfg(feature = "enemy-arena")]
unsafe extern "C" fn bulk_enemy(ptr: *mut c_void) {
    let Some(native) = CALLS.get() else {
        std::process::abort()
    };
    {
        let mut live = TRACKED.get().unwrap().lock().unwrap();
        #[cfg(feature = "trial-replay")]
        if tracing_storage() {
            crate::stage::replay::retire::trace_enemy_free(ptr.addr(), &live, "bulk");
        }
        if release_enemy_now(ptr.addr(), &mut live, true) {
            return;
        }
    }
    // SAFETY: 11E88 passes the destroyed enemy to the same cdecl free.
    unsafe { (native.free)(ptr) };
}

unsafe extern "C" fn trial_reset() {
    let base = lab_base();
    // SAFETY: The verified teardown has no parameters or return value.
    unsafe { std::mem::transmute::<usize, unsafe extern "C" fn()>(base + TRIAL_RESET.target)() };
    #[cfg(feature = "enemy-arena")]
    TRACKED.get().unwrap().lock().unwrap().enemy.after_reset();
    if let Some(settings) = MODE.get().and_then(|m| m.network()) {
        crate::stage::replay::network::prepare_next_round(base, settings);
        #[cfg(feature = "enemy-arena")]
        round_trace::begin();
    }
}

fn trial_selection(base: usize) -> Option<[crate::bridge::Pick; 2]> {
    if !AUTO_MENU.load(Ordering::Relaxed)
        || crate::observe::word(&LocalMemory, base + layout::MODE) != Some(2)
    {
        return None;
    }
    match (
        crate::observe::word(&LocalMemory, base + layout::MATCHUP),
        roster::SETTINGS.get(),
    ) {
        (Some(2), Some(survey)) => Some(
            survey
                .picks
                .map(|character| crate::bridge::Pick { character, card: 0 }),
        ),
        (Some(0), None) => {
            MODE.get()?.network()?.bridge?;
            Some(crate::bridge::Pick::DEFAULTS)
        }
        _ => None,
    }
}

unsafe extern "thiscall" fn trial_character(cursor: usize, index: u32) -> u32 {
    let base = lab_base();
    let index = if let Some(picks) = trial_selection(base) {
        crate::stage::replay::network::trial_rules(base);
        trial_pick(base, 0, picks[0])
    } else {
        index
    };
    // SAFETY: Forward the original cursor and index to the checked thiscall.
    unsafe {
        std::mem::transmute::<usize, SelectCursor>(base + TRIAL_CHARACTER.target)(cursor, index)
    }
}

fn trial_pick(base: usize, side: usize, pick: crate::bridge::Pick) -> u32 {
    let index = u32::from(pick.character);
    // SAFETY: Same active character slot that TH19 writes immediately
    // before the cursor call. Neither cursor modifies the saved profile.
    let address = base + layout::VERSUS_GLOBALS + side * 0xc8 + 0xc;
    unsafe { (address as *mut u32).write_volatile(index) };
    index
}

unsafe extern "thiscall" fn trial_guest_character(cursor: usize, saved: u32) -> u32 {
    let base = lab_base();
    let index = if let Some(picks) = trial_selection(base) {
        trial_pick(base, 1, picks[1])
    } else {
        saved
    };
    // SAFETY: Same verified cursor routine as P1.
    unsafe {
        std::mem::transmute::<usize, SelectCursor>(base + TRIAL_GUEST_CHARACTER.target)(
            cursor, index,
        )
    }
}

unsafe extern "thiscall" fn trial_card(cursor: usize, saved: u32) -> u32 {
    let base = lab_base();
    // TH19 retains a cursor independently of the active card word.
    let index = if let Some(picks) = trial_selection(base) {
        // The selector at +0x1c0 references the seat root via +0x17dc.
        // Use its actual side even if the two selectors initialize in reverse.
        let stats = cursor
            .checked_add(0x17dc - 0x1c0)
            .and_then(|addr| crate::observe::word(&LocalMemory, addr))
            .and_then(|p| (p as usize).checked_add(0x2c))
            .and_then(|addr| crate::observe::word(&LocalMemory, addr));
        let side =
            (0..2).find(|&i| stats == Some((base + layout::VERSUS_GLOBALS + i * 0xc8) as u32));
        let Some(side) = side else {
            report(json!({"event":"replay_end","result":{"Err":"unknown card selector side"}}));
            std::process::exit(1);
        };
        selection::card_initialized(side);
        picks[side].card.into()
    } else {
        saved
    };
    // SAFETY: Same verified cursor routine at the card initialization call.
    unsafe { std::mem::transmute::<usize, SelectCursor>(base + TRIAL_CARD.target)(cursor, index) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn CheckVersion(hash: *const u8, len: usize) -> bool {
    let ok = len == STEAM.len() && !hash.is_null() && {
        // SAFETY: th19loader passes the executable's SHA3-224 digest.
        let digest = unsafe { std::slice::from_raw_parts(hash, len) };
        digest == STEAM || digest == STANDALONE || digest == LARGE_ADDRESS
    };
    VERIFIED.store(ok, Ordering::Release);
    ok
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualProtect(address: *mut c_void, len: usize, protection: u32, old: *mut u32) -> i32;
    fn FlushInstructionCache(process: *mut c_void, address: *const c_void, len: usize) -> i32;
}

fn unlock_trial_roster(base: usize) -> bool {
    for site in versus::ROSTER {
        let mut bytes = [0; 8];
        let original = &mut bytes[..site.original.len()];
        if !LocalMemory.read(base + site.rva, original) || original != site.original {
            report(json!({"event":"unsupported_roster_site","rva":site.rva}));
            return false;
        }
    }
    for site in versus::ROSTER {
        let address = (base + site.rva) as *mut c_void;
        let len = site.enabled.len();
        let mut protection = 0;
        let mut unused = 0;
        // SAFETY: The startup hook runs before Versus selection. The
        // executable and all original instructions were checked above.
        unsafe {
            if VirtualProtect(address, len, 0x40, &mut protection) == 0 {
                std::process::abort();
            }
            std::ptr::copy_nonoverlapping(site.enabled.as_ptr(), address.cast(), len);
            if VirtualProtect(address, len, protection, &mut unused) == 0
                || FlushInstructionCache(GetCurrentProcess(), address, len) == 0
            {
                std::process::abort();
            }
        }
    }
    versus::roster_enabled(&LocalMemory, base)
}

// The background uses the game's separate array-new and array-delete
// calls. Track stage and effect buffers, keeping the original allocator pair.
const BG_ALLOCATE: usize = 0x7a4d0;
const BG_FREE: usize = 0x7a4db;
// The curve split routine uses one byte per point as a temporary mask
// (0x125034..0x125252). It can create new persistent lasers while the
// mask is live. Exclude only the mask, including during resimulation.
thread_local! {
    static SPLIT_MASK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

unsafe extern "C" fn allocate_background(len: usize) -> *mut c_void {
    let native = CALLS.get().expect("initialized native module");
    if network_lab()
        && len <= 256
        && SPLIT_MASK.get() == 0
        && game_callers().any(|rva| rva == 0x125039)
    {
        // SAFETY: The same array allocator as below. TH19 keeps the
        // pointer on this call's stack and initializes the entire mask.
        let ptr = unsafe { std::mem::transmute::<usize, Allocate>(native.base + BG_ALLOCATE)(len) };
        SPLIT_MASK.set(ptr.addr());
        return ptr;
    }
    let effect = MODE.get().is_some_and(|m| m.is_late())
        && (len == 0x108
            || network_lab()
                && (crate::stage::replay::spawns::effect_size(len)
                    || game_callers().any(|rva| matches!(rva, 0x1288fb | 0x128919 | 0x128f30))));
    if effect
        && let Some(registry) = TRACKED.get()
        && let Some(ptr) = crate::stage::replay::spawns::take(len, registry, true)
    {
        return ptr.cast();
    }
    // SAFETY: Only calls to the verified array allocator are redirected here.
    let ptr = unsafe { std::mem::transmute::<usize, Allocate>(native.base + BG_ALLOCATE)(len) };
    // The same array wrapper also serves the 16-bit text outline filter.
    // It allocates width * height * 2 + 1 bytes at 0xb378f, consumes them
    // locally, then frees directly at 0xb38ef before returning. Recording
    // this as a stage object leaves a dangling registry entry. Require
    // the exact v1.10c caller as other arrays may have the same size.
    if len % 2 == 1 && !effect && game_callers().any(|rva| rva == 0xb3794) {
        return ptr;
    }
    if !ptr.is_null()
        && let Some(live) = TRACKED.get()
        && let Ok(mut live) = live.lock()
    {
        // SAFETY: Only the matching destructor releases the returned array.
        unsafe {
            live.register_array(ptr.cast(), len);
            if effect {
                crate::stage::replay::spawns::record(ptr.cast(), len, live.sequence(), true);
            }
        }
    }
    ptr
}
unsafe extern "C" fn free_background(ptr: *mut c_void) {
    if !ptr.is_null() && SPLIT_MASK.get() == ptr.addr() {
        SPLIT_MASK.set(0);
        // SAFETY: This exact allocation never entered the registry.
        return unsafe { release_array(ptr) };
    }
    if !ptr.is_null()
        && let Some(live) = TRACKED.get()
        && let Ok(mut live) = live.lock()
    {
        if MODE.get().is_some_and(|mode| mode.holds_enemies()) && live.is_array(ptr.addr()) {
            match crate::stage::replay::retire::defer(ptr.addr(), &live) {
                Ok(true) => return,
                Ok(false) => {
                    if MODE
                        .get()
                        .and_then(|m| m.network())
                        .is_some_and(|s| !s.audit)
                    {
                        crate::stage::replay::spawns::releasing(ptr.addr(), &live);
                    }
                }
                Err(reason) => {
                    report(json!({"event":"replay_end","result":{"Err":reason}}));
                    std::process::exit(1);
                }
            }
        }
        live.remove(ptr.cast());
    }
    // SAFETY: Original release, forwarded once after the registry check.
    unsafe { release_array(ptr) }
}

pub(super) unsafe fn release_array(ptr: *mut c_void) {
    let native = CALLS.get().expect("initialized native module");
    // SAFETY: Forward the original background destructor call unchanged.
    unsafe { std::mem::transmute::<usize, Free>(native.base + BG_FREE)(ptr) }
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
    use crate::stage::replay::Mode;
    let marker_text = if let Some((marker, payload)) = mode.trim().split_once('\n')
        && marker.trim_end() == "offline-roster-auto"
    {
        let Ok(settings) = serde_json::from_str::<roster::Survey>(payload) else {
            return false;
        };
        if settings.picks.iter().any(|&character| character >= 19)
            || !(300..=18_000).contains(&settings.updates)
            || roster::SETTINGS.set(settings).is_err()
        {
            return false;
        }
        "offline-roster-auto"
    } else {
        mode.trim()
    };
    let Some(config) = crate::stage::replay::network::parse_marker(marker_text) else {
        return false;
    };
    if let Some(tape) = config.tape
        && crate::netlab::TAPE.set(tape).is_err()
    {
        return false;
    }
    if let Some(buttons) = config.p1
        && crate::stage::replay::network::P1_RECORDING
            .set(buttons)
            .is_err()
    {
        return false;
    }
    let marker = config.mode;
    let seed = config.seed;
    let network = |seat, audit| {
        Some(Mode::Network(crate::stage::replay::network::Settings {
            picks: config.picks.unwrap_or(crate::bridge::Pick::DEFAULTS),
            human: config.human,
            delay: config.delay,
            seat,
            audit,
            seed,
            reference: marker == "offline-reference-auto",
            pair: config.pair,
            bridge: config.bridge,
            script: config.script,
        }))
    };
    let selected = match marker {
        "offline-cpu-auto"
        | "offline-roster-auto"
        | "offline-playback-auto"
        | "offline-control-auto"
        | "offline-rounds-auto"
        | "offline-compare-auto" => {
            if !matches!(marker, "offline-cpu-auto" | "offline-roster-auto")
                && !playback::load(
                    &folder.join("modules/cpu-source.jsonl"),
                    marker == "offline-control-auto",
                    marker == "offline-compare-auto",
                    marker == "offline-rounds-auto",
                )
            {
                return false;
            }
            CPU.store(true, Ordering::Relaxed);
            if marker == "offline-roster-auto" && roster::SETTINGS.get().is_none() {
                return false;
            }
            None
        }
        "offline-versus" => None,
        "offline-replay" => Some(Mode::Stable),
        "offline-spawns" => Some(Mode::Spawn),
        "offline-projectiles" => Some(Mode::Projectiles),
        "offline-fire" => Some(Mode::Fire),
        "offline-depths" => Some(Mode::Depths),
        "offline-retire" => Some(Mode::Retire),
        "offline-mixed" => Some(Mode::Mixed),
        "offline-loop" => Some(Mode::Loop),
        "offline-late" => Some(Mode::Late),
        "offline-stream" => Some(Mode::Stream),
        "offline-host" | "offline-host-auto" => network(0, true),
        "offline-guest" | "offline-guest-auto" => network(1, true),
        "offline-host-single" | "offline-host-single-auto" => network(0, false),
        "offline-guest-single" | "offline-guest-single-auto" => network(1, false),
        "offline-reference-auto" if seed.is_some() => network(0, false),
        "offline-waves" => Some(Mode::Waves),
        "offline-pressure" => Some(Mode::Pressure),
        "offline-order" => Some(Mode::Order),
        "offline-sequence" => Some(Mode::Sequence),
        "offline-hit" => Some(Mode::Hit),
        "offline-life" => Some(Mode::Life),
        "offline-remote" => Some(Mode::Remote),
        "offline-dual" => Some(Mode::Dual),
        "offline-angles" => Some(Mode::Angles),
        "offline-rng" => Some(Mode::Rng),
        _ => return false,
    };
    AUTO_MENU.store(marker.ends_with("-auto"), Ordering::Relaxed);
    if CALLS.get().is_some() {
        return true;
    }
    if let Some(mode) = selected
        && MODE.set(mode).is_err()
    {
        return false;
    }
    let log = if (config.pair.is_some() || config.bridge.is_some())
        && marker.starts_with("offline-guest")
    {
        "modules/prism-guest.jsonl"
    } else {
        "modules/prism-lab.jsonl"
    };
    let _ = crate::probe::REPORT.set(folder.join(log));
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
    #[cfg(feature = "trial-replay")]
    let (enabled, observe_bulk) = (
        std::env::var_os("PRISM_ENEMY_ARENA").as_deref() == Some(std::ffi::OsStr::new("1")),
        tracing_storage(),
    );
    #[cfg(all(feature = "enemy-arena", not(feature = "trial-replay")))]
    let (enabled, observe_bulk) = (true, false);
    #[cfg(feature = "enemy-arena")]
    let enemy_arena = config.bridge.is_some() && network_lab() && enabled;
    if config.bridge.is_some() {
        scope::register(&mut sites);
        sites.push((hud::TEXT_PASS, hud::draw as *const ()));
        sites.push((TRIAL_CHARACTER, trial_character as *const ()));
        sites.push((TRIAL_GUEST_CHARACTER, trial_guest_character as *const ()));
        sites.push((TRIAL_CARD, trial_card as *const ()));
        sites.push((TRIAL_RESET, trial_reset as *const ()));
        #[cfg(all(feature = "enemy-arena", not(feature = "trial-replay")))]
        round_trace::install_rng(&mut sites);
        #[cfg(feature = "enemy-arena")]
        sites.push((round_trace::CHILD, round_trace::child as *const ()));
        #[cfg(feature = "trial-replay")]
        round_trace::experiment::install(&mut sites);
        #[cfg(feature = "trial-replay")]
        if !config.human
            && config.delay == Some(0)
            && std::env::var_os("PRISM_TRIAL_REPLAY").is_some()
            && std::env::var_os("PRISM_REPLAY_UNCAPPED").as_deref() == Some(std::ffi::OsStr::new("1"))
        {
            sites.push((FRAME_LOOP, replay_frame_loop as *const ()));
        }
        #[cfg(feature = "trial-replay")]
        damage_trace::install(&mut sites);
        #[cfg(feature = "enemy-arena")]
        if enemy_arena {
            sites.push((ENEMY_FACTORY, enemy_factory as *const ()));
        }
        #[cfg(feature = "enemy-arena")]
        if observe_bulk || enemy_arena {
            sites.push((
                layout::CallSite {
                    name: "trial_bulk_enemy",
                    rva: 0x11e88,
                    instruction: [0xe8, 0x60, 0x15, 0x05, 0x00],
                    ..layout::FREE
                },
                bulk_enemy as *const (),
            ));
        }
    }
    if roster::SETTINGS.get().is_some() {
        sites.push((TRIAL_CHARACTER, trial_character as *const ()));
        sites.push((TRIAL_GUEST_CHARACTER, trial_guest_character as *const ()));
    }
    if selected.is_some_and(|m| m.network().is_some()) {
        use crate::stage::replay::shake;
        if shake::enabled() {
            // Register one wrapper at priority 22. The next normal
            // priority is 25. Bomb effects run between the two.
            for (rva, target, name, handler) in [
                (
                    0xed2fcusize,
                    0xd5a60usize,
                    "background_registration",
                    shake::register as *const (),
                ),
                (
                    0x102e67,
                    0xb9f00,
                    "script_shake",
                    shake::script as *const (),
                ),
            ]
            .into_iter()
            .chain(shake::BOMB_CALLS.map(|rva| {
                (rva, 0xb9f00, "bomb_shake", shake::start as *const ())
            })) {
                let mut instruction = [0xe8, 0, 0, 0, 0];
                instruction[1..]
                    .copy_from_slice(&(target.wrapping_sub(rva + 5) as u32).to_le_bytes());
                sites.push((
                    layout::CallSite {
                        rva,
                        target,
                        name,
                        instruction,
                        target_prefix: &[0x55, 0x8b, 0xec, 0x6a, 0xff],
                    },
                    handler,
                ));
            }
        }
        // Managers 37 and 38 also have scalar deleting destructors
        // calling sized delete. Its verified thunk forwards just the
        // first argument to the same cdecl free as the normal wrapper.
        for (rva, name) in [
            (0xdcc1, "bullet_delete"),
            (0x1468b, "laser_delete"),
            // Each size has a scalar deleting destructor. They all
            // call the common bomb destructor at 0xed640 first.
            (0x17077, "bomb_delete_12c"),
            (0x17e87, "bomb_delete_fc"),
            (0x1aa77, "bomb_delete_134"),
            (0x20bf7, "bomb_delete_128"),
            (0x22897, "bomb_delete_100"),
            (0x244d7, "bomb_delete_138"),
            (0x26fd7, "bomb_delete_120"),
            (0x28d47, "bomb_delete_104"),
            (0x2a8f7, "bomb_delete_124"),
            (0x17109, "shared_attack_delete"),
        ] {
            let target = 0x6338c;
            let mut instruction = [0xe8, 0, 0, 0, 0];
            instruction[1..].copy_from_slice(&((target - rva - 5) as u32).to_le_bytes());
            sites.push((
                layout::CallSite {
                    name,
                    rva,
                    instruction,
                    target,
                    target_prefix: &[0x55, 0x8b, 0xec, 0xff, 0x75, 0x08],
                },
                delete_pool as *const (),
            ));
        }
    }
    if CPU.load(Ordering::Relaxed) || selected.is_some_and(|m| m.network().is_some()) {
        sites.push((
            layout::CallSite {
                name: "lab_device_poll",
                rva: 0x13459f,
                instruction: [0xe8, 0xbc, 0x41, 0xf8, 0xff],
                target: 0xb8760,
                target_prefix: &[0x55, 0x8b, 0xec, 0x6a, 0xff],
            },
            poll_devices as *const (),
        ));
    }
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
    if selected.is_some() {
        // Priority 35 inlines the release rather than calling the usual
        // wrapper. Observe the destructor's optional child release too.
        let releases = [
            (0x10b375, "enemy_free"),
            (0x10ab40, "enemy_child_free"),
            // ECL at 0x1041de can replace the mesh while the enemy is
            // alive. Its 0x1230 + 0x55cc link is the same +0x67fc field.
            // The helper frees the four arrays before the mesh itself.
            (0xef10, "enemy_mesh_replace"),
            (0x10b47a, "enemy_manager_free"),
            // Secondary ECL contexts are freed directly on completion
            // or when the enemy resets all running scripts.
            (0x16b571, "ecl_context_free"),
            (0x16b5e7, "ecl_node_free"),
            (0x0f327, "ecl_context_reset"),
            (0x0f357, "ecl_node_reset"),
            (0x11c891, "world_1_free"),
            (0x11c209, "world_2_free"),
            (0x11b44a, "world_3_free"),
        ];
        // Priority 29 unlinks each child and runs its virtual destructor
        // with flag zero before the final release. Priority 36 also
        // destroys a segment owned by each supported laser.
        let network_releases = [
            // Between rounds TH19 destroys both projectile managers on
            // each side. The first uses a shared delete helper and the
            // second inlines it. Dedicated mappings must never reach CRT free.
            (0xd37d, "projectile_manager_free"),
            (0x11736f, "projectile_manager_free_inline"),
            // Priority 32 replaces or destroys the current bomb. The
            // character-specific virtual methods free it on expiry.
            (0xed816, "bomb_replace"),
            (0xedcfd, "bomb_destroy"),
            (0x13c44d, "reimu_bomb_free"),
            (0x13c4bd, "reimu_bomb_expire"),
            (0x13d8ed, "marisa_bomb_free"),
            (0x13d95d, "marisa_bomb_expire"),
            (0x1845d, "shared_bomb_expire"),
            (0x1ab6d, "nazrin_seiran_bomb_free"),
            (0x13f9fd, "aunn_bomb_free"),
            (0x13fa6d, "aunn_bomb_expire"),
            (0x1f437, "mamizou_bomb_expire"),
            (0x26107, "suika_bomb_expire"),
            (0x29917, "enoko_bomb_expire"),
            // Shared vtable slot +0x14 unlinks, calls the destructor with
            // flag zero, then frees directly (Seiran, Yuuma and Zanmu).
            (0x18c56, "shared_attack_free"),
            (0x13b363, "attack_free"),
            (0x13bbe6, "attack_free"),
            (0x13d0e6, "attack_free"),
            (0x13f0e6, "aunn_attack_free"),
            (0x1308c4, "laser_free"),
            (0x12041d, "manager_27_overflow_free"),
            (0x162b4, "laser_segment_free"),
            (0x14d5a, "curve_segment_free"),
        ];
        sites.push((WORLD_FACTORY, world_factory as *const ()));
        for (rva, name) in releases.into_iter().chain(
            network_releases
                .into_iter()
                .filter(|_| crate::native::network_lab()),
        ) {
            let mut site = layout::FREE;
            site.rva = rva;
            site.name = name;
            site.instruction[1..]
                .copy_from_slice(&((site.target as i32 - rva as i32 - 5).to_le_bytes()));
            let release = if rva == 0x11c209 {
                world_free
            } else {
                prism_free
            };
            sites.push((site, release as *const ()));
        }
        let alloc = |rva, name| (rva, BG_ALLOCATE, name, allocate_background as *const ());
        let free = |rva, name| (rva, BG_FREE, name, free_background as *const ());
        let effects = [
            0xd98bc, 0xda96d, 0xdab2d, 0xdb00c, 0xdb592, 0xdc04d, 0xdc54c, 0xca785,
        ]
        .map(|rva| alloc(rva, "effect_allocate"));
        let buffers = [
            free(0x68fc, "effect_free"),
            free(0xc96d, "mesh_vertices_free"),
            free(0xc9b3, "mesh_positions_free"),
            free(0xca56, "mesh_links_free"),
            free(0xca94, "mesh_links_free"),
            free(0xecf00, "effect_free"),
            free(0xca72a, "effect_free"),
            alloc(0xd7464, "stage_data_allocate"),
            free(0xd74c9, "stage_data_release"),
            free(0xed061, "stage_data_free"),
            alloc(0xec135, "background_allocate"),
            free(0xecf93, "background_free"),
            // Curved laser collision array. Its base destructor calls
            // 0x162b4 through the free thunk which jumps to BG_FREE.
            alloc(0x128f2b, "curve_collision_allocate"),
            free(0x14a2e, "curve_array_free"),
            free(0x14a72, "curve_array_free"),
            free(0x1284f6, "curve_array_free"),
            free(0x12853a, "curve_array_free"),
            free(0x128604, "curve_array_free"),
            free(0x128648, "curve_array_free"),
        ];
        for (rva, target, name, callback) in effects.into_iter().chain(buffers) {
            let mut instruction = [0xe8, 0, 0, 0, 0];
            instruction[1..].copy_from_slice(&((target as i32 - rva as i32 - 5).to_le_bytes()));
            sites.push((
                layout::CallSite {
                    name,
                    rva,
                    instruction,
                    target,
                    target_prefix: &[0x8b, 0xff, 0x55, 0x8b, 0xec],
                },
                callback,
            ));
        }
    }
    // Verify the additional text routine we call directly as well as the
    // calls we redirect. Leave the game's own glyph calls intact.
    let extra = config.bridge.is_some().then_some(hud::TEXT_LINE);
    for site in sites.iter().map(|(site, _)| *site).chain(extra) {
        let mut bytes = [0; 5];
        let mut prefix = [0u8; 6];
        let prefix = &mut prefix[..site.target_prefix.len()];
        if !LocalMemory.read(native.base + site.rva, &mut bytes)
            || bytes != site.instruction
            || !LocalMemory.read(native.base + site.target, prefix)
            || prefix != site.target_prefix
        {
            report(json!({"event":"unsupported_call","site":site.name}));
            return false;
        }
    }
    if (config.bridge.is_some() || roster::SETTINGS.get().is_some())
        && !unlock_trial_roster(native.base)
    {
        return false;
    }
    let _registry = TRACKED.get_or_init(|| Mutex::new(Allocations::default()));
    #[cfg(feature = "enemy-arena")]
    if enemy_arena {
        #[cfg(not(feature = "trial-replay"))]
        let capacity = 512;
        #[cfg(feature = "trial-replay")]
        let capacity =
            std::env::var("PRISM_ENEMY_CAPACITY").map_or(512, |v| v.parse().unwrap_or(0));
        if !_registry.lock().unwrap().enemy.configure(capacity) {
            return false;
        }
    }
    #[cfg(feature = "trial-replay")]
    if !damage_trace::configure_arena(_registry) {
        return false;
    }
    #[cfg(feature = "scope-audit")]
    let scope_test = config.bridge.map(|_| scope::audit::reference());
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
    // Only the two-window tests (including the device poll test)
    // need the second game on this PC. Keep the mutex for private rooms.
    if config.bridge.is_some()
        && (!config.human
            || matches!(
                config.script,
                crate::netlab::Script::Live(crate::bridge::TEST_TICKS)
            ))
        && marker.starts_with("offline-host")
        && !allow_second_window(native.base)
    {
        std::process::exit(1);
    }
    let port = if let Some((0, _)) = config.pair {
        let Ok(port) = crate::stage::replay::network::listen() else {
            std::process::exit(1)
        };
        if !allow_second_window(native.base) {
            report(json!({"event":"pair_error","reason":"could not release own window mutex"}));
            std::process::exit(1)
        }
        Some(port)
    } else {
        None
    };
    report(json!({"event":"offline_lab_loaded","pid":std::process::id(),"port":port}));
    #[cfg(feature = "scope-audit")]
    if let Some(test) = scope_test {
        test.run();
    }
    if config.bridge.is_some() {
        report(
            json!({"event":"trial_roster","unlocked":true,"playable":crate::bridge::Pick::CHARACTERS}),
        );
    }
    true
}

// Only the first window in an explicitly paired local trial gives up
// its own "th19 App" mutex. v1.10c stores the handle at 0x1d198c in
// WinMain, before Direct3D startup. The guest owns the normal mutex.
fn allow_second_window(base: usize) -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenMutexW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn ReleaseMutex(handle: *mut c_void) -> i32;
    }
    #[link(
        name = "api-ms-win-core-handle-l1-1-0",
        kind = "raw-dylib",
        import_name_type = "undecorated"
    )]
    unsafe extern "system" {
        fn CompareObjectHandles(left: *mut c_void, right: *mut c_void) -> i32;
    }
    let name: Vec<_> = "th19 App\0".encode_utf16().collect();
    // SAFETY: Only the hash-checked executable reaches here. Compare the
    // object to a fresh handle by name and require this thread's ownership
    // before clearing the startup slot. No other process is modified.
    unsafe {
        let slot = (base + 0x1d198c) as *mut *mut c_void;
        let own = slot.read();
        let check = OpenMutexW(0x100000, 0, name.as_ptr());
        if check.is_null() {
            return false;
        }
        let same = !own.is_null() && CompareObjectHandles(own, check) != 0;
        CloseHandle(check);
        if !same || ReleaseMutex(own) == 0 || CloseHandle(own) == 0 {
            return false;
        }
        slot.write(std::ptr::null_mut());
        true
    }
}

unsafe extern "C" fn delete_pool(ptr: *mut c_void, _len: usize) {
    // SAFETY: Exact two-argument caller above. Non-watched addresses
    // still reach the game's original unsized free.
    unsafe { prism_free(ptr) }
}

// The poll at 0x13459f returns before the gameplay input task runs.
// Keep device discovery, pause controls and menus in the real dispatcher.
unsafe extern "C" fn poll_devices() -> i32 {
    let base = CALLS.get().expect("verified module").base;
    // SAFETY: Verified no-argument cdecl call in the version-checked image.
    let result =
        unsafe { std::mem::transmute::<usize, unsafe extern "C" fn() -> i32>(base + 0xb8760)() };
    if AUTO_MENU.load(Ordering::Relaxed) {
        if crate::observe::word(&LocalMemory, base + layout::ROUND_ROOT) != Some(0) {
            AUTO_MENU.store(false, Ordering::Relaxed);
        } else if let Some(settings) = MODE
            .get()
            .and_then(|m| m.network())
            .filter(|s| s.bridge.is_some())
        {
            match selection::poll(base, settings) {
                Ok(true) => (),
                Ok(false) => menu_input(base),
                Err(reason) => {
                    report(json!({"event":"replay_end","result":{"Err":reason}}));
                    std::process::exit(1);
                }
            }
        } else {
            menu_input(base);
        }
    }
    playback::poll(base);
    if let Some(settings) = MODE.get().and_then(|m| m.network())
        && (crate::stage::replay::network::between_rounds()
            || crate::stage::replay::network::loading_trial()
            || settings.human
                && Round::human_versus(&LocalMemory, base)
                    .is_some_and(|r| r.frame < settings.first_frame()))
    {
        if settings.bridge.is_some() && settings.human {
            crate::stage::replay::network::sample_p1(base);
        }
        // Neutral during load, except for the winner's movement before reset.
        let motion = crate::stage::replay::network::victory(base, settings);
        for (input, previous) in [
            (layout::P1_INPUT, layout::P1_PREVIOUS),
            (layout::P2_INPUT, layout::P2_PREVIOUS),
        ] {
            let mut bytes = [0; layout::INPUT_BLOCK_LEN];
            if LocalMemory.read(base + previous, &mut bytes)
                && let Some(block) = crate::input::InputBlock::decode(&bytes)
            {
                let next = block.device_poll(motion[usize::from(input == layout::P2_INPUT)]);
                // SAFETY: Same verified player device blocks as menu_input.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        next.words().as_ptr(),
                        (base + input) as *mut u32,
                        next.words().len(),
                    );
                }
            }
        }
    }
    crate::stage::replay::network::after_poll(base);
    result
}

// Only the explicit -auto marker navigates. Pulse one known menu action
// per half second, then let the real poll release it. Never send OS keys.
fn menu_input(base: usize) {
    use crate::input::InputBlock;
    static POLLS: AtomicU32 = AtomicU32::new(0);
    let tick = POLLS.fetch_add(1, Ordering::Relaxed);
    if tick < 300 || !tick.is_multiple_of(36) {
        return;
    }
    if tick > 1800 {
        AUTO_MENU.store(false, Ordering::Relaxed);
        return;
    }
    let Some((screen, cursor, count, mode, matchup, p1, p2)) = menu_state(&LocalMemory, base)
    else {
        return;
    };
    let action = if CPU.load(Ordering::Relaxed) {
        report(json!({"event":"cpu_menu","state":[screen,cursor,count,mode,matchup,p1,p2]}));
        let replay = playback::active();
        let button = match (screen, cursor) {
            (9, 0) if replay => 1,
            (1, 0) | (9, 0..=1) | (8, 0..=2) => 32,
            (1, 1) | (9, 2) | (8, 3) => 1,
            (11, _) if mode == 2 && matchup == playback::matchup() && count == 19 => {
                let read = |a| crate::observe::word(&LocalMemory, a);
                let Some(app) = read(base + layout::APP_ROOT) else {
                    return;
                };
                let Some((_, _, menu)) = update_tasks(&LocalMemory, app as usize)
                    .and_then(|list| list.into_iter().find(|t| t.0 == 11))
                else {
                    return;
                };
                let (Some(a), Some(b)) = (read(menu + 0x104), read(menu + 0x1dc)) else {
                    return;
                };
                report(json!({"event":"cpu_selection","ids":[a,b]}));
                let survey = roster::SETTINGS.get();
                let choice = if let Some(settings) = survey {
                    let [first, second] = settings.picks.map(u32::from);
                    ((p1 == 0 && a == first) || (p1 == 1 && p2 == 0 && b == second)).then_some(1)
                } else {
                    cpu_button(p1, p2, a, b)
                };
                let Some(button) = choice else {
                    return;
                };
                let second = survey.map_or(2, |settings| u32::from(settings.picks[1]));
                if p1 == 1 && p2 == 0 && b == second {
                    let Some(mut rules) = Rules::read(&LocalMemory, base) else {
                        return;
                    };
                    rules.minutes = 5;
                    rules.lives = [2, 2];
                    let Some(words) = rules.encode() else {
                        return;
                    };
                    for (offset, value) in versus::RULE_WORDS.into_iter().zip(words).skip(1) {
                        // SAFETY: Verified Steam character selection, active session words only.
                        unsafe { ((base + offset) as *mut u32).write_volatile(value) };
                    }
                    playback::seed(base);
                    report(json!({"event":"cpu_seed","rng":Round::rng(&LocalMemory,base)}));
                }
                button
            }
            _ => return,
        };
        if replay && screen == 11 && p1 == 1 && p2 == 0 {
            [0, button, 0]
        } else {
            [button, 0, button]
        }
    } else {
        match (screen, cursor, count, mode, matchup, p1, p2) {
            (1, 0, 8, ..) | (8, 0..=2, 4, 2, 0, ..) => [0x20, 0, 0x20],
            (1, 1, 8, ..) | (9, 0, 5, ..) | (8, 3, 4, 2, 0, ..) | (11, 0, 19, 2, 0, 0, 0..=1) => {
                [1, 0, 1]
            }
            (11, 0, 19, 2, 0, 1, 0) => [0, 1, 0],
            _ => return,
        }
    };
    if let Some(settings) = MODE.get().and_then(|m| m.network()) {
        if settings.bridge.is_some() && screen == 11 {
            return;
        }
        if action == [0, 1, 0] {
            crate::stage::replay::network::prepare(base, settings);
        }
    }
    for (side, mask) in action.into_iter().enumerate() {
        if mask == 0 {
            continue;
        }
        let offset = base + layout::P1_INPUT + side * layout::INPUT_BLOCK_LEN;
        let mut bytes = [0; layout::INPUT_BLOCK_LEN];
        if crate::observe::word(&LocalMemory, offset) != Some(0)
            || !LocalMemory.read(offset + 4 * layout::INPUT_BLOCK_LEN, &mut bytes)
        {
            return;
        }
        let Some(block) = InputBlock::decode(&bytes) else {
            return;
        };
        let next = block.device_poll(mask);
        // SAFETY: Only fixed v1.10c player and shared menu input blocks.
        unsafe {
            std::ptr::copy_nonoverlapping(
                next.words().as_ptr(),
                offset as *mut u32,
                next.words().len(),
            )
        };
    }
    report(
        json!({"event":"menu_input","screen":screen,"cursor":cursor,"ready":[p1,p2],"action":action}),
    );
}

fn menu_state(
    memory: &impl GameMemory,
    base: usize,
) -> Option<(u32, u32, u32, u32, u32, u32, u32)> {
    let read = |addr| crate::observe::word(memory, addr);
    let app = read(base + layout::APP_ROOT)? as usize;
    let (_, _, menu) = update_tasks(memory, app)?.into_iter().find(|t| t.0 == 11)?;
    let screen = read(menu + 0x18)?;
    let (p1, p2) = if screen == 11 {
        (read(menu + 0x24)?, read(menu + 0x28)?)
    } else {
        (0, 0)
    };
    Some((
        screen,
        read(menu + 0x2c)?,
        read(menu + 0x34)?,
        read(base + layout::MODE)?,
        read(base + layout::MATCHUP)?,
        p1,
        p2,
    ))
}

// Read both character cursors before every pulse. A menu transition
// can swallow an input, so do not rely on a timed sequence of presses.
fn cpu_button(p1: u32, p2: u32, a: u32, b: u32) -> Option<u32> {
    match (p1, p2, a, b) {
        (0, 0, 0 | 2, _) => Some(32),
        (0, 0, 5, _) => Some(128),
        (0, 0, 6, _) => Some(1),
        (1, 0, 6, 1) => Some(64),
        (1, 0, 6, 0) => Some(32),
        (1, 0, 6, 2) | (1, 1, 6, 2) => Some(1),
        _ => None,
    }
}

fn cpu_side(base: usize, side: usize) -> Option<serde_json::Value> {
    let read = |a| crate::observe::word(&LocalMemory, a);
    let root = base + layout::P1_ROOT - 4 + side * 0x3c;
    let pool = read(root)? as usize;
    let player = read(root + 4)? as usize;
    let enemies = read(root + 8)? as usize;
    let lasers = read(root + 0x14)? as usize;
    let input = base + layout::P1_INPUT + side * layout::INPUT_BLOCK_LEN;
    let mut node = read(pool + 0x8156d8)? as usize;
    let mut bullets = 0;
    while node != 0 {
        let offset = node.checked_sub(pool + 0x60)?;
        if !offset.is_multiple_of(0x1088) || offset / 0x1088 >= 2000 || bullets >= 2000 {
            return None;
        }
        bullets += 1;
        node = read(node + 4)? as usize;
    }
    let mut actors = 0;
    node = read(enemies + 0x4b50)? as usize;
    while node != 0 {
        if actors >= 256 {
            return None;
        }
        actors += 1;
        node = read(node + 4)? as usize;
    }
    Some(
        json!({"buttons":read(input)?,"game":read(input+0x29c)?,"wave":read(enemies+0x42ac)?,
    "enemies":actors,"bullets":bullets,"lasers":read(lasers+0x38)?,"state":read(player+0x10)?,
    "position":[read(player+0x698)? as i32,read(player+0x69c)? as i32]}),
    )
}

// Separate passive collector. No scripted gameplay, checkpoint writes,
// dedicated projectile pools or speculative replay in CPU mode.
pub(super) fn cpu_update(base: usize) {
    static POLLS: AtomicU32 = AtomicU32::new(0);

    let read = |a| crate::observe::word(&LocalMemory, a);
    let n = POLLS.fetch_add(1, Ordering::Relaxed);
    let fail = |why: &str| -> ! {
        report(json!({"event":"cpu_error","reason":why}));
        std::process::exit(2)
    };
    if n > 75000 || (n > 2000 && !playback::started()) {
        fail("CPU timeout");
    }
    let Some(round) = read(base + layout::ROUND_ROOT).filter(|p| *p != 0) else {
        return;
    };
    let Some(frame) = read(round as usize + layout::ROUND_FRAME).filter(|x| *x > 0) else {
        return;
    };
    let s = base + layout::VERSUS_GLOBALS;
    let lives = [read(s + 0x54), read(s + 0xc8 + 0x54)];
    if playback::between_rounds(frame, lives) {
        return;
    }
    let t = playback::UPDATES.fetch_add(1, Ordering::Relaxed);
    let survey = roster::SETTINGS.get();
    if t == 0 {
        let rules = Rules::read(&LocalMemory, base);
        let chars = [read(s + 12), read(s + 212)];
        let matchup = read(base + layout::MATCHUP);
        playback::check_rules(rules);
        report(json!({"event":"cpu_start","rules":rules,"matchup":matchup,"chars":chars}));
        if matchup != Some(playback::matchup())
            || read(base + layout::MODE) != Some(2)
            || chars
                != survey
                    .map_or([6, 2], |s| s.picks)
                    .map(|id| Some(u32::from(id)))
            || !rules.is_some_and(|r| r.minutes == 5 && r.difficulty == 3 && r.lives == [2, 2])
        {
            fail("wrong CPU match");
        }
    }
    if let Some(survey) = survey {
        roster::sample(base);
        if t + 1 >= survey.updates {
            report(json!({"event":"roster_survey_complete","updates":t+1}));
            std::process::exit(0);
        }
    }
    let sides = [cpu_side(base, 0), cpu_side(base, 1)];
    if sides.iter().any(Option::is_none) {
        fail("unreadable CPU side");
    }
    let row = json!({"event":"cpu_tick","index":t,"frame":frame,"rng":Round::rng(&LocalMemory,base),"lives":lives,"sides":sides});
    playback::details(base, t);
    if playback::round_tick(t, frame, lives, &row) {
        return;
    }
    report(row.clone());
    playback::compare(t as usize, &row);
    if (frame > 420 && lives.contains(&Some(0))) || frame >= 18000 {
        report(json!({"event":"cpu_end","updates":t+1,"frame":frame,"lives":lives}));
        std::process::exit(0);
    }
}

#[cfg(test)]
mod cpu_tests {
    use super::cpu_button;
    #[test]
    fn cpu_confirms_only_seiran_then_sanae() {
        for a in 0..20 {
            assert_eq!(cpu_button(0, 0, a, 1) == Some(1), a == 6);
            for b in 0..20 {
                assert_eq!(cpu_button(1, 0, a, b) == Some(1), a == 6 && b == 2);
            }
        }
    }
}
