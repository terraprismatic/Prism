//! Offline native determinism tests. Only the bounded loop can resume after
//! a verified correction. Effects outside the simulation may be duplicated.
use super::*;
use crate::input::Poll;
use crate::probe::report;
use sequence::Sequence;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::sync::Mutex;
use trial::Allocations;
mod animations;
mod attacks;
mod bots;
mod ecl;
mod late;
mod loop_test;
pub(crate) mod network;
pub(super) mod pages;
pub(crate) mod retire;
mod sequence;
pub(crate) mod shake;
pub(crate) mod spawns;
mod world;

const MAX_ATTACKS: usize = 256;

// The two sides occur in game dispatch order. The existing stage capture
// already checks sizes, owners and roots for entries in MANAGERS.
const EXTRA: [(u32, usize, usize); 11] = [
    (14, 0xcc980, animations::LEN),
    (42, 0xcca30, animations::LEN),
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
const ORDER: [u32; 34] = [
    14, 15, 19, 21, 22, 25, 25, 26, 26, 27, 27, 28, 28, 29, 29, 30, 30, 32, 32, 34, 35, 35, 36, 36,
    37, 37, 38, 38, 39, 39, 40, 40, 41, 42,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Task {
    priority: u32,
    callback: usize,
    owner: usize,
    len: usize,
}

fn schedule(memory: &impl GameMemory, base: usize, registry: &Allocations) -> Result<Vec<Task>> {
    read_schedule(memory, base, registry, false)
}

// A forward-only recorder never calls task callbacks itself. Temporary
// tasks and disabled callbacks can coexist with the known stage owners.
fn read_schedule(
    memory: &impl GameMemory,
    base: usize,
    registry: &Allocations,
    recording: bool,
) -> Result<Vec<Task>> {
    let memory = &CaptureReader {
        memory,
        live: registry,
    };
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
        let mut link = [0; 8];
        let mut task = [0; 0x28];
        if !memory.read(node, &mut link) || !memory.read(u32_at(&link, 0), &mut task) {
            return Err("unreadable task");
        }
        node = u32_at(&link, 4);
        let priority = u32_at(&task, 0) as u32;
        if !(14..=42).contains(&priority) {
            continue;
        }
        if ORDER.get(tasks.len()) != Some(&priority) || u32_at(&task, 4) & 2 == 0 {
            report(
                json!({"event":"task_change","expected":ORDER.get(tasks.len()),"priority":priority,"flags":u32_at(&task,4),"callback":u32_at(&task,8).checked_sub(base)}),
            );
            if !recording {
                return Err("different or disabled task");
            }
            if ORDER.get(tasks.len()) != Some(&priority) {
                continue;
            }
        }
        let (_, rva, len) = EXTRA
            .iter()
            .copied()
            .chain(MANAGERS.map(|(_, p, r, l, _)| (p, r, l)))
            .find(|&(p, _, _)| p == priority)
            .ok_or("unknown priority")?;
        let callback = if priority == 22 && shake::enabled() {
            shake::background as *const () as usize
        } else {
            base + rva
        };
        let owner = u32_at(&task, 0x24);
        if u32_at(&task, 8) != callback
            || registry.size(owner) != Some(len)
            || (priority == 42 && tasks.first().is_none_or(|t: &Task| t.owner != owner))
            || (priority != 42 && tasks.iter().any(|t: &Task| t.owner == owner))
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
    late: late::Delivery,
    network: Option<network::Session>,
    score: crate::bridge::Score,
    next_seed: Option<[u32; 4]>,
    knockout_ids: Option<[u32; 2]>,
    order: sequence::Observer,
    progress: loop_test::Progress,
    history: History,
    generation: u64,
    tasks: Vec<Task>,
    births: VecDeque<Vec<u64>>,
    first_wrap: Option<u32>,
    last_combat: Option<Combat>,
    searched: u32,
}

thread_local! {static RUN:RefCell<Run>=RefCell::default();}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Mode {
    Stable,
    Spawn,
    Projectiles,
    Fire,
    Depths,
    Rng,
    Angles,
    Dual,
    Retire,
    Mixed,
    Loop,
    Waves,
    Pressure,
    Late,
    Stream,
    Network(network::Settings),
    Order,
    Sequence,
    Remote,
    Hit,
    Life,
}

impl Mode {
    pub(crate) fn network(self) -> Option<network::Settings> {
        match self {
            Self::Network(settings) => Some(settings),
            _ => None,
        }
    }

    pub(crate) fn is_late(self) -> bool {
        self.network().is_some() || matches!(self, Self::Late | Self::Stream)
    }

    pub(crate) fn repeats(self) -> bool {
        matches!(
            self,
            Self::Loop | Self::Waves | Self::Pressure | Self::Late | Self::Stream
        )
    }

    pub(crate) fn holds_enemies(self) -> bool {
        matches!(
            self,
            Self::Retire
                | Self::Mixed
                | Self::Hit
                | Self::Life
                | Self::Loop
                | Self::Waves
                | Self::Pressure
                | Self::Late
                | Self::Stream
                | Self::Network(_)
                | Self::Sequence
        )
    }
}

// On v1.10c, the collision handler at 0x145ee3 sets state 4. The
// death update calls 0x137750 with the side block from root + 0x2c.
// Keep hit confirmation separate from losing a life (e.g. a last-second bomb).
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
struct Combat {
    state: [u32; 2],
    lives: [i32; 2],
}

impl Combat {
    fn read(memory: &impl GameMemory, base: usize) -> Result<Self> {
        let mut outcome = Self {
            state: [0; 2],
            lives: [0; 2],
        };
        for side in 0..2 {
            let root = base + ROOT + side * STRIDE;
            let player = word(memory, root + 4).ok_or("missing combat player")? as usize;
            let stats = word(memory, root + 0x2c).ok_or("missing combat side")? as usize;
            if stats != base + layout::VERSUS_GLOBALS + side * 0xc8 || player == 0 {
                return Err("unrecognized combat owner");
            }
            outcome.state[side] = word(memory, player + 0x10).ok_or("missing player state")?;
            outcome.lives[side] = word(memory, stats + 0x54).ok_or("missing lives")? as i32;
        }
        Ok(outcome)
    }

    fn event(self, next: Self, mode: Mode) -> bool {
        (0..2).any(|side| match mode {
            Mode::Hit => self.state[side] == 1 && next.state[side] == 4,
            Mode::Life => self.lives[side] > 0 && next.lives[side] == self.lives[side] - 1,
            _ => false,
        })
    }
}

pub(crate) fn observe(
    memory: &impl GameMemory,
    base: usize,
    registry: &Mutex<Allocations>,
    mode: Mode,
) {
    RUN.with(|cell| {
        let Ok(mut run) = cell.try_borrow_mut() else {
            return;
        };
        let round = Round::human_versus(memory, base);
        if mode == Mode::Order {
            if let Some(round) = round.filter(|r| r.frame >= 60)
                && let Err(reason) = run.order.sample(memory, base, round)
            {
                end(Err(reason));
            }
            return;
        }
        if network::between_rounds() {
            crate::native::discard_retired(registry);
            if let Err(reason) = run.resume_round(memory, base) {
                end(Err(reason));
            }
            return;
        }
        let first = mode.network().map_or(420, network::Settings::first_frame);
        let round = round.filter(|r| r.frame >= first);
        if run.network.is_some() && round.is_none() {
            end(Err("network lab left active round"));
        }
        if mode.is_late()
            && let Err(reason) = run.late.check_live(memory, base, round)
        {
            end(Err(reason));
        }
        if mode.repeats() {
            if mode == Mode::Stream && run.searched == 0 {
                run.progress = loop_test::Progress::stream();
            }
            match run.progress.advance(round, crate::native::draw_count()) {
                Err(reason) => end(Err(reason)),
                Ok(Some(event)) => {
                    report(event);
                    if run.progress.done() {
                        end(Ok(()));
                    }
                }
                Ok(None) => {}
            }
        }
        let Some(round) = round else {
            if mode.holds_enemies() {
                crate::native::discard_retired(registry);
            }
            run.history.clear();
            run.late.cancel("left active round");
            run.last_combat = None;
            return;
        };
        // Bound the wait even when every candidate checkpoint is rejected.
        // Count live gameplay ticks across rounds, never menus or pauses.
        run.searched += 1;
        let limit = match mode {
            Mode::Network(settings) => settings.script.ticks() as u32 + 1800,
            Mode::Life => 3600,
            _ => 1800,
        };
        if run.searched > limit {
            report(json!({"event":"replay_end","result":{"Err":format!("no eligible replay window in {limit} gameplay updates")}}));
            std::process::exit(2);
        }
        // Observe even when ownership checks will reject this checkpoint.
        // Only the complete captured history can qualify a replay below.
        if matches!(mode, Mode::Hit | Mode::Life) {
            let combat = Combat::read(memory, base).ok();
            if combat != run.last_combat {
                report(json!({"event":"combat_observed","frame":round.frame,"combat":combat}));
                run.last_combat = combat;
            }
        }
        if let Err(reason) = run.sample(memory, base, registry, round, mode) {
            if mode.network().is_some() {
                report(json!({"event":"network_error","frame":round.frame,"reason":reason}));
                end(Err(reason));
            }
            if mode.holds_enemies() {
                crate::native::discard_retired(registry);
            }
            run.history.clear();
            run.late.cancel(reason);
            if matches!(mode, Mode::Hit | Mode::Life | Mode::Sequence) || round.frame.is_multiple_of(30) {
                report(json!({"event":"replay_skipped","frame":round.frame,"reason":reason}));
            }
        }
    })
}

fn end(result: Result<()>) -> ! {
    report(json!({"event":"replay_end","result":result}));
    std::process::exit(if result.is_ok() { 0 } else { 1 });
}

// Select a source window using the live, pre-draw state. No original
// angles or sprite addresses are saved here or fed to the simulation.
pub(crate) fn before_draw(memory: &impl GameMemory, base: usize) {
    RUN.with_borrow_mut(|run| {
        let Some(last) = run.history.latest() else {
            return;
        };
        if run.network.is_some() || run.first_wrap.is_some() {
            return;
        }
        let manager = run.tasks[0].owner;
        if word(memory, base + 0x1d19bc) == Some(manager as u32)
            && animations::rotations(memory, manager, last, &mut Vec::new(), |_, _| {})
                .is_ok_and(|n| n > 0)
        {
            run.first_wrap = last.frame().checked_add(1);
        }
    })
}

struct TickTrace {
    held: bool,
    effects: Vec<usize>,
    removed: usize,
    rng: Vec<(u32, usize, [u32; 4])>,
    rotations: usize,
}

#[derive(Default, Debug, PartialEq, Eq)]
struct DamageCounts {
    active: usize,
    overflow: usize,
    #[cfg(feature = "trial-replay")]
    shot_callbacks: usize,
    #[cfg(feature = "trial-replay")]
    records: Vec<[u32; 3]>,
    #[cfg(feature = "trial-replay")]
    heap_generations: Vec<(usize, Option<u64>)>,
}

// Priority 27 has 128 inline slots (+0x10..+0x6410). At 0x11ebac
// exhaustion appends a heap node to the same active list. Only those
// extra slots need their own snapshot and deferred release at 0x12041d.
fn capture_overflow(
    stage: &mut Stage,
    prior: Option<&Stage>,
    live: &Allocations,
    root: usize,
) -> Result<DamageCounts> {
    let head = root + 0x6414;
    let mut prev = head;
    let mut link = word(stage, head + 4).ok_or("missing priority 27 list")? as usize;
    let mut counts = DamageCounts::default();
    while link != 0 {
        let addr = link.checked_sub(4).ok_or("invalid priority 27 link")?;
        if counts.active == 128 + MAX_ATTACKS {
            return Err("priority 27 list too long");
        }
        counts.active += 1;
        if (root + 0x10..root + 0x6410).contains(&addr) {
            if !(addr - root - 0x10).is_multiple_of(0xc8) {
                return Err("unaligned priority 27 slot");
            }
        } else {
            let mut data = [0; 0xc8];
            if live.is_array(addr)
                || !live.reader(addr, data.len())?.read(addr, &mut data)
                || u32_at(&data, 0) != 0x1000000
                || u32_at(&data, 0x90) & 0x1000000 == 0
            {
                return Err("invalid priority 27 overflow");
            }
            stage.insert(prior, addr, Kind::Core("manager_27_overflow"), &data)?;
            counts.overflow += 1;
            #[cfg(feature = "trial-replay")]
            if crate::native::tracing_damage() {
                counts
                    .heap_generations
                    .push((u32_at(&data, 0x90), live.born(addr)));
            }
        }
        if word(stage, link) != Some(addr as u32)
            || word(stage, link + 8) != Some(prev as u32)
            || word(stage, link + 12) != Some(head as u32)
        {
            return Err("invalid priority 27 list");
        }
        #[cfg(feature = "trial-replay")]
        if word(stage, addr + 0xb8) == Some(1) {
            counts.shot_callbacks += 1;
        }
        #[cfg(feature = "trial-replay")]
        if crate::native::tracing_damage() {
            counts.records.push([
                word(stage, addr + 0x90).ok_or("missing damage ID")?,
                word(stage, addr + 0xb8).ok_or("missing damage callback")?,
                word(stage, addr + 0x14).ok_or("missing damage flags")?,
            ]);
        }
        prev = link;
        link = word(stage, link + 4).ok_or("missing priority 27 link")? as usize;
    }
    if word(stage, head + 16) != Some(prev as u32) {
        return Err("invalid priority 27 tail");
    }
    Ok(counts)
}

fn capture_world(
    stage: &mut Stage,
    prior: Option<&Stage>,
    memory: &impl GameMemory,
    live: &Allocations,
    root: usize,
    scratch: &mut [u8],
) -> Result<()> {
    // Priority 34 updates three linked object lists. The list heads live
    // in the task allocation but their payloads are separate allocations.
    for (head, node_offset, len, name) in [
        (0x3c, 0x50, 0x78, "world_1"),
        (0x64, 0x94, 0x6ec, "world_2"),
        (0x8c, 0x40, 0xa0, "world_3"),
    ] {
        let mut link = word(stage, root + head).ok_or("missing world list")? as usize;
        let mut previous = root + head - 4;
        let mut count = 0;
        while link != 0 {
            let address = link.checked_sub(node_offset).ok_or("bad world link")?;
            let data = &mut scratch[..len];
            // Priority 34 effects can outnumber enemies during chains.
            // Keep a separate traversal bound and verify every link.
            if count == 2048
                || live.size(address) != Some(len)
                || !memory.read(address, data)
                || u32_at(data, node_offset) != address
                || u32_at(data, node_offset + 8) != previous
            {
                report(json!({"event":"world_list_error","list":name,"count":count,
                    "expected":len,"registered":live.size(address)}));
                return Err(name);
            }
            stage.insert(prior, address, Kind::Core(name), data)?;
            previous = link;
            link = u32_at(data, node_offset + 4);
            count += 1;
        }
    }
    Ok(())
}

// Use the locked registry for complete allocations and the embedded
// update-list nodes at +0x14. Unknown addresses (including image globals)
// still use the checked process reader. No pointers are cached across ticks.
struct CaptureReader<'a, M> {
    memory: &'a M,
    live: &'a Allocations,
}
impl<M: GameMemory> GameMemory for CaptureReader<'_, M> {
    fn read(&self, address: usize, bytes: &mut [u8]) -> bool {
        if bytes.len() >= ecl::NODE
            && let Ok(reader) = self.live.reader(address, bytes.len())
        {
            return reader.read(address, bytes);
        }
        if bytes.len() == 8
            && let Some(entry) = address.checked_sub(0x14)
            && let Ok(reader) = self.live.reader(entry, 0x28)
        {
            return reader.read(address, bytes);
        }
        self.memory.read(address, bytes)
    }
}

fn read_stage(
    memory: &impl GameMemory,
    base: usize,
    round: Round,
    prior: Option<&Stage>,
    tasks: &[Task],
    live: &Allocations,
    scratch: &mut Vec<u8>,
) -> Result<Stage> {
    let memory = &CaptureReader { memory, live };
    let mut stage = capture_stage(
        memory,
        base,
        round,
        prior,
        scratch,
        |stage, addr, kind, len| {
            if matches!(kind, Kind::Enemy(..)) {
                #[cfg(not(feature = "enemy-arena"))]
                return Ok(false);
                #[cfg(feature = "enemy-arena")]
                if live.enemy_owner(addr)?.is_none() {
                    return Ok(false);
                }
            }
            let Some(old) = prior.and_then(|s| s.regions.get(&addr)) else {
                return Ok(false);
            };
            if old.kind != kind || old.len != len || live.is_array(addr) {
                return Err("projectile pool replaced");
            }
            stage.check_region(addr, len)?;
            let mut region = old.clone();
            let reader = live.reader(addr, len)?;
            let mut changed = 0;
            let mut compare = |i: usize| -> Result<()> {
                let page = &region.pages[i];
                if !reader.same_bytes(i * PAGE, page)? {
                    let size = page.len();
                    region.pages[i] = pages::read(&reader, addr + i * PAGE, size)?;
                    changed += size;
                }
                Ok(())
            };
            if let Some(pool) = live.pools.get(&addr) {
                let prior = prior.ok_or("missing watched checkpoint")?;
                for i in pool.changes(prior, stage)? {
                    compare(i)?;
                }
            } else {
                for i in 0..len.div_ceil(PAGE) {
                    compare(i)?;
                }
            }
            stage.bytes += len;
            stage.fresh_bytes += changed;
            stage.regions.insert(addr, region);
            Ok(true)
        },
    )?;
    if crate::native::network_lab()
        && let Some(last) = prior
    {
        stage.update = last.update.checked_add(1).ok_or("update overflow")?;
    }
    let recording = crate::native::duel_recording();
    if !recording {
        ecl::capture(&mut stage, prior, memory, live)?;
    }
    // The stage script stores a 41-entry wave table at 0x104c30.
    // 0x104921 loads from it into the first shared variable. ECL
    // resolves all four variable addresses at 0xfd63b..0xfd659.
    let mut script = [0; (41 + 4) * 4];
    let script_addr = base + 0x2374f0;
    if !memory.read(script_addr, &mut script) {
        return Err("unreadable enemy script globals");
    }
    stage.insert(prior, script_addr, Kind::Core("enemy_script"), &script)?;
    for (index, t) in tasks.iter().enumerate() {
        // Forward recording never restores presentation or script heaps.
        // Only the attack and laser managers supplement the core snapshot.
        if recording && !matches!(t.priority, 29 | 36) {
            continue;
        }
        if t.priority == 14 {
            if word(memory, base + 0x1d19bc) != Some(t.owner as u32) {
                return Err("unknown animation owner");
            }
            animations::capture(&mut stage, prior, memory, t.owner, live, scratch)?;
            continue;
        }
        if t.priority == 42 {
            continue;
        }
        if let Some(r) = stage.regions.get(&t.owner) {
            if r.len != t.len {
                return Err("task length changed");
            }
            continue;
        }
        let data = &mut scratch[..t.len];
        if !memory.read(t.owner, data) {
            return Err("unreadable auxiliary task");
        }
        let side = usize::from(index > 0 && ORDER[index - 1] == t.priority);
        stage.insert(prior, t.owner, Kind::Manager(side, t.priority), data)?;
    }
    if crate::native::trial_bridge() {
        world::capture_cards(&mut stage, prior, base, live)?;
    }
    if recording {
        attacks::capture(&mut stage, prior, base, live)?;
        return Ok(stage);
    }
    for task in tasks.iter().filter(|t| t.priority == 27) {
        let _counts = capture_overflow(&mut stage, prior, live, task.owner)?;
        #[cfg(feature = "trial-replay")]
        if crate::native::network_lab() {
            let mut population = json!({"event":"damage_population","update":stage.update,"frame":stage.frame(),
                "side":word(&stage, task.owner + 0x647c),"active":_counts.active,
                "overflow":_counts.overflow,"shot_callbacks":_counts.shot_callbacks});
            // Keep detailed samples near capacity and throughout heap lifetimes.
            if !_counts.records.is_empty() && (_counts.active >= 96 || _counts.overflow > 0) {
                population["records"] = json!(_counts.records);
            }
            if !_counts.heap_generations.is_empty() {
                population["heap_generations"] = json!(_counts.heap_generations);
            }
            report(population);
        }
    }
    // Priority 30 owns a separate character-specific field. Bullet
    // collision at 0xf520d dispatches through it (0xe78e0). Reimu's
    // callback at 0x16f10 reads the center and radius at +18/+1c/+9c.
    for task in tasks.iter().filter(|t| t.priority == 30) {
        let field = word(&stage, task.owner + 0x8c).ok_or("missing field link")? as usize;
        attacks::capture_field(&mut stage, prior, base, live, field)?;
    }
    let scenery = tasks
        .iter()
        .find(|t| t.priority == 22)
        .ok_or("no background task")?
        .owner;
    animations::background(&mut stage, prior, memory, scenery, live, scratch)?;
    let root = tasks
        .iter()
        .find(|t| t.priority == 34)
        .ok_or("no world task")?
        .owner;
    capture_world(&mut stage, prior, memory, live, root, scratch)?;
    if crate::native::network_lab() {
        attacks::capture(&mut stage, prior, base, live)?;
        animations::capture_meshes(&mut stage, prior, base, live, scratch)?;
        shake::capture(&mut stage, prior, memory)?;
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
    Ok(stage)
}

fn rebase_pools(
    stage: &Stage,
    live: &Allocations,
    manager: usize,
    updates: usize,
) -> Result<usize> {
    if let Some(pool) = live.pools.get(&manager) {
        if live.size(manager) != Some(animations::LEN) {
            return Err("invalid watched animation manager");
        }
        pool.rebase(stage, updates)?;
    }
    let mut count = 0;
    for (&addr, region) in &stage.regions {
        if matches!(region.kind, Kind::Manager(_, 37 | 38))
            && let Some(pool) = live.pools.get(&addr)
        {
            if live.size(addr) != Some(region.len) {
                return Err("invalid watched allocation");
            }
            pool.rebase(stage, updates)?;
            count += 1;
        }
    }
    Ok(count)
}

impl Run {
    fn sample(
        &mut self,
        memory: &impl GameMemory,
        base: usize,
        registry: &Mutex<Allocations>,
        round: Round,
        mode: Mode,
    ) -> Result<()> {
        let capture_start = Instant::now();
        let mut live = registry.lock().map_err(|_| "registry unavailable")?;
        let recording = mode.network().is_some_and(|s| s.records_duel());
        // Validate before a repeated counter can clear history and orphan
        // retained allocations. The first poll establishes the session clock.
        if let Some(session) = &self.network {
            session.check_next(round.frame, recording)?;
        }
        let tasks = read_schedule(memory, base, &live, recording)?;
        let spawning = mode != Mode::Stable;
        if (!spawning && self.generation != live.sequence())
            || self.tasks != tasks
            || self.history.latest().is_some_and(|s| {
                (self.network.is_none() && s.frame().checked_add(1) != Some(round.frame))
                    || s.round.address != round.address
            })
        {
            self.history.clear();
        }
        self.tasks = tasks;
        let prior = self.history.frames.back();
        let mut stage = read_stage(
            memory,
            base,
            round,
            prior,
            &self.tasks,
            &live,
            &mut self.history.scratch,
        )?;
        if prior.is_none() && mode.network().is_some() {
            if !recording {
                animations::reserve_session(
                    &mut stage,
                    memory,
                    self.tasks[0].owner,
                    &mut self.history.scratch,
                )?;
            }
            if rebase_pools(&stage, &live, self.tasks[0].owner, 1)? != 4 {
                return Err("expected four dedicated projectile pools");
            }
        }
        if recording {
            // No speculative allocation lifetime checks or rollback writes.
            if self.history.frames.len() >= 2 {
                pages::discard(self.history.frames.pop_front().unwrap());
            }
            self.history.push(stage);
            drop(live);
            return self.network_update(
                memory,
                base,
                registry,
                mode.network().unwrap(),
                capture_start,
            );
        }
        let script_addr = base + 0x2374f0;
        let capture_us = capture_start.elapsed().as_micros() as u64;
        if round.frame.is_multiple_of(240) {
            report(
                json!({"event":"replay_search","combat":Combat::read(&stage,base).ok(),"frame":round.frame,"sprite_groups":animations::block_count(&stage),"capture_us":capture_us,"inputs":round.inputs,"searched":self.searched,"first_wrap":self.first_wrap,"retained_frames":self.history.frames.len(),"enemies":stage.enemies,"bullets":stage.bullets}),
            );
        }
        let births = if let Some(previous) = prior {
            if mode.is_late() && !previous.same_roots(&stage) {
                let changed = |a: &Stage, b: &Stage| {
                    a.regions
                        .iter()
                        .filter(|&(addr, r)| {
                            !matches!(r.kind, Kind::Enemy(..)) && !b.regions.contains_key(addr)
                        })
                        .map(|(_, r)| format!("{:?}", r.kind))
                        .collect::<Vec<_>>()
                };
                report(json!({"event":"late_owners","frame":round.frame,
                    "added":changed(&stage,previous),"lost":changed(previous,&stage)}));
            }
            let serials = spawns::transition(previous, &stage, self.generation, &live, mode)?;
            if mode.holds_enemies() {
                retire::capture(Some(previous), &stage, &live)?;
            }
            serials
        } else {
            if mode.holds_enemies() {
                retire::capture(None, &stage, &live)?;
            }
            self.births.clear();
            self.first_wrap = None;
            Vec::new()
        };
        self.generation = live.sequence();
        if mode.network().is_some() && self.history.frames.len() == MAX_REWIND + 1 {
            pages::discard(self.history.frames.pop_front().unwrap());
        }
        self.history.push(stage);
        let rewind = if mode.repeats() {
            self.progress.depth()
        } else {
            MAX_REWIND
        };
        self.births.push_back(births);
        while self.history.frames.len() > rewind + 1 {
            self.history.frames.pop_front();
        }
        while self.births.len() > self.history.frames.len() {
            self.births.pop_front();
        }
        if mode.holds_enemies() {
            let expired = retire::collect(&mut live, Some(&self.history.frames))?;
            self.generation = live.sequence();
            // SAFETY: The game has already unlinked and destroyed these
            // actors. No retained snapshot can reach them after this push.
            unsafe { crate::native::release_retired(expired) };
        }
        if let Some(settings) = mode.network() {
            drop(live);
            return self.network_update(memory, base, registry, settings, capture_start);
        }
        let spawn_count: usize = self.births.iter().skip(1).map(Vec::len).sum();
        if mode.is_late()
            && !self.late.due(
                round,
                self.history.frames.len(),
                rewind,
                self.progress.ready(round.frame),
                crate::native::draw_count(),
            )?
        {
            return Ok(());
        }
        if self.history.frames.len() != rewind + 1
            || (mode.repeats() && !self.progress.ready(round.frame))
            || (matches!(
                mode,
                Mode::Spawn | Mode::Mixed | Mode::Waves | Mode::Pressure
            ) && spawn_count == 0)
            || (matches!(
                mode,
                Mode::Angles | Mode::Dual | Mode::Remote | Mode::Retire
            ) && spawn_count != 0)
            || spawn_count > 64
        {
            return Ok(());
        }
        // Exactly rewind + 1 entries were required above.
        let from = self.history.frames.front().ok_or("missing initial state")?;
        let present = self.history.frames.back().ok_or("missing present")?;
        let mut removals = Vec::new();
        if mode.holds_enemies() {
            for (a, b) in self
                .history
                .frames
                .iter()
                .zip(self.history.frames.iter().skip(1))
            {
                removals.push(retire::removed(a, b)?.len());
            }
            if mode == Mode::Retire && !removals[..4].iter().any(|&n| n != 0) {
                return Ok(());
            }
            if mode == Mode::Mixed && !removals.iter().any(|&n| n != 0) {
                return Ok(());
            }
        }
        let mut waves = Vec::new();
        if mode == Mode::Sequence {
            for sample in &self.history.frames {
                waves.push(Sequence::read(sample, base)?);
            }
            if !waves
                .windows(2)
                .take(4)
                .any(|w| w[0].advancing_side(w[1]).is_some())
            {
                return Ok(());
            }
        }
        let mut combat = Vec::new();
        if matches!(mode, Mode::Hit | Mode::Life) || mode.repeats() {
            for sample in &self.history.frames {
                combat.push(Combat::read(sample, base)?);
            }
            if mode.repeats() && !mode.is_late() {
                if mode == Mode::Pressure
                    && self.history.frames.iter().any(|s| s.round.inputs[1] != 0)
                {
                    return Ok(());
                }
                // Predict only P2 moving left. Avoid windows where P2 is
                // immobilised or already moving in the predicted direction.
                if combat.iter().any(|c| c.state[1] != 1)
                    || self
                        .history
                        .frames
                        .iter()
                        .any(|s| s.round.inputs[1] & 0xc0 != 0)
                {
                    return Ok(());
                }
            } else if !mode.is_late() && !combat.windows(2).take(4).any(|w| w[0].event(w[1], mode))
            {
                return Ok(());
            }
        }
        if mode == Mode::Remote {
            // P1 is remote. Require a real release/reversal so repeating
            // the last known direction produces a measurable correction.
            let dir = from.round.inputs[0] & 0xc0;
            if !matches!(dir, 0x40 | 0x80)
                || !self
                    .history
                    .frames
                    .iter()
                    .skip(1)
                    .take(4)
                    .any(|s| s.round.inputs[0] & 0xc0 != dir)
            {
                return Ok(());
            }
        }
        if mode == Mode::Angles {
            if self.first_wrap.is_some_and(|frame| frame <= from.frame()) {
                self.first_wrap = None;
            }
            if self.first_wrap.is_none_or(|frame| frame > from.frame() + 4) {
                return Ok(());
            }
        }
        if mode == Mode::Dual
            && (from.enemies.contains(&0)
                || self
                    .history
                    .frames
                    .iter()
                    .any(|stage| stage.round.inputs != [0, 0]))
        {
            return Ok(());
        }
        if mode == Mode::Rng {
            let initial = Round::rng(from, base).ok_or("missing initial RNG")?;
            if !self
                .history
                .frames
                .iter()
                .skip(1)
                .take(4)
                .any(|f| Round::rng(f, base).is_some_and(|now| now[2] != initial[2]))
            {
                return Ok(());
            }
        }
        if matches!(mode, Mode::Fire | Mode::Depths)
            && !self
                .history
                .frames
                .iter()
                .skip(1)
                .take(if mode == Mode::Depths { 4 } else { MAX_REWIND })
                .any(|s| s.round.inputs.iter().any(|w| w & 1 != 0))
        {
            return Ok(());
        }
        if (!spawning && from.enemies.contains(&0))
            || (mode == Mode::Projectiles && from.bullets == [0, 0])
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
        let mut poll = capture(from, base, from.round, self.tasks[1].owner)
            .and_then(|s| s.poll())
            .ok_or("invalid initial poll")?;
        for next in self.history.frames.iter().skip(1) {
            poll.advance(next.round.inputs);
            if capture(next, base, next.round, self.tasks[1].owner)
                .and_then(|s| s.poll())
                .as_ref()
                != Some(&poll)
            {
                return Err("input replay preflight failed");
            }
        }
        if !matches_checkpoint(memory, present, &mut self.history.scratch) {
            return Err("current bytes changed");
        }
        if mode.holds_enemies() {
            retire::start(&self.history.frames, &live)?;
        }
        if mode.is_late() {
            drop(live);
            // From here any failure is fatal, including validation of the
            // corrected branch. Never resume a partially rewound match.
            if let Err(reason) = self.deliver(
                memory,
                base,
                registry,
                capture_start,
                late::Inputs::Pulse(&combat),
            ) {
                end(Err(reason));
            }
            return Ok(());
        }
        report(json!({
            "event":"replay_begin", "mode":format!("{mode:?}"),
            "combat":combat, "waves":waves, "removals":removals, "spawns":spawn_count,
            "births":self.births.iter().skip(1).map(Vec::len).collect::<Vec<_>>(),
            "script_changes":self.history.frames.iter().skip(1).filter(|f| {
                !SharedPage::ptr_eq(&from.regions[&script_addr].pages[0], &f.regions[&script_addr].pages[0])
            }).count(),
            "frame":round.frame, "from":from.frame(), "sprite_groups":animations::block_count(from),
            "effect_bytes":from.regions.values().filter(|r|r.kind==Kind::Core("background_effect")).map(|r|r.len).collect::<Vec<_>>(),
            "sprite_effect_bytes":from.regions.values().filter(|r|matches!(r.kind,Kind::Core("sprite_effect")|Kind::SpriteEffect(..))).map(|r|r.len).collect::<Vec<_>>(),
            "ecl_contexts":ecl::count(from),
            "bytes":from.bytes, "enemies":from.enemies, "bullets":from.bullets,
            "inputs":self.history.frames.iter().map(|f|f.round.inputs).collect::<Vec<_>>()
        }));
        // SAFETY: Only version-checked globals and exact live allocations
        // captured at a serial update boundary can be written here.
        if mode.holds_enemies() {
            // Missing enemies have verified, retained game storage. Their
            // bytes are absent from present, so scan all current pages.
            // A failure after the first write must never return to gameplay.
            if let Err(reason) = unsafe { restore_current(memory, from, &mut vec![]) } {
                report(json!({"event":"replay_end","result":{"Err":reason}}));
                std::process::exit(1);
            }
        } else {
            unsafe { install(from, present) };
        }
        drop(live);
        let depths: &[usize] = if mode.repeats() {
            std::slice::from_ref(&rewind)
        } else if matches!(
            mode,
            Mode::Depths
                | Mode::Rng
                | Mode::Angles
                | Mode::Dual
                | Mode::Retire
                | Mode::Mixed
                | Mode::Sequence
                | Mode::Remote
                | Mode::Hit
                | Mode::Life
        ) {
            &[4, 5, 6, 7, 8]
        } else {
            &[MAX_REWIND]
        };
        let result = depths.iter().enumerate().try_for_each(|(index, &depth)| {
            if index > 0 {
                let live = registry.lock().map_err(|_| "registry unavailable")?;
                if live.sequence() != self.generation
                    || schedule(memory, base, &live)? != self.tasks
                {
                    return Err("stage changed between passes");
                }
                check_prediction(
                    memory,
                    base,
                    &self.history.frames[depths[index - 1]],
                    self.tasks[0].owner,
                    None,
                )?;
                // SAFETY: Each pass starts from the same verified checkpoint.
                unsafe {
                    restore_current(memory, from, &mut vec![])?;
                }
            }
            self.replay(memory, base, registry, depth, mode)
        });
        if !mode.repeats() || result.is_err() {
            end(result);
        }
        // Never propagate errors to the preflight skip path after a write.
        if let Err(reason) = self
            .resume(memory, base, registry, present)
            .and_then(|()| self.progress.arm(round, crate::native::draw_count()))
        {
            end(Err(reason));
        }
        Ok(())
    }

    fn resume(
        &self,
        memory: &impl GameMemory,
        base: usize,
        registry: &Mutex<Allocations>,
        present: &Stage,
    ) -> Result<()> {
        let live = registry.lock().map_err(|_| "registry unavailable")?;
        if live.sequence() != self.generation || schedule(memory, base, &live)? != self.tasks {
            return Err("stage changed before resume");
        }
        check_prediction(memory, base, present, self.tasks[0].owner, None)?;
        // Every replayed tick has already passed the simulation comparison.
        // The original renderer's scratch values are only valid for this
        // exact verified timeline. Reject any new simulation difference.
        let mut scratch = Vec::new();
        let patches = renderer_changes(memory, present, &mut scratch)?;
        for (address, value) in patches {
            // SAFETY: On the owner thread with verified live extents. Only
            // bytes classified as renderer differences are in this list.
            unsafe { (address as *mut u8).write(value) };
        }
        if differences(memory, present, &mut scratch)? != (vec![], 0, 0) {
            return Err("incomplete renderer restoration");
        }
        retire::resume(&self.history.frames, &live)
    }

    fn replay(
        &self,
        memory: &impl GameMemory,
        base: usize,
        registry: &Mutex<Allocations>,
        depth: usize,
        mode: Mode,
    ) -> Result<()> {
        let first = self.history.frames.front().ok_or("missing initial frame")?;
        let mut buffer = Vec::new();
        if differences(memory, first, &mut buffer)? != (vec![], 0, 0) {
            return Err("restore mismatch");
        }
        let poll = capture(first, base, first.round, self.tasks[1].owner)
            .and_then(|s| s.poll())
            .ok_or("invalid restored poll")?;
        let present = self
            .history
            .frames
            .get(depth)
            .ok_or("missing target frame")?;
        let players = [layout::P1_ROOT, layout::P2_ROOT]
            .map(|offset| word(first, base + offset).unwrap() as usize);
        let positions = |data: &dyn Fn(usize) -> Option<u32>| {
            players.map(|p| data(p + 0x698).map(|x| x as i32))
        };
        let expected = positions(&|addr| word(present, addr));
        let mut predicted = poll.clone();
        let wrong = if mode == Mode::Dual {
            [0x81, 0x41]
        } else {
            [0x80, 0x40]
        };
        let mut predicted_removals = 0;
        let mut predicted_words = Vec::with_capacity(depth);
        let mut prediction = if mode.repeats() {
            spawns::predict()?;
            let live = registry.lock().map_err(|_| "registry unavailable")?;
            retire::begin(first, &live)?;
            Some(retire::Prediction::new(first, base)?)
        } else {
            None
        };
        let mut predicted_only = Vec::new();
        let mut corrected_only = Vec::new();
        for (index, births) in self.births.iter().skip(1).take(depth).enumerate() {
            let inputs = self.history.frames[index + 1].round.inputs;
            let words = match mode {
                Mode::Remote => [first.round.inputs[0], inputs[1]],
                Mode::Pressure => [inputs[0], 0x41],
                Mode::Retire | Mode::Mixed | Mode::Loop | Mode::Waves | Mode::Sequence => {
                    [inputs[0], 0x40]
                }
                _ => wrong,
            };
            predicted_words.push(words);
            predicted.advance(words);
            if let Some(roster) = &mut prediction {
                // Pressure tests run the prediction without any knowledge
                // of the original constructor sequence or storage slots.
                let tape: &[u64] = if mode == Mode::Pressure { &[] } else { births };
                self.tick(base, registry, &predicted, tape, self.generation)?;
                let live = registry.lock().map_err(|_| "registry unavailable")?;
                if live.sequence() != self.generation {
                    return Err("prediction changed enemy storage");
                }
                let removed = roster.advance(memory, base, &live)?;
                let expected =
                    retire::removed(&self.history.frames[index], &self.history.frames[index + 1])?;
                predicted_only.push(removed.difference(&expected).count());
                corrected_only.push(expected.difference(&removed).count());
                predicted_removals += removed.len();
            } else {
                predicted_removals += self
                    .step(base, registry, &predicted, births, index, mode)?
                    .removed;
            }
        }
        let branch = if mode.repeats() {
            spawns::end_prediction()?
        } else {
            Default::default()
        };
        let actual = positions(&|addr| word(memory, addr));
        let held = [layout::P1_INPUT, layout::P2_INPUT].map(|rva| word(memory, base + rva));
        report(
            json!({"event":"prediction","extra_spawns":branch.extra.len(),"skipped_spawns":branch.skipped.len(),
                "independent_spawns":mode == Mode::Pressure,
                "extra_removals":predicted_only,"skipped_removals":corrected_only,
                "combat":Combat::read(memory,base).ok(),"predicted_words":predicted_words,"removed":predicted_removals,"depth":depth,"predicted_x":actual,"expected_x":expected,"predicted_inputs":held}),
        );
        if matches!(
            mode,
            Mode::Remote
                | Mode::Retire
                | Mode::Mixed
                | Mode::Loop
                | Mode::Waves
                | Mode::Pressure
                | Mode::Sequence
        ) {
            let remote = usize::from(mode != Mode::Remote);
            if actual[remote] == expected[remote] || actual[1 - remote] != expected[1 - remote] {
                return Err("one-sided correction did not isolate the remote player");
            }
        }
        if mode == Mode::Dual
            && (held != wrong.map(Some) || (0..2).any(|i| actual[i] == expected[i]))
        {
            return Err("dual prediction did not change both players");
        }
        if actual.contains(&None) || actual == expected {
            return Err("no movement correction exercised");
        }
        // Recapture the divergent timeline. Pages that never changed on
        // the original timeline can still require restoration here.
        let live = registry.lock().map_err(|_| "registry unavailable")?;
        if live.sequence() != self.generation || schedule(memory, base, &live)? != self.tasks {
            return Err("prediction changed ownership");
        }
        // Even when no tracked allocator calls occurred, a prediction can
        // unlink an enemy or stage object. Never write through those stale
        // references or use a predicted branch that left the captured pool.
        if branch
            .skipped
            .iter()
            .any(|addr| first.regions.contains_key(addr) || live.size(*addr) != Some(ENEMY_LEN))
        {
            return Err("missing detached spawn storage");
        }
        check_prediction(
            memory,
            base,
            present,
            self.tasks[0].owner,
            prediction.as_ref(),
        )?;
        let start = Instant::now();
        // SAFETY: All original allocations and task identities are still live.
        let restored_bytes = unsafe { restore_current(memory, first, &mut buffer)? };
        let restore_us = start.elapsed().as_micros() as u64;
        drop(live);
        if differences(memory, first, &mut buffer)? != (vec![], 0, 0) {
            return Err("prediction rewind mismatch");
        }
        let mut poll = poll;
        let mut total = 0;
        let mut rotations = 0;
        for (index, (next, births)) in self
            .history
            .frames
            .iter()
            .zip(&self.births)
            .skip(1)
            .take(depth)
            .enumerate()
        {
            let start = Instant::now();
            poll.advance(next.round.inputs);
            let trace = self.step(base, registry, &poll, births, index, mode)?;
            let micros = start.elapsed().as_micros() as u64;
            total += micros;
            rotations += trace.rotations;
            let (diff, draw, visibility) = differences(memory, next, &mut buffer)?;
            let wave = if mode == Mode::Sequence {
                let actual = Sequence::read(memory, base)?;
                let expected = Sequence::read(next, base)?;
                if actual != expected {
                    report(
                        json!({"event":"sequence_mismatch","frame":next.frame(),"expected":expected,"actual":actual}),
                    );
                    return Err("incorrect wave progress");
                }
                Some(actual)
            } else {
                None
            };
            let combat = Combat::read(memory, base).ok();
            if (matches!(mode, Mode::Hit | Mode::Life) || mode.repeats())
                && combat != Some(Combat::read(next, base)?)
            {
                report(json!({"event":"combat_mismatch","frame":next.frame(),"actual":combat}));
                return Err("incorrect hit or life state");
            }
            report(
                json!({"event":"replayed","wave":wave,"combat":combat,"spawned":births.len(),"removed":trace.removed,"frame":next.frame(),"us":micros,"differences":diff,"draw_words":draw,"visibility_bits":visibility,"rng_updates":trace.rng,"rotations":trace.rotations}),
            );
            if !diff.is_empty() {
                return Err("state diverged");
            }
        }
        if self.first_wrap.is_some() && rotations == 0 {
            return Err("missing child rotation update");
        }
        report(
            json!({"event":"corrected","ticks":depth,"restored_bytes":restored_bytes,"restore_us":restore_us,"simulation_us":total,"corrected_x":positions(&|addr|word(memory,addr))}),
        );
        Ok(())
    }
    fn step(
        &self,
        base: usize,
        registry: &Mutex<Allocations>,
        poll: &Poll,
        births: &[u64],
        index: usize,
        mode: Mode,
    ) -> Result<TickTrace> {
        if !mode.holds_enemies() {
            return self.tick(base, registry, poll, births, self.generation);
        }
        let before = &self.history.frames[index];
        let after = &self.history.frames[index + 1];
        {
            let live = registry.lock().map_err(|_| "registry unavailable")?;
            retire::begin(before, &live)?;
        }
        let mut trace = self.tick(base, registry, poll, births, self.generation)?;
        let live = registry.lock().map_err(|_| "registry unavailable")?;
        trace.removed = retire::finish(before, after, &live)?;
        Ok(trace)
    }

    fn tick(
        &self,
        base: usize,
        registry: &Mutex<Allocations>,
        poll: &Poll,
        births: &[u64],
        generation: u64,
    ) -> Result<TickTrace> {
        spawns::begin(births)?;
        // Log the exact task where a random stream advances. A later pass
        // can consume a different number of values with identical inputs.
        // Never substitute recorded RNG words into a replayed tick.
        let rng = || {
            layout::RNG_WORDS.map(|rva| {
                // SAFETY: Aligned, image-relative globals of the verified build.
                unsafe { ((base + rva) as *const u32).read_volatile() }
            })
        };
        let mut previous = rng();
        let mut rng_trace = Vec::new();
        // SAFETY: Fixed per-player buffers in the checked v1.10c module.
        let device = self.network.as_ref().map(|_| poll.device_only());
        let mut held = false;
        unsafe {
            apply_input(base, device.as_ref().unwrap_or(poll));
        }
        for (index, task) in self.tasks.iter().enumerate() {
            if task.priority == 21 {
                // Poll advances the gameplay clocks for both sides. The
                // last instructions of 0x150130 advance a separate timer.
                unsafe {
                    if device.is_some() {
                        apply_input(base, poll);
                    }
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
            let current = rng();
            if current != previous {
                rng_trace.push((task.priority, index, current));
                previous = current;
            }
            // 0x116ab0 ends this dispatch before gameplay clocks advance.
            // Only accept the cut-in branch with the native timer in range.
            if task.priority == 19 && result == 3 && device.is_some() {
                let memory = &crate::native::LocalMemory;
                // Attack start (0x10dc48) sets 40. Priority 19 decrements
                // it at 0x1169d6 and skips gameplay while it stays positive.
                let flags =
                    word(memory, task.owner + layout::ROUND_FLAGS).ok_or("missing cut-in flags")?;
                let remaining = word(memory, task.owner + 0x144).ok_or("missing cut-in timer")?;
                if flags & 0x40000 != 0 && (1..40).contains(&remaining) {
                    held = true;
                    break;
                }
            }
            if result != 1 {
                let event = json!({"event":"task_result","priority":task.priority,"code":result});
                #[cfg(feature = "trial-replay")]
                let event = if task.priority == 19 && result == 3 {
                    // Several branches return 3. Preserve the failed cut-in
                    // check and the adjacent transition counters for diagnosis.
                    let read = |offset| word(&crate::native::LocalMemory, task.owner + offset);
                    let mut event = event;
                    event["round_control"] = json!({
                        "device":device.is_some(), "flags":read(layout::ROUND_FLAGS),
                        "remaining":read(0x144), "elapsed":read(0x148), "limit":read(0x14c)
                    });
                    event
                } else {
                    event
                };
                report(event);
                return Err("task requested a control flow change");
            }
            let live = registry.lock().map_err(|_| "registry unavailable")?;
            if live.sequence() != spawns::expected(generation) {
                let frame = Round::human_versus(&crate::native::LocalMemory, base).map(|r| r.frame);
                report(json!({
                    "event":"unexpected_allocation", "frame":frame,
                    "priority":task.priority, "task_index":index,
                    "expected_spawns":births.len(), "last_change":live.last_change,
                    "generation_before":generation, "generation_after":live.sequence()
                }));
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
        spawns::finish()?;
        let live = registry.lock().map_err(|_| "registry unavailable")?;
        let manager = self.tasks[0].owner;
        if live.sequence() != spawns::expected(generation)
            || live.size(manager) != Some(animations::LEN)
        {
            return Err("animation owner changed");
        }
        let mut effects = Vec::new();
        let rotations = animations::rotations(
            &live.reader(manager, animations::LEN)?,
            manager,
            self.history.frames.front().ok_or("missing initial frame")?,
            &mut effects,
            |address, value| {
                // SAFETY: The registered animation manager remains locked and
                // rotations only visits checked axes of linked pool slots.
                unsafe { (address as *mut u32).write(value) };
            },
        )?;
        Ok(TickTrace {
            held,
            effects,
            removed: 0,
            rng: rng_trace,
            rotations,
        })
    }
}

fn check_prediction(
    memory: &impl GameMemory,
    base: usize,
    expected: &Stage,
    animation: usize,
    prediction: Option<&retire::Prediction>,
) -> Result<()> {
    let current = Round::human_versus(memory, base).ok_or("prediction left local Versus")?;
    if current.address != expected.round.address || current.frame != expected.frame() {
        return Err("prediction crossed a round boundary");
    }
    animations::validate(memory, animation, expected)?;
    ecl::validate(memory, expected)?;
    if let Some(roster) = prediction {
        roster.validate(memory, base)?;
    }
    check_links(memory, expected, prediction.is_some(), false)
}

fn check_links(
    memory: &impl GameMemory,
    expected: &Stage,
    independent_enemies: bool,
    independent_world: bool,
) -> Result<()> {
    for (&address, region) in &expected.regions {
        if independent_world
            && matches!(
                region.kind,
                Kind::Manager(_, 34) | Kind::Core("world_1" | "world_2" | "world_3")
            )
        {
            continue;
        }
        if independent_enemies && matches!(region.kind, Kind::Enemy(..) | Kind::Manager(_, 35)) {
            continue;
        }
        // Check intrusive list membership, generation and owner, including
        // all list heads even for empty lists. Input-dependent unlinking
        // cannot be recovered from an allocation size check alone.
        match region.kind {
            Kind::Manager(_, 22) => {
                animations::verify_effect_owners(memory, expected, address + 0x3c4, 8)?
            }
            Kind::Core("background_sprites") => {
                animations::verify_effect_owners(memory, expected, address, region.len / 0x634)?
            }
            _ => {}
        }
        let links: &[usize] = match region.kind {
            Kind::Enemy(..) => &[
                ecl::FIRST,
                ENEMY_NODE,
                ENEMY_NODE + 4,
                ENEMY_NODE + 8,
                0x67fc,
                0x6858,
                0x68dc,
                0x68e0,
            ],
            Kind::Manager(_, 22) => &[0x35e8, 0x35ec, 0x35f0],
            Kind::Manager(_, 35) => &[0x4b50],
            Kind::Manager(_, 26) => &[0x20],
            Kind::Core("ability_card") => &[0, 4, 0xc, 0x10, 0x14, 0x5c],
            Kind::Manager(_, 29) => &[0x18],
            Kind::Manager(_, 30) => &[0x8c],
            Kind::Core("enemy_mesh") => &[0, 4, 0xc, 0x10, 0x14, 0x18, 0x1c, 0x20],
            Kind::Core("character_field") => &[0],
            Kind::Core("attack_controller") => &[0, 0xcc, 0xd0],
            // Active neighbors change even when only inline slots are used.
            // capture_overflow checks list membership at each snapshot.
            Kind::Core("manager_27_overflow") => &[4, 16, 0x90],
            Kind::Manager(_, 34) => &[0x3c, 0x64, 0x8c],
            Kind::Core("world_1") => &[0x50, 0x54, 0x58],
            Kind::Core("world_2") => &[0x94, 0x98, 0x9c],
            Kind::Core("world_3") => &[0x40, 0x44, 0x48],
            Kind::Core("app_root" | "round_root") => &[0],
            _ => continue,
        };
        for &offset in links {
            let expected = word(expected, address + offset).ok_or("missing captured link")?;
            if word(memory, address + offset) != Some(expected) {
                return Err("prediction changed object identity");
            }
        }
    }
    Ok(())
}

// No second heap image is needed to discard a bad prediction. Compare every
// page, including pages shared on the entire confirmed timeline. Read whole
// regions into reusable scratch space so the comparison never operates on
// potentially uninitialized native padding through a Rust reference.
unsafe fn restore_current(
    memory: &impl GameMemory,
    old: &Stage,
    buffer: &mut Vec<u8>,
) -> Result<usize> {
    let mut bytes = 0;
    for (&address, r) in &old.regions {
        if buffer.len() < r.len {
            buffer.resize(r.len, 0);
        }
        if !memory.read(address, &mut buffer[..r.len]) {
            return Err("lost object while rewinding");
        }
        for (i, (page, now)) in r.pages.iter().zip(buffer[..r.len].chunks(PAGE)).enumerate() {
            if same_page(page, now) {
                continue;
            }
            let dest = (address + i * PAGE) as *mut u8;
            // SAFETY: The caller holds the registry and checked all extents.
            unsafe {
                std::ptr::copy_nonoverlapping(page.as_ptr(), dest, page.len());
            }
            bytes += page.len();
        }
    }
    Ok(bytes)
}

// For the first rewind only, present was compared against live memory
// at this same boundary. Shared pages can be skipped without reading
// another 22 MB. Retired objects have no present image and must be
// restored in full, including their final partial page.
//
// SAFETY: The caller must hold the allocation registry, validate all
// region identities (including retained storage) and exclude game tasks.
unsafe fn install(old: &Stage, present: &Stage) -> usize {
    let mut copied = 0;
    for (&addr, region) in &old.regions {
        let current = present.regions.get(&addr);
        for (i, page) in region.pages.iter().enumerate() {
            if current
                .and_then(|r| r.pages.get(i))
                .is_some_and(|now| SharedPage::ptr_eq(page, now) || same_page(page, now))
            {
                continue;
            }
            // SAFETY: The caller verified storage for every old region.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    page.as_ptr(),
                    (addr + i * PAGE) as *mut u8,
                    page.len(),
                );
            }
            copied += page.len();
        }
    }
    copied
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
// embedded sprites. Report the rendered vertices, transform matrix, origin,
// rotation and tint separately. Never exclude physics at +0x68c or +0x650.
// The delayed effect queue saves a temporary source pointer (0x105cc4)
// and copies all 16 bytes inline. Both consumers (0x105d40, 0x105df0)
// use the inline copy only. Replaying deeper on the same thread changes
// that stack address. Keep the ID, delay, parameters and copy strict.
fn effect_source(kind: Kind, offset: usize, current: &[u8], original: &[u8]) -> bool {
    if !matches!(kind, Kind::Manager(_, 40))
        || !(0x103c..0x9038).contains(&offset)
        || !(offset - 0x103c).is_multiple_of(0x20)
        || !matches!(u32_at(current, offset - 4), 4 | 0xffff_ffff)
    {
        return false;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadStackLimits(low: *mut usize, high: *mut usize);
    }
    let (mut low, mut high) = (0, 0);
    // SAFETY: Both outputs are valid pointer-sized locals. Neither
    // recorded source pointer is ever dereferenced.
    unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
    [u32_at(current, offset), u32_at(original, 0)]
        .into_iter()
        .all(|addr| {
            addr.is_multiple_of(4)
                && addr >= low
                && addr.checked_add(16).is_some_and(|end| end <= high)
        })
}

fn render_word(kind: Kind, offset: usize) -> bool {
    // The background draw pass clears these three counters at 0xec7ff
    // and counts rendered/culled geometry and sprite draws at 0xebc1f,
    // 0xebe0e and 0xebde7. Keep the adjacent stage flags at +0x360c strict.
    if matches!(kind, Kind::Manager(0, 22)) && matches!(offset, 0x3600 | 0x3604 | 0x3608) {
        return true;
    }
    // The renderer builds a temporary sorted draw list at +0x51c
    // (0xcc65b). The update list at +0x50c and pool links stay strict.
    if matches!(kind, Kind::Core("sprites")) && (0x51c..0x52c).contains(&(offset % 0x64c)) {
        return true;
    }
    matches!(
        sprite_offset(kind, offset),
        Some(0x584..0x5f4 | 0x614..0x620 | 0x624..0x634)
    )
}
fn sprite_offset(kind: Kind, offset: usize) -> Option<usize> {
    match kind {
        Kind::Core("sprites") => Some(offset % 0x64c),
        Kind::Core("background_sprites") => Some(offset % 0x634),
        Kind::Core("world_2") => offset.checked_sub(0xb0),
        Kind::Manager(_, 28) => offset.checked_sub(0x50),
        Kind::Manager(_, 37) if (0x60..0x60 + 2000 * 0x1088).contains(&offset) => {
            ((offset - 0x60) % 0x1088).checked_sub(0x18)
        }
        Kind::Manager(_, 38) if (0x18..0x18 + 316 * 0xcf0).contains(&offset) => {
            let slot = (offset - 0x18) % 0xcf0;
            slot.checked_sub(if slot >= 0x648 { 0x648 } else { 0x14 })
        }
        _ => None,
    }
}

// Exact checks need no per-word diagnostic classification. Compare in
// cache-sized chunks, reusing scratch storage even for the two 8 MiB
// pools. Continue to validate native reads via GameMemory.
fn matches_checkpoint(memory: &impl GameMemory, expected: &Stage, buffer: &mut Vec<u8>) -> bool {
    check_pages(memory, expected, None, buffer)
}

// A first install can skip reads of entire unchanged chunks. Every byte
// was just checked at preflight, no native tasks have run, and install
// never writes pages shared by identity. Never skip on a second rewind.
fn check_pages(
    memory: &impl GameMemory,
    expected: &Stage,
    verified: Option<&Stage>,
    buffer: &mut Vec<u8>,
) -> bool {
    verify_pages(memory, expected, verified, buffer, PoolCheck::Read)
}

enum PoolCheck<'a> {
    Read,
    Compare(&'a Allocations, usize),
    Preflight(&'a Allocations, usize),
}

// The lab holds the registry lock across this comparison. For
// registered game objects it can check pages directly. The final byte audit
// remains a separate full read through GameMemory.
fn verify_pages(
    memory: &impl GameMemory,
    expected: &Stage,
    verified: Option<&Stage>,
    buffer: &mut Vec<u8>,
    pools: PoolCheck<'_>,
) -> bool {
    const CHUNK: usize = 32 * PAGE;
    let sprites_clean = match pools {
        PoolCheck::Preflight(live, manager) => live
            .pools
            .get(&manager)
            .is_some_and(|pool| pool.untouched(expected)),
        _ => false,
    };
    for (&addr, r) in &expected.regions {
        let known = verified.and_then(|stage| stage.regions.get(&addr));
        if let PoolCheck::Compare(live, manager) | PoolCheck::Preflight(live, manager) = pools
            && (r.kind.retained_len().is_some()
                || matches!(r.kind, Kind::Manager(..) | Kind::Core("sprites")))
        {
            let (key, len) = if r.kind == Kind::Core("sprites") {
                (manager, animations::LEN)
            } else {
                (addr, r.len)
            };
            let offset = addr.wrapping_sub(key);
            let Ok(reader) = live.reader(key, len) else {
                return false;
            };
            if offset > len || r.len > len - offset {
                return false;
            }
            if sprites_clean && r.kind == Kind::Core("sprites") {
                continue;
            }
            if matches!(pools, PoolCheck::Preflight(..))
                && live
                    .pools
                    .get(&addr)
                    .is_some_and(|pool| pool.untouched(expected))
            {
                continue;
            }
            if r.pages.iter().enumerate().any(|(i, page)| {
                !known
                    .and_then(|old| old.pages.get(i))
                    .is_some_and(|p| SharedPage::ptr_eq(p, page))
                    && reader.same_bytes(offset + i * PAGE, page) != Ok(true)
            }) {
                return false;
            }
            continue;
        }
        let extent = r.len.min(CHUNK);
        if buffer.len() < extent {
            buffer.resize(extent, 0);
        }
        for offset in (0..r.len).step_by(CHUNK) {
            let start = offset / PAGE;
            let end = (start + CHUNK / PAGE).min(r.pages.len());
            if known.is_some_and(|region| {
                region.pages.len() == r.pages.len()
                    && (start..end).all(|i| SharedPage::ptr_eq(&region.pages[i], &r.pages[i]))
            }) {
                continue;
            }
            let data = &mut buffer[..(r.len - offset).min(CHUNK)];
            if !memory.read(addr + offset, data)
                || data
                    .chunks(PAGE)
                    .enumerate()
                    .any(|(i, page)| !same_page(page, &r.pages[offset / PAGE + i]))
            {
                return false;
            }
        }
    }
    true
}

fn differences(
    memory: &impl GameMemory,
    expected: &Stage,
    buffer: &mut Vec<u8>,
) -> Result<(Vec<Value>, usize, usize)> {
    compare(memory, expected, buffer, |_, _, _| {})
}

fn renderer_changes(
    memory: &impl GameMemory,
    expected: &Stage,
    buffer: &mut Vec<u8>,
) -> Result<Vec<(usize, u8)>> {
    let mut patches = Vec::new();
    let (diff, _, _) = compare(memory, expected, buffer, |address, current, original| {
        for (i, (a, b)) in current.iter().zip(original).enumerate() {
            if a != b {
                patches.push((address + i, *b));
            }
        }
    })?;
    if !diff.is_empty() {
        return Err("state changed before resume");
    }
    Ok(patches)
}

fn compare(
    memory: &impl GameMemory,
    expected: &Stage,
    buffer: &mut Vec<u8>,
    mut renderer: impl FnMut(usize, &[u8], &[u8]),
) -> Result<(Vec<Value>, usize, usize)> {
    let mut rendered = 0;
    let mut visibility = 0;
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
        for (i, (a, b)) in data.chunks(PAGE).zip(region.pages.iter()).enumerate() {
            if same_page(a, b) {
                continue;
            }
            for (j, (a, b)) in a.chunks(4).zip(b.chunks(4)).enumerate() {
                if a != b {
                    let offset = i * PAGE + j * 4;
                    if region.kind == Kind::Core("background_data")
                        && animations::placement_visibility(data, offset, b)
                    {
                        visibility += 1;
                        renderer(addr + offset, a, b);
                        rendered += 1;
                        continue;
                    }
                    // Only the renderer's two dirty bytes reset at draw time.
                    if effect_source(region.kind, offset, data, b)
                        || render_word(region.kind, offset)
                        || (sprite_offset(region.kind, offset) == Some(0x4b8)
                            && a.len() == 4
                            && a[2..] == b[2..])
                    {
                        renderer(addr + offset, a, b);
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
    Ok((diffs, rendered, visibility))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overflow_node_must_belong_to_the_active_list() {
        let root = 0x10000usize;
        let head = root + 0x6414;
        let inline = root + 0x10;
        let mut data = [0u8; 0xc8];
        let ptr = data.as_mut_ptr();
        let link = ptr.addr() + 4;
        let mut live = Allocations::default();
        // SAFETY: The node remains live until the end of the test.
        unsafe {
            live.register(ptr, data.len());
        }
        for (offset, value) in [
            (0, 0x1000000),
            (4, ptr.addr()),
            (12, inline + 4),
            (16, head),
            (0x90, 0x1000001),
            (0xb8, 1),
        ] {
            data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        let mut manager = vec![0; 0x6484];
        // A heap record can outlive most of the inline pool.
        for (at, value) in [
            (0x6418, inline + 4),
            (0x6424, link),
            (0x14, inline),
            (0x18, link),
            (0x1c, head),
            (0x20, head),
        ] {
            manager[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        let mut stage = Stage::empty(Round {
            address: 1,
            frame: 1,
            flags: layout::ROUND_ACTIVE,
            inputs: [0; 2],
        });
        stage
            .insert(None, root, Kind::Manager(0, 27), &manager)
            .unwrap();
        let counts = capture_overflow(&mut stage.clone(), None, &live, root).unwrap();
        assert_eq!((counts.active, counts.overflow), (2, 1));
        #[cfg(feature = "trial-replay")]
        assert_eq!(counts.shot_callbacks, 1);
        for offset in [0, 4, 8, 12, 16, 0x93] {
            data[offset] ^= 1;
            assert!(capture_overflow(&mut stage.clone(), None, &live, root).is_err());
            data[offset] ^= 1;
        }
        live.remove(ptr);
        assert!(capture_overflow(&mut stage, None, &live, root).is_err());
    }

    #[test]
    fn character_field_may_advance_but_cannot_be_replaced() {
        let snapshot = |link: u32, table: u32, ticks: u32| {
            let mut stage = Stage::empty(Round {
                frame: 1048,
                flags: layout::ROUND_ACTIVE,
                inputs: [0; 2],
                address: 1,
            });
            let mut manager = [0; 0xd0];
            manager[0x8c..0x90].copy_from_slice(&link.to_le_bytes());
            stage
                .insert(None, 0x10000, Kind::Manager(0, 30), &manager)
                .unwrap();
            let mut field = [0; 0xa0];
            field[..4].copy_from_slice(&table.to_le_bytes());
            field[8..12].copy_from_slice(&ticks.to_le_bytes());
            stage
                .insert(None, 0x20000, Kind::Core("character_field"), &field)
                .unwrap();
            stage
        };
        let old = snapshot(0x20000, 0x5a8af0, 101);
        let verify = |now: Stage| check_links(&now, &old, true, true);
        assert!(verify(snapshot(0x20000, 0x5a8af0, 118)).is_ok());
        assert!(verify(snapshot(0x30000, 0x5a8af0, 101)).is_err());
        assert!(verify(snapshot(0x20000, 0x5a8bf8, 101)).is_err());
    }

    #[test]
    fn resume_only_patches_changed_draw_bytes_after_a_complete_match() {
        let stage = |dirty: u8, physics: u8| {
            let mut s = Stage::empty(Round {
                frame: 1,
                flags: layout::ROUND_ACTIVE,
                inputs: [0; 2],
                address: 1,
            });
            let mut bytes = vec![0; 0x64c];
            bytes[0x4b8] = dirty;
            bytes[0x51f] = dirty;
            bytes[0x54] = physics;
            s.insert(None, 0x10000, Kind::Core("sprites"), &bytes)
                .unwrap();
            s
        };
        let original = stage(7, 1);
        assert_eq!(
            renderer_changes(&stage(1, 1), &original, &mut vec![]).unwrap(),
            vec![(0x104b8, 7), (0x1051f, 7)]
        );
        assert!(renderer_changes(&stage(1, 2), &original, &mut vec![]).is_err());
    }
    #[test]
    fn combat_distinguishes_a_hit_from_an_actual_lost_life() {
        let moving = Combat {
            state: [1, 1],
            lives: [2, 2],
        };
        let hit = Combat {
            state: [1, 4],
            ..moving
        };
        let lost = Combat {
            state: [1, 2],
            lives: [2, 1],
        };
        assert!(moving.event(hit, Mode::Hit));
        assert!(!moving.event(hit, Mode::Life));
        assert!(hit.event(lost, Mode::Life));
        assert!(!hit.event(lost, Mode::Hit));
        assert!(!hit.event(moving, Mode::Life));
        assert!(!lost.event(moving, Mode::Hit));
    }

    #[test]
    fn delayed_effect_source_must_be_two_stack_addresses_in_the_pointer_slot() {
        let source = [0u32; 8];
        let mut queue = vec![0; 0x9038];
        let start = source.as_ptr().addr();
        let before = (start + 16).to_le_bytes();
        let kind = Kind::Manager(1, 40);
        for offset in [0x103c, 0x901c] {
            queue[offset - 4] = 4;
            queue[offset..offset + 4].copy_from_slice(&start.to_le_bytes());
            assert!(effect_source(kind, offset, &queue, &before));
            assert!(!effect_source(kind, offset, &queue, &[0; 4]));
            assert!(!effect_source(kind, offset + 4, &queue, &before));
            assert!(!effect_source(
                Kind::Manager(1, 37),
                offset,
                &queue,
                &before
            ));
            queue[offset - 4] = 3;
            assert!(!effect_source(kind, offset, &queue, &before));
        }
    }

    #[test]
    fn render_filter_does_not_hide_physics_or_pool_links() {
        let background = Kind::Manager(0, 22);
        assert!(render_word(background, 0x3608));
        assert!(!render_word(background, 0x360c));
        assert!(!render_word(background, 0x35fc));
        let anim = Kind::Core("sprites");
        assert!(render_word(anim, 0x68adc));
        assert!(render_word(anim, 0x6d560));
        for offset in [0x3c, 0x40, 0x44, 0x4d8, 0x508, 0x50c, 0x634, 0x644, 0x648] {
            assert!(!render_word(anim, 0x64c + offset));
        }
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
    fn checkpoint_check_catches_page_boundaries_and_tail_without_render_exceptions() {
        let round = Round {
            address: 1,
            frame: 1,
            flags: layout::ROUND_ACTIVE,
            inputs: [0; 2],
        };
        let mut data = vec![0; 70 * PAGE + 3];
        let snapshot = |data: &[u8]| {
            let mut stage = Stage::empty(round);
            stage
                .insert(None, 0x10000, Kind::Core("sprites"), data)
                .unwrap();
            stage
        };
        let original = snapshot(&data);
        let mut scratch = Vec::new();
        assert!(matches_checkpoint(&original, &original, &mut scratch));
        assert!(!matches_checkpoint(
            &Stage::empty(round),
            &original,
            &mut scratch
        ));
        for offset in [
            0x4b8,
            PAGE - 1,
            PAGE,
            32 * PAGE,
            64 * PAGE - 1,
            data.len() - 1,
        ] {
            data[offset] = 1;
            let mut present = Stage::empty(round);
            present
                .insert(Some(&original), 0x10000, Kind::Core("sprites"), &data)
                .unwrap();
            // Even a single changed page in an otherwise shared chunk
            // must be read back on the first pass.
            assert!(!check_pages(
                &present,
                &original,
                Some(&present),
                &mut scratch
            ));
            assert!(check_pages(
                &original,
                &original,
                Some(&present),
                &mut scratch
            ));
            assert!(!matches_checkpoint(
                &snapshot(&data),
                &original,
                &mut scratch
            ));
            data[offset] = 0;
        }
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
        assert_eq!(unsafe { install(&initial, &wrong) }, PAGE + 12);
        assert_eq!(unsafe { install(&initial, &initial) }, 0);
        // Simulate a detached object whose backing storage is still held.
        data.fill(9);
        assert_eq!(
            unsafe { install(&initial, &Stage::empty(round)) },
            PAGE + 12
        );
        assert!(data.iter().all(|&x| x == 0));
        data[0x698] = 52;
        data[PAGE + 11] = 66;
        // SAFETY: The same vector still owns the destination. The simulated
        // memory reader exactly matches the divergent state of the vector.
        let mut buffer = vec![];
        let copied = unsafe { restore_current(&wrong, &initial, &mut buffer) }.unwrap();
        assert_eq!(copied, PAGE + 12);
        assert!(data.iter().all(|&x| x == 0));
        assert_eq!(
            unsafe { restore_current(&initial, &initial, &mut buffer) },
            Ok(0)
        );
    }
}
