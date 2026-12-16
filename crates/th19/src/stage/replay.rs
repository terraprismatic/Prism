//! One-shot, offline native determinism test. The game exits after the first
//! native rewind. Effects outside the simulation (e.g. audio) aren't restored.
use super::*;
use crate::input::Poll;
use crate::probe::report;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::sync::Mutex;
use trial::Allocations;
pub(crate) mod spawns;

// The two sides occur in game dispatch order. The existing stage capture
// already checks sizes, owners and roots for entries in MANAGERS.
const EXTRA: [(u32, usize, usize); 9] = [
    (15, layout::GAME_TASK_CALLBACK, layout::GAME_TASK_LEN),
    (19, 0x116400, layout::ROUND_LEN),
    (21, 0x150130, 0x2e4),
    (22, 0xec1d0, 0x3638),
    (27, 0x11fa20, 0x6484),
    (29, 0x10de30, 0x1fc),
    (34, 0x11aef0, 0xcc),
    (36, 0x1305e0, 0x68),
    (41, 0x112a00, 0x530),
];
const ORDER: [u32; 32] = [
    15, 19, 21, 22, 25, 25, 26, 26, 27, 27, 28, 28, 29, 29, 30, 30, 32, 32, 34, 35, 35, 36, 36, 37,
    37, 38, 38, 39, 39, 40, 40, 41,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Task {
    priority: u32,
    callback: usize,
    owner: usize,
    len: usize,
}

fn schedule(memory: &impl GameMemory, base: usize, registry: &Allocations) -> Result<Vec<Task>> {
    let app = word(memory, base + layout::APP_ROOT).ok_or("missing app")? as usize;
    if word(memory, app + 0x54) != Some(0) {
        return Err("non-gameplay dispatcher");
    }
    let mut node = word(memory, app + layout::UPDATE_LIST).ok_or("missing task list")? as usize;
    let mut tasks = Vec::with_capacity(ORDER.len());
    for _ in 0..96 {
        if node == 0 {
            break;
        }
        let entry = word(memory, node).ok_or("unreadable task")? as usize;
        node = word(memory, node + 4).ok_or("unreadable next task")? as usize;
        let priority = word(memory, entry).ok_or("missing priority")?;
        if !(15..=41).contains(&priority) {
            continue;
        }
        if ORDER.get(tasks.len()) != Some(&priority)
            || word(memory, entry + 4).is_none_or(|f| f & 2 == 0)
        {
            return Err("different or disabled task");
        }
        let (_, rva, len) = EXTRA
            .iter()
            .copied()
            .chain(MANAGERS.map(|(_, p, r, l, _)| (p, r, l)))
            .find(|&(p, _, _)| p == priority)
            .ok_or("unknown priority")?;
        let callback = base + rva;
        let owner = word(memory, entry + 0x24).ok_or("missing task argument")? as usize;
        if word(memory, entry + 8) != Some(callback as u32)
            || registry.size(owner) != Some(len)
            || tasks.iter().any(|t: &Task| t.owner == owner)
        {
            return Err("unrecognized callback or allocation");
        }
        tasks.push(Task {
            priority,
            callback,
            owner,
            len,
        });
    }
    if node != 0 || tasks.len() != ORDER.len() {
        return Err("incomplete task list");
    }
    Ok(tasks)
}

#[derive(Default)]
struct Run {
    history: History,
    generation: u64,
    tasks: Vec<Task>,
    births: VecDeque<Vec<u64>>,
}

thread_local! {static RUN:RefCell<Run>=RefCell::default();}

pub(crate) fn observe(memory: &impl GameMemory, base: usize, registry: &Mutex<Allocations>) {
    RUN.with(|cell| {
        let Ok(mut run) = cell.try_borrow_mut() else {
            return;
        };
        let Some(round) = Round::human_versus(memory, base).filter(|r| r.frame >= 420) else {
            run.history.clear();
            return;
        };
        if let Err(reason) = run.sample(memory, base, registry, round) {
            run.history.clear();
            if round.frame.is_multiple_of(30) {
                report(json!({"event":"replay_skipped","frame":round.frame,"reason":reason}));
            }
        }
    })
}

impl Run {
    fn sample(
        &mut self,
        memory: &impl GameMemory,
        base: usize,
        registry: &Mutex<Allocations>,
        round: Round,
    ) -> Result<()> {
        let live = registry.lock().map_err(|_| "registry unavailable")?;
        let tasks = schedule(memory, base, &live)?;
        let spawning = crate::native::require_spawns();
        if (!spawning && self.generation != live.sequence())
            || self.tasks != tasks
            || self.history.latest().is_some_and(|s| {
                s.frame().checked_add(1) != Some(round.frame) || s.round.address != round.address
            })
        {
            self.history.clear();
        }
        self.tasks = tasks;
        let prior = self.history.frames.back();
        let capture_start = Instant::now();
        let mut stage = capture_stage(memory, base, round, prior, &mut self.history.scratch)?;
        for (index, t) in self.tasks.iter().enumerate() {
            if let Some(r) = stage.regions.get(&t.owner) {
                if r.len != t.len {
                    return Err("task length changed");
                }
                continue;
            }
            let data = &mut self.history.scratch[..t.len];
            if !memory.read(t.owner, data) {
                return Err("unreadable auxiliary task");
            }
            let side = usize::from(index > 0 && ORDER[index - 1] == t.priority);
            stage.insert(prior, t.owner, Kind::Manager(side, t.priority), data)?;
        }
        for (&address, r) in &stage.regions {
            if matches!(
                r.kind,
                Kind::Manager(..) | Kind::Enemy(..) | Kind::Core("match_task" | "round_controller")
            ) && live.size(address) != Some(r.len)
            {
                return Err("untracked stage object");
            }
        }
        let capture_us = capture_start.elapsed().as_micros() as u64;
        if round.frame.is_multiple_of(240) {
            report(
                json!({"event":"replay_search","frame":round.frame,"capture_us":capture_us,"retained_frames":self.history.frames.len(),"enemies":stage.enemies,"bullets":stage.bullets}),
            );
        }
        let births = if let Some(previous) = prior {
            spawns::transition(previous, &stage, self.generation, &live)?
        } else {
            self.births.clear();
            Vec::new()
        };
        self.generation = live.sequence();
        self.history.push(stage);
        self.births.push_back(births);
        if self.births.len() > MAX_REWIND + 1 {
            self.births.pop_front();
        }
        let spawn_count: usize = self.births.iter().skip(1).map(Vec::len).sum();
        if self.history.frames.len() != MAX_REWIND + 1
            || (spawning && !crate::native::require_bullets() && spawn_count == 0)
            || spawn_count > 64
        {
            return Ok(());
        }
        let from = self.history.checkpoint(MAX_REWIND)?;
        let present = self.history.checkpoint(0)?;
        if (!spawning && from.enemies.contains(&0))
            || (crate::native::require_bullets() && from.bullets == [0, 0])
        {
            return Ok(());
        }
        if self
            .history
            .frames
            .iter()
            .any(|s| word(s, base + layout::GAME_SPEED) != Some(1.0f32.to_bits()))
        {
            return Err("unsupported game speed");
        }
        let mut poll = capture(from, base, from.round, self.tasks[0].owner)
            .and_then(|s| s.poll())
            .ok_or("invalid initial poll")?;
        for next in self.history.frames.iter().skip(1) {
            poll.advance(next.round.inputs);
            if capture(next, base, next.round, self.tasks[0].owner)
                .and_then(|s| s.poll())
                .as_ref()
                != Some(&poll)
            {
                return Err("input replay preflight failed");
            }
        }
        if differences(memory, present, &mut vec![])? != (vec![], 0) {
            return Err("current bytes changed");
        }
        report(
            json!({"event":"replay_begin","spawns":spawn_count,"frame":round.frame,"from":from.frame(),"bytes":from.bytes,"enemies":from.enemies,"bullets":from.bullets,"inputs":self.history.frames.iter().map(|f|f.round.inputs).collect::<Vec<_>>()}),
        );
        // SAFETY: Only version-checked globals and exact live allocations
        // captured at a serial update boundary can be written here.
        unsafe { install(from, present) };
        drop(live);
        let result = self.replay(memory, base, registry);
        report(json!({"event":"replay_end","result":result}));
        // This explicit lab mode cannot return a partially corrected stage
        // or duplicated presentation events to a playable game.
        std::process::exit(if result.is_ok() { 0 } else { 1 });
    }

    fn replay(
        &self,
        memory: &impl GameMemory,
        base: usize,
        registry: &Mutex<Allocations>,
    ) -> Result<()> {
        let first = self.history.checkpoint(MAX_REWIND)?;
        let mut buffer = Vec::new();
        if differences(memory, first, &mut buffer)? != (vec![], 0) {
            return Err("restore mismatch");
        }
        let poll = capture(first, base, first.round, self.tasks[0].owner)
            .and_then(|s| s.poll())
            .ok_or("invalid restored poll")?;
        let present = self.history.checkpoint(0)?;
        let players = [layout::P1_ROOT, layout::P2_ROOT]
            .map(|offset| word(first, base + offset).unwrap() as usize);
        let positions = |data: &dyn Fn(usize) -> Option<u32>| {
            players.map(|p| data(p + 0x698).map(|x| x as i32))
        };
        let expected = positions(&|addr| word(present, addr));
        let mut predicted = poll.clone();
        for births in self.births.iter().skip(1) {
            predicted.advance([0x80, 0x40]);
            self.tick(base, registry, &predicted, births)?;
        }
        let actual = positions(&|addr| word(memory, addr));
        report(json!({"event":"prediction","predicted_x":actual,"expected_x":expected}));
        if actual.contains(&None) || actual == expected {
            return Err("no movement correction exercised");
        }
        // Recapture the divergent timeline. Pages that never changed on
        // the original timeline can still require restoration here.
        let live = registry.lock().map_err(|_| "registry unavailable")?;
        if live.sequence() != self.generation || schedule(memory, base, &live)? != self.tasks {
            return Err("prediction changed ownership");
        }
        let capture_start = Instant::now();
        let mut wrong = first.clone();
        for (&addr, r) in &mut wrong.regions {
            if !memory.read(addr, &mut buffer[..r.len]) {
                return Err("prediction unreadable");
            }
            for (page, data) in r.pages.iter_mut().zip(buffer[..r.len].chunks(PAGE)) {
                if page.as_ref() != data {
                    *page = Arc::from(data);
                }
            }
        }
        let capture_us = capture_start.elapsed().as_micros() as u64;
        let start = Instant::now();
        // SAFETY: All original allocations and task identities are still live.
        unsafe {
            install(first, &wrong);
        }
        let restore_us = start.elapsed().as_micros() as u64;
        drop(live);
        if differences(memory, first, &mut buffer)? != (vec![], 0) {
            return Err("prediction rewind mismatch");
        }
        let mut poll = poll;
        let mut total = 0;
        for (next, births) in self.history.frames.iter().zip(&self.births).skip(1) {
            let start = Instant::now();
            poll.advance(next.round.inputs);
            self.tick(base, registry, &poll, births)?;
            let micros = start.elapsed().as_micros() as u64;
            total += micros;
            let (diff, draw) = differences(memory, next, &mut buffer)?;
            report(
                json!({"event":"replayed","frame":next.frame(),"us":micros,"differences":diff,"sprite_words":draw}),
            );
            if !diff.is_empty() {
                return Err("state diverged");
            }
        }
        report(
            json!({"event":"corrected","ticks":MAX_REWIND,"predicted_capture_us":capture_us,"restore_us":restore_us,"simulation_us":total,"corrected_x":positions(&|addr|word(memory,addr))}),
        );
        Ok(())
    }
    fn tick(
        &self,
        base: usize,
        registry: &Mutex<Allocations>,
        poll: &Poll,
        births: &[u64],
    ) -> Result<()> {
        spawns::begin(births)?;
        // SAFETY: Fixed per-player buffers in the checked v1.10c module.
        unsafe {
            apply_input(base, poll);
        }
        for task in &self.tasks {
            if task.priority == 21 {
                // Poll advances the gameplay clocks for both sides. The
                // last instructions of 0x150130 advance a separate timer.
                unsafe {
                    let tick = (task.owner + 0x1d4) as *mut i32;
                    if tick.read() >= 0 {
                        tick.write(tick.read().wrapping_add(1));
                    }
                }
                continue;
            }
            // SAFETY: The schedule requires the exact original cdecl
            // callbacks in order, with the same live argument objects.
            let result = unsafe {
                let callback =
                    std::mem::transmute::<usize, unsafe extern "C" fn(usize) -> i32>(task.callback);
                callback(task.owner)
            };
            if result != 1 {
                report(json!({"event":"task_result","priority":task.priority,"code":result}));
                return Err("task requested a control flow change");
            }
            if registry
                .lock()
                .map_err(|_| "registry unavailable")?
                .sequence()
                != self.generation
            {
                return Err("replay changed allocation lifetimes");
            }
        }
        // The draw callback at 0x11af00 also advances the timer
        // used by the gameplay thresholds in 0x11afe0.
        let owner = self
            .tasks
            .iter()
            .find(|t| t.priority == 34)
            .ok_or("no stage clock")?
            .owner;
        unsafe {
            let clock = (owner + 0x10) as *mut u32;
            let current = clock.add(1).read();
            clock.write(current);
            clock.add(1).write(current.wrapping_add(1));
            clock
                .add(2)
                .write((f32::from_bits(clock.add(2).read()) + 1.).to_bits());
        }
        spawns::finish()
    }
}

unsafe fn install(old: &Stage, present: &Stage) {
    for (&addr, region) in &old.regions {
        for (i, page) in region.pages.iter().enumerate() {
            let current = &present.regions[&addr].pages[i];
            if !Arc::ptr_eq(page, current) && page != current {
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        page.as_ptr(),
                        (addr + i * PAGE) as *mut u8,
                        page.len(),
                    );
                }
            }
        }
    }
}

unsafe fn apply_input(base: usize, poll: &Poll) {
    for (rva, block) in [
        (layout::P1_INPUT, &poll.current[0]),
        (layout::P2_INPUT, &poll.current[1]),
        (layout::P1_PREVIOUS, &poll.previous[0]),
        (layout::P2_PREVIOUS, &poll.previous[1]),
    ] {
        unsafe {
            std::ptr::copy_nonoverlapping(
                block.words().as_ptr(),
                (base + rva) as *mut u32,
                block.words().len(),
            );
        }
    }
}

// Draw functions 0x146080 and 0x0f49xx copy world coordinates into
// the embedded sprite at +0x50 or +0x18. Only the four rendered vertices,
// sprite origin and tint can differ. Never exclude physics at +0x68c or +0x650.
fn render_word(kind: Kind, offset: usize) -> bool {
    let sprite = match kind {
        Kind::Manager(_, 28) => offset.checked_sub(0x50),
        Kind::Manager(_, 37) if (0x60..0x60 + 2000 * 0x1088).contains(&offset) => {
            ((offset - 0x60) % 0x1088).checked_sub(0x18)
        }
        Kind::Manager(_, 38) if (0x18..0x18 + 316 * 0xcf0).contains(&offset) => {
            let slot = (offset - 0x18) % 0xcf0;
            slot.checked_sub(if slot >= 0x648 { 0x648 } else { 0x14 })
        }
        _ => None,
    };
    matches!(sprite, Some(0x584..0x5b4 | 0x614..0x620 | 0x624))
}

fn differences(
    memory: &impl GameMemory,
    expected: &Stage,
    buffer: &mut Vec<u8>,
) -> Result<(Vec<Value>, usize)> {
    let mut rendered = 0;
    let mut diffs = Vec::new();
    for (&addr, region) in &expected.regions {
        if buffer.len() < region.len {
            buffer.resize(region.len, 0);
        }
        let data = &mut buffer[..region.len];
        if !memory.read(addr, data) {
            return Err("lost allocation");
        }
        let mut changes = vec![];
        let mut count = 0;
        for (i, (a, b)) in data.chunks(PAGE).zip(&region.pages).enumerate() {
            if a == b.as_ref() {
                continue;
            }
            for (j, (a, b)) in a.chunks(4).zip(b.chunks(4)).enumerate() {
                if a != b {
                    if render_word(region.kind, i * PAGE + j * 4) {
                        rendered += 1;
                        continue;
                    }
                    count += 1;
                    if changes.len() < 6 {
                        changes.push(json!([format!("{:x}", i * PAGE + j * 4), a, b]));
                    }
                }
            }
        }
        if count > 0 {
            diffs.push(
                json!({"kind":format!("{:?}",region.kind),"words":count,"actual_expected":changes}),
            );
        }
    }
    Ok((diffs, rendered))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn render_filter_does_not_hide_physics_or_pool_links() {
        let player = Kind::Manager(0, 28);
        assert!(render_word(player, 0x5d8));
        assert!(render_word(player, 0x668));
        assert!(render_word(player, 0x674));
        for offset in [0x68c, 0x690, 0x698, 0x6f0, 0x2070, 0x212c] {
            assert!(!render_word(player, offset));
        }
        let pool = Kind::Manager(1, 37);
        for i in [0, 1, 1999] {
            let slot = 0x60 + i * 0x1088;
            assert!(render_word(pool, slot + 0x59c));
            for offset in [0, 4, 8, 0x650, 0x654, 0x680] {
                assert!(!render_word(pool, slot + offset));
            }
        }
        assert!(!render_word(pool, 0x8156d8));
        let items = Kind::Manager(0, 38);
        assert!(render_word(items, 0xd4b4));
        for offset in [0, 4, 0xc80, 0xc84, 0xcc8, 0xcd0] {
            assert!(!render_word(items, 0x18 + 315 * 0xcf0 + offset));
        }
        assert!(!render_word(Kind::Enemy(0, 1), 0x5d8));
    }

    #[test]
    fn restore_includes_a_prediction_only_page_and_a_short_tail() {
        let round = Round {
            address: 1,
            frame: 1,
            flags: layout::ROUND_ACTIVE,
            inputs: [0, 0],
        };
        let mut data = vec![0u8; PAGE + 12];
        let addr = data.as_mut_ptr() as usize;
        let mut initial = Stage::empty(round);
        initial
            .insert(None, addr, Kind::Manager(0, 28), &data)
            .unwrap();
        data[0x698] = 52;
        data[PAGE + 11] = 66;
        let mut wrong = Stage::empty(round);
        wrong
            .insert(Some(&initial), addr, Kind::Manager(0, 28), &data)
            .unwrap();
        // SAFETY: The vector owns the only destination and has not moved.
        unsafe { install(&initial, &wrong) };
        assert!(data.iter().all(|&x| x == 0));
    }
}
