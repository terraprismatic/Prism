//! Drive a local Human vs Human game from a passive CPU recording.
//! Only the initial seed and two button bytes per poll enter the game.
//! Reference fields are for comparison only.
use super::*;
use crate::input::InputBlock;

pub(super) static UPDATES: AtomicU32 = AtomicU32::new(0);
static SOURCE: OnceLock<Trace> = OnceLock::new();

struct Trace {
    control: bool,
    diagnostic: bool,
    rounds: bool,
    seed: [u32; 4],
    rules: Rules,
    ticks: Vec<Value>,
    buttons: Vec<[u8; 2]>,
}

fn parse(text: &str) -> Option<Trace> {
    let mut seed = None;
    let mut rules = None;
    let mut ticks = Vec::new();
    let mut buttons = Vec::new();
    let mut finished = false;
    for line in text.lines() {
        if finished || line.len() > 4096 {
            return None;
        }
        let row: Value = serde_json::from_str(line).ok()?;
        match row["event"].as_str()? {
            "cpu_seed" if rules.is_none() => {
                let rng = serde_json::from_value(row["rng"].clone()).ok()?;
                if !crate::netlab::pair::valid_seed(rng) {
                    return None;
                }
                seed = Some(rng);
            }
            "cpu_start" if seed.is_some() && rules.is_none() => {
                if row["chars"] != json!([6, 2]) || row["matchup"] != 2 {
                    return None;
                }
                let r: Rules = serde_json::from_value(row["rules"].clone()).ok()?;
                if r.minutes != 5 || r.lives != [2, 2] || r.difficulty != 3 || r.encode().is_none()
                {
                    return None;
                }
                rules = Some(r);
            }
            "cpu_tick" if rules.is_some() => {
                if ticks.len() >= 25000 || row["index"] != ticks.len() {
                    return None;
                }
                let pair = |side: usize| u8::try_from(row["sides"][side]["buttons"].as_u64()?).ok();
                buttons.push([pair(0)?, pair(1)?]);
                ticks.push(row);
            }
            "cpu_end" if !ticks.is_empty() && row["updates"] == ticks.len() => finished = true,
            "offline_lab_loaded" | "cpu_menu" | "cpu_selection" | "menu_input"
                if rules.is_none() => {}
            _ => return None,
        }
    }
    if !finished {
        return None;
    }
    Some(Trace {
        control: false,
        diagnostic: false,
        rounds: false,
        seed: seed?,
        rules: rules?,
        ticks,
        buttons,
    })
}

pub(super) fn load(path: &std::path::Path, control: bool, diagnostic: bool, rounds: bool) -> bool {
    if !path.metadata().is_ok_and(|m| m.len() <= 16 * 1024 * 1024) {
        return false;
    }
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| parse(&text))
        .is_some_and(|mut trace| {
            trace.control = control;
            trace.diagnostic = diagnostic;
            trace.rounds = rounds;
            SOURCE.set(trace).is_ok()
        })
}

pub(super) fn active() -> bool {
    SOURCE.get().is_some_and(|source| !source.control)
}
pub(super) fn matchup() -> u32 {
    if active() { 0 } else { 2 }
}
fn fail(reason: &str) -> ! {
    report(json!({"event":"playback_error","reason":reason}));
    std::process::exit(2)
}
pub(super) fn check_rules(rules: Option<Rules>) {
    if let Some(trace) = SOURCE.get()
        && rules != Some(trace.rules)
    {
        fail("different recorded rules");
    }
}
pub(super) fn seed(base: usize) {
    if let Some(trace) = SOURCE.get() {
        for (offset, value) in layout::RNG_WORDS.into_iter().zip(trace.seed) {
            // SAFETY: Fixed v1.10c RNG globals at final character selection.
            unsafe { ((base + offset) as *mut u32).write_volatile(value) };
        }
        if Round::rng(&LocalMemory, base) != Some(trace.seed) {
            fail("seed write failed");
        }
    }
}

pub(super) fn poll(base: usize) {
    let Some(trace) = SOURCE.get() else {
        return;
    };
    if trace.control {
        return;
    }
    let read = |offset| crate::observe::word(&LocalMemory, base + offset);
    if read(layout::ROUND_ROOT).unwrap_or_default() == 0
        || read(layout::MODE) != Some(2)
        || read(layout::MATCHUP) != Some(0)
    {
        return;
    }
    if WAITING.load(Ordering::Relaxed) {
        return;
    }
    let index = UPDATES.load(Ordering::Relaxed) as usize;
    let index = if trace.rounds {
        index % trace.buttons.len()
    } else {
        index
    };
    let Some(words) = trace.buttons.get(index) else {
        fail("input exhausted")
    };
    for (id, (current, previous)) in [
        (layout::P1_INPUT, layout::P1_PREVIOUS),
        (layout::P2_INPUT, layout::P2_PREVIOUS),
    ]
    .into_iter()
    .enumerate()
    {
        let mut bytes = [0; layout::INPUT_BLOCK_LEN];
        if read(current) != Some(0) || !LocalMemory.read(base + previous, &mut bytes) {
            fail("manual input or unavailable device");
        }
        let prior = InputBlock::decode(&bytes).expect("fixed block");
        let block = prior.device_poll(words[id].into());
        // SAFETY: Only the two fixed local device blocks on the verified
        // game poll. TH19 still advances its own gameplay timers.
        unsafe {
            std::ptr::copy_nonoverlapping(
                block.words().as_ptr(),
                (base + current) as *mut u32,
                block.words().len(),
            );
        }
    }
}

// Compare transient objects in native list order, excluding heap addresses.
// Store raw float bits so the first differing operand is reproducible.
fn detail(base: usize, side: usize) -> Option<Value> {
    let read = |addr| crate::observe::word(&LocalMemory, addr);
    let root = base + layout::P1_ROOT - 4 + side * 0x3c;
    let pool = read(root)? as usize;
    let manager = read(root + 8)? as usize;
    let mut node = read(pool + 0x8156d8)? as usize;
    let mut shots = Vec::new();
    while node != 0 {
        let offset = node.checked_sub(pool + 0x60)?;
        if !offset.is_multiple_of(0x1088)
            || offset / 0x1088 >= 2000
            || shots.len() >= 2000
            || read(node)? as usize != node
        {
            return None;
        }
        shots.push([
            (offset / 0x1088) as u32,
            read(node + 0x650)?,
            read(node + 0x654)?,
            read(node + 0x65c)?,
            read(node + 0x660)?,
            read(node + 0x1044)?,
        ]);
        node = read(node + 4)? as usize;
    }
    let mut actors = Vec::new();
    node = read(manager + 0x4b50)? as usize;
    while node != 0 {
        let addr = node.checked_sub(0x152c)?;
        if actors.len() >= 256 {
            return None;
        }
        actors.push([
            read(addr + 0x6858)?,
            read(addr + 0x1278)?,
            read(addr + 0x127c)?,
            read(addr + 0x516c)?,
            read(addr + 0x5170)?,
        ]);
        node = read(node + 4)? as usize;
    }
    let input = base + layout::P1_INPUT + side * layout::INPUT_BLOCK_LEN;
    let edges = [
        read(input + 0x29c)?,
        read(input + 0x2a0)?,
        read(input + 0x2a8)?,
        read(input + 0x2ac)?,
    ];
    Some(
        json!({"shots":shots,"actors":actors,"edges":edges,"card":read(base+layout::VERSUS_GLOBALS+side*0xc8+0x94)?}),
    )
}

pub(super) fn details(base: usize, index: u32) {
    if !SOURCE
        .get()
        .is_some_and(|trace| trace.control || trace.diagnostic || trace.rounds)
    {
        return;
    }
    let sides = [detail(base, 0), detail(base, 1)];
    if sides.iter().any(Option::is_none) {
        fail("invalid detail list");
    }
    report(json!({"event":"comparison_detail","index":index,"sides":sides}));
}

pub(super) fn compare(index: usize, row: &Value) {
    let Some(trace) = SOURCE.get() else {
        return;
    };
    let Some(expected) = trace.ticks.get(index) else {
        fail("unexpected update")
    };
    // The control seeds native CPU play but never injects input. Keep
    // a full 1200-update diagnostic window even after a mismatch.
    if trace.control || trace.diagnostic {
        static DIFFERENT: AtomicU32 = AtomicU32::new(0);
        if row != expected && DIFFERENT.fetch_add(1, Ordering::Relaxed) == 0 {
            report(
                json!({"event":if trace.control {"control_mismatch"} else {"playback_mismatch"},"index":index,"expected":expected,"actual":row}),
            );
        }
        if index + 1 == trace.ticks.len().min(1200) {
            let different = DIFFERENT.load(Ordering::Relaxed);
            report(
                json!({"event":if trace.control {"control_complete"} else {"comparison_complete"},"updates":index+1,"different":different}),
            );
            std::process::exit(i32::from(trace.control && different != 0));
        }
        return;
    }
    if row != expected {
        report(json!({"event":"playback_mismatch","index":index,"expected":expected,"actual":row}));
        std::process::exit(1);
    }
    if index + 1 == trace.ticks.len() {
        report(json!({"event":"playback_complete","matched":index+1}));
        std::process::exit(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trace_requires_bounded_buttons_and_complete_sequence() {
        let valid = [
            json!({"event":"cpu_seed","rng":[1,1,2,2]}),
            json!({"event":"cpu_start","chars":[6,2],"matchup":2,"rules":Rules::default()}),
            json!({"event":"cpu_tick","index":0,"sides":[{"buttons":255},{"buttons":1}]}),
            json!({"event":"cpu_end","updates":1}),
        ]
        .map(|v| v.to_string())
        .join("\n");
        assert_eq!(parse(&valid).unwrap().buttons, vec![[255, 1]]);
        assert!(parse(&valid.replace("255", "256")).is_none());
        assert!(parse(&valid.replace("[6,2]", "[3,2]")).is_none());
        assert!(parse(valid.rsplit_once('\n').unwrap().0).is_none());
        assert!(parse(&valid.replace(r#""index":0"#, r#""index":1"#)).is_none());
    }
}

// Separate the simulated input index from the native counter. After a
// knockout, leave the dispatcher alone until lives and clock have reset.
static WAITING: AtomicBool = AtomicBool::new(false);
static WINS: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];
fn score() -> [u32; 2] {
    WINS.each_ref().map(|v| v.load(Ordering::Relaxed))
}

pub(super) fn started() -> bool {
    UPDATES.load(Ordering::Relaxed) > 0 || score() != [0, 0]
}

pub(super) fn between_rounds(frame: u32, lives: [Option<u32>; 2]) -> bool {
    if !WAITING.load(Ordering::Relaxed) {
        return false;
    }
    if frame > 60 || lives != [Some(2); 2] {
        return true;
    }
    if frame != 1 {
        fail("missed new round boundary");
    }
    UPDATES.store(0, Ordering::Relaxed);
    WAITING.store(false, Ordering::Relaxed);
    false
}

pub(super) fn round_tick(t: u32, frame: u32, lives: [Option<u32>; 2], row: &Value) -> bool {
    let Some(trace) = SOURCE.get().filter(|s| s.rounds) else {
        return false;
    };
    let round = 1 + score().iter().sum::<u32>();
    if t == 0 {
        if frame != 1 || lives != [Some(2); 2] {
            fail("invalid round start");
        }
        report(
            json!({"event":"round_start","round":round,"frame":frame,"score":score(),"lives":lives}),
        );
    }
    if t > 0 && (t as usize).is_multiple_of(trace.buttons.len()) {
        report(json!({"event":"tape_loop","round":round}));
    }
    report(row.clone());
    if frame > 420 && lives.contains(&Some(0)) {
        let winner = match lives {
            [Some(0), Some(1..=2)] => 1,
            [Some(1..=2), Some(0)] => 0,
            _ => fail("ambiguous knockout"),
        };
        WINS[winner].fetch_add(1, Ordering::Relaxed);
        report(
            json!({"event":"round_knockout","round":round,"updates":t+1,"frame":frame,"lives":lives,"score":score()}),
        );
        if score()[winner] == u32::from(trace.rules.wins) {
            report(json!({"event":"rounds_complete","round":round,"score":score()}));
            std::process::exit(0);
        }
        WAITING.store(true, Ordering::Relaxed);
    }
    if frame >= 18000 {
        fail("round time limit reached");
    }
    true
}
