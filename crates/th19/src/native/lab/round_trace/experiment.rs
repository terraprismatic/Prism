//! Opt-in scheduling skew for two local replay processes only.
use super::*;
use std::time::Duration;

struct Experiment {
    host: bool,
    private: bool,
    recorded_prefix: bool,
}
static TEST: OnceLock<Experiment> = OnceLock::new();
static ARMED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static ROUTE: Cell<bool> = const { Cell::new(false) };
    static DRAWS: Cell<u32> = const { Cell::new(0) };
    // Object fields read by 2540: current state, modulus for the result, mirror.
    static PRIVATE: Cell<[u32;6]> = const { Cell::new([0, 1, 0, 0, 0xffff00, 1]) };
}

pub(in crate::native::lab) fn install(sites: &mut Vec<(layout::CallSite, *const ())>) {
    let Some(settings) = MODE.get().and_then(|m| m.network()) else {
        return;
    };
    if settings.human
        || settings.delay != Some(0)
        || std::env::var_os("PRISM_TRIAL_REPLAY").is_none()
    {
        return;
    }
    let (private, recorded_prefix) = match std::env::var("PRISM_LOADING_TEST").as_deref() {
        Ok("control") => (false, false),
        Ok("private") => (true, false),
        Ok("recorded-prefix") => (true, true),
        _ => return,
    };
    let _ = TEST.set(Experiment {
        host: settings.seat == 0,
        private,
        recorded_prefix,
    });
    sites.push((
        layout::CallSite {
            name: "loading_worker_timer",
            rva: 0x118b77,
            instruction: [0xe8, 0xd4, 0x9a, 0xee, 0xff],
            target: 0x2650,
            target_prefix: &[0x55, 0x8b, 0xec, 0x8b, 0x41, 0x10],
        },
        timer as *const (),
    ));
    for (rva, instruction) in [
        (0x4bdc, [0xe8, 0x5f, 0xd9, 0xff, 0xff]),
        (0x4c9c, [0xe8, 0x9f, 0xd8, 0xff, 0xff]),
    ] {
        sites.push((
            layout::CallSite {
                name: "loading_float_rng",
                rva,
                instruction,
                target: 0x2540,
                target_prefix: &[0x55, 0x8b, 0xec, 0x83, 0xec, 0x24],
            },
            draw as *const (),
        ));
    }
}

pub(super) fn begin() {
    if let Some(test) = TEST.get() {
        let base = lab_base();
        let seed = if test.recorded_prefix {
            let seed = Round::rng(&LocalMemory, base).expect("trial stream B")[2];
            // Match the recorded wave seed before the worker starts.
            advance_shared(base);
            seed
        } else {
            1
        };
        DRAWS.set(0);
        PRIVATE.set([0, seed, 0, 0, 0xffff00, seed]);
        ARMED.store(true, Ordering::Release);
    }
}

unsafe extern "thiscall" fn timer(this: usize, value: u32) -> u32 {
    let base = lab_base();
    // SAFETY: 2650 takes the timer in ECX, pops one argument and returns EAX.
    let original = unsafe {
        std::mem::transmute::<usize, unsafe extern "thiscall" fn(usize, u32) -> u32>(base + 0x2650)
    };
    if ARMED.swap(false, Ordering::Acquire)
        && let Some(test) = TEST.get()
    {
        // Timer is owner + 0x10. Sample before the 256 local wave draws.
        report(
            json!({"event":"loading_worker","host":test.host,"private":test.private,
            "recorded_prefix":test.recorded_prefix,"local":word(&LocalMemory,this+0x15c),
            "global":Round::rng(&LocalMemory,base)}),
        );
        if test.recorded_prefix {
            // The worker already copied B. Match the recording's second
            // batch regardless of how often the dispatcher runs the child.
            advance_shared(base);
        }
        if test.host {
            std::thread::sleep(Duration::from_millis(110));
        }
    }
    unsafe { original(this, value) }
}

pub(super) fn scope<T>(loading: bool, run: impl FnOnce() -> T) -> T {
    let prior = ROUTE.replace(loading && TEST.get().is_some_and(|t| t.private));
    let result = run();
    ROUTE.set(prior);
    result
}

pub(super) fn draws() -> u32 {
    DRAWS.get()
}

type Draw = unsafe extern "thiscall" fn(usize) -> u32;
const STREAM_B: usize = 0x1c6638;

fn original_draw(base: usize) -> Draw {
    // SAFETY: Both verified calls pass only ECX. 2540 synchronously reads
    // and writes fields within the six-word object and retains no pointer.
    unsafe { std::mem::transmute::<usize, Draw>(base + 0x2540) }
}

fn advance_shared(base: usize) {
    let original = original_draw(base);
    for _ in 0..10 {
        // SAFETY: This is the native stream B object in the verified build.
        unsafe { original(base + STREAM_B) };
    }
}

unsafe extern "thiscall" fn draw(rng: usize) -> u32 {
    let base = lab_base();
    let original = original_draw(base);
    if rng == base + STREAM_B && ROUTE.get() {
        DRAWS.set(DRAWS.get() + 1);
        PRIVATE.with(|p| unsafe { original(p.as_ptr() as usize) })
    } else {
        unsafe { original(rng) }
    }
}

pub(super) fn observe(base: usize, tick: u32, phase: &str, frame: u32) {
    let Some(test) = TEST.get() else { return };
    if phase != "after_update" {
        return;
    }
    if tick == 0 || frame == 1 || frame == 90 {
        if let Some(mgr) = word(&LocalMemory, base + 0x1d19bc)
            .map(|x| x as usize)
            .filter(|&x| x > 0 && x.checked_add(0x8200f88).is_some())
        {
            let read = |offset| word(&LocalMemory, mgr + offset);
            let free = read(0x64c0770)
                .and_then(|n| (n as usize).checked_sub(mgr + 0x754 + 0x634))
                .map(|x| x / 0x64c);
            report(
                json!({"event":"loading_pool","tick":tick,"frame":frame,"serial":read(0x8200f7c),"free":free,"private_draws":draws()}),
            );
        }
    }
    if tick == 0 && !test.host {
        std::thread::sleep(Duration::from_millis(180));
    }
}
