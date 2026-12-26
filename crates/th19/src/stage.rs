//! Local v1.10c Versus stage checkpoints. Native addresses identify regions
//! within a single round. They are never accepted from a file or the network.

use std::collections::{BTreeMap, VecDeque};
// The x86 lab keeps all stage data on the dispatch thread. Cloning
// thousands of shared projectile pages per frame needs no atomic updates.
// Normal builds can hand captured windows to other threads for auditing.
#[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
use std::rc::Rc as Shared;
#[cfg(not(all(feature = "offline-lab", windows, target_arch = "x86")))]
use std::sync::Arc as Shared;
type SharedPage = Shared<[u8]>;
use std::time::Instant;

#[cfg(all(feature = "trial-replay", windows, target_arch = "x86"))]
pub(crate) mod damage_arena;
#[cfg(all(feature = "enemy-arena", windows, target_arch = "x86"))]
pub(crate) mod enemy_arena;
#[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
pub(crate) mod replay;
mod restore;
pub(crate) mod trial;
#[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
pub(crate) mod watch;
pub use restore::{Audit, Changes, StageImage};

use crate::layout;
use crate::observe::{GameMemory, Round, capture, match_task, update_tasks, word};

const PAGE: usize = 4096;
const ROOT: usize = 0x1d1a60;
const STRIDE: usize = 0x3c;
const ENEMY_NODE: usize = 0x152c;
const ENEMY_IDS: usize = 0x1d1a44;
pub(crate) const ENEMY_LEN: usize = 0x68e4;
// Scripted projectiles also occupy enemy nodes. Keep attack and laser
// layout bounds independent from the per-seat enemy traversal budget.
const MAX_ENEMIES: usize = 1024;
const MAX_REWIND: usize = 8;

// Offset in a side's root table, task priority, callback RVA, allocation
// size and offset of the side number followed by the root back-pointer.
const MANAGERS: [(usize, u32, usize, usize, usize); 10] = [
    (0x00, 37, 0x0f4950, 0x815728, 0x81571c),
    (0x04, 28, 0x146070, 0x014c48, 0x014c40),
    (0x08, 35, 0x10b120, 0x004c88, 0x004c80),
    (0x0c, 38, 0x120b30, 0x0ff908, 0x0ff900),
    (0x10, 39, 0x0f6c40, 0x0000c8, 0x0000bc),
    (0x18, 30, 0x0e7860, 0x0000d0, 0x0000c8),
    (0x1c, 32, 0x0edab0, 0x000040, 0x000038),
    (0x20, 26, 0x0dd6b0, 0x001008, 0x001000),
    (0x24, 25, 0x152a20, 0x001078, 0x001070),
    (0x28, 40, 0x105cf0, 0x009040, 0x009038),
];

type Result<T> = std::result::Result<T, &'static str>;

// The x86 CRT's general byte comparison is expensive across the two
// 2,000-slot pools. Check full pages 64 bytes at a time, without hashes.
fn same_page(a: &[u8], b: &[u8]) -> bool {
    #[cfg(all(
        feature = "offline-lab",
        windows,
        target_arch = "x86",
        target_feature = "sse2"
    ))]
    if a.len() == PAGE && b.len() == PAGE {
        use std::arch::x86::*;
        // SAFETY: SSE2 is a target feature. Both slices have a full page
        // and the final unaligned load spans bytes 4080 through 4095.
        unsafe {
            for i in (0..PAGE).step_by(64) {
                let equal = |n| {
                    _mm_cmpeq_epi8(
                        _mm_loadu_si128(a.as_ptr().add(i + n).cast()),
                        _mm_loadu_si128(b.as_ptr().add(i + n).cast()),
                    )
                };
                let both = _mm_and_si128(
                    _mm_and_si128(equal(0), equal(16)),
                    _mm_and_si128(equal(32), equal(48)),
                );
                if _mm_movemask_epi8(both) != 0xffff {
                    return false;
                }
            }
        }
        return true;
    }
    a == b
}

fn u32_at(bytes: &[u8], offset: usize) -> usize {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Core(&'static str),
    Manager(usize, u32),
    Enemy(usize, usize),
    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    CurveArray(usize),
    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    Attack(usize),
    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    Bomb(usize),
    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    SpriteEffect(usize, usize),
}

// Callback and array size in the Steam build. Script buffers with no
// callback use count * 56 bytes at 0xc070d. Restrict them to observed sizes.
#[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
const EFFECT_LAYOUTS: &[(usize, usize)] = &[
    (0, 2 * 56),
    (0, 7 * 56),
    (0, 9 * 56),
    (0, 17 * 56),
    (0, 32 * 56),
    (0, 48 * 56), // Mamizou vs Nazrin
    (0, 256 * 56), // Yuuma C2
    (1, 0x1f10),
    (2, 0x193c),
    (3, 0x31c),
    (4, 0x4b0),
    (5, 0x108),
    (6, 0xa24),
    (7, 0x418),
];

impl Kind {
    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    fn uses_array(self) -> bool {
        matches!(
            self,
            Self::SpriteEffect(..)
                | Self::CurveArray(_)
                | Self::Core("mesh_links" | "mesh_vertices" | "mesh_positions")
        )
    }

    // The offline lab also captures the priority 34 lists and secondary
    // ECL scripts. Only explicitly verified allocations can be retained.
    fn retained_len(self) -> Option<usize> {
        match self {
            Self::Enemy(..) => Some(ENEMY_LEN),
            Self::Core("world_1") => Some(0x78),
            Self::Core("world_2") => Some(0x6ec),
            Self::Core("world_3") => Some(0xa0),
            Self::Core("manager_27_overflow") => Some(0xc8),
            #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
            Self::Attack(len) | Self::Bomb(len) => Some(len),
            Self::Core("laser_1978") => Some(0x1978),
            Self::Core("laser_1f88") => Some(0x1f88),
            Self::Core("laser_curve") => Some(0x19b0),
            #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
            Self::CurveArray(len) => Some(len),
            Self::Core("laser_segment") => Some(0x3c),
            Self::Core("ecl_context") => Some(0x1208),
            Self::Core("ecl_node") => Some(0x10),
            Self::Core("enemy_mesh") => Some(0x24),
            Self::Core("mesh_links") => Some(17 * 4 - 1),
            Self::Core("mesh_vertices") => Some(17 * 17 * 28),
            Self::Core("mesh_positions") => Some(17 * 17 * 12),
            #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
            Self::SpriteEffect(callback, len) => {
                EFFECT_LAYOUTS.contains(&(callback, len)).then_some(len)
            }
            _ => None,
        }
    }
}

// Most stage objects fit in one page. Keep that pointer inline. Large
// unchanged regions (especially reserved sprite blocks) can share the
// entire page list until a page actually needs replacing.
#[derive(Clone)]
enum Pages {
    One(SharedPage),
    Many(Shared<Vec<SharedPage>>),
}

impl std::ops::Deref for Pages {
    type Target = [SharedPage];

    fn deref(&self) -> &Self::Target {
        match self {
            Self::One(page) => std::slice::from_ref(page),
            Self::Many(list) => list,
        }
    }
}

#[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
impl std::ops::DerefMut for Pages {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Self::One(page) => std::slice::from_mut(page),
            Self::Many(list) => Shared::make_mut(list).as_mut_slice(),
        }
    }
}

#[derive(Clone)]
struct Region {
    kind: Kind,
    len: usize,
    pages: Pages,
}

#[derive(Clone)]
pub struct Stage {
    // A cloned checkpoint shares this identity. A different branch can
    // have the same frame number and entirely different pool contents.
    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    watch_id: std::sync::Arc<()>,
    round: Round,
    // Dispatcher update, including each poll during a native clock hold.
    update: u32,
    regions: BTreeMap<usize, Region>,
    pub bullets: [usize; 2],
    pub enemies: [usize; 2],
    pub bytes: usize,
    pub fresh_bytes: usize,
}

impl GameMemory for Stage {
    fn read(&self, address: usize, output: &mut [u8]) -> bool {
        let Some((&start, region)) = self.regions.range(..=address).next_back() else {
            return false;
        };
        region.read_at(address - start, output)
    }
}

impl Region {
    fn read_at(&self, mut offset: usize, mut output: &mut [u8]) -> bool {
        if offset > self.len || output.len() > self.len - offset {
            return false;
        }
        while !output.is_empty() {
            let source = &self.pages[offset / PAGE][offset % PAGE..];
            let count = source.len().min(output.len());
            output[..count].copy_from_slice(&source[..count]);
            output = &mut output[count..];
            offset += count;
        }
        true
    }
}

impl Stage {
    fn empty(round: Round) -> Self {
        Self {
            #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
            watch_id: std::sync::Arc::new(()),
            round,
            update: round.frame,
            regions: BTreeMap::new(),
            bullets: [0; 2],
            enemies: [0; 2],
            bytes: 0,
            fresh_bytes: 0,
        }
    }

    pub fn frame(&self) -> u32 {
        self.round.frame
    }

    fn check_region(&self, start: usize, len: usize) -> Result<()> {
        let end = start.checked_add(len).ok_or("address overflow")?;
        if start == 0
            || len == 0
            || end > u32::MAX as usize
            || self
                .regions
                .range(..end)
                .next_back()
                .is_some_and(|(&a, r)| a + r.len > start)
        {
            return Err("invalid or overlapping stage regions");
        }
        Ok(())
    }

    fn insert(
        &mut self,
        prior: Option<&Self>,
        start: usize,
        kind: Kind,
        bytes: &[u8],
    ) -> Result<()> {
        self.check_region(start, bytes.len())?;
        let previous = prior
            .and_then(|s| s.regions.get(&start))
            .filter(|r| r.kind == kind && r.len == bytes.len());
        let mut chunks = bytes.chunks(PAGE).enumerate().map(|(i, page)| {
            if let Some(old) = previous
                && same_page(&old.pages[i], page)
            {
                return old.pages[i].clone();
            }
            self.fresh_bytes += page.len();
            #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
            if page.len() == PAGE {
                return replay::pages::copy(page);
            }
            SharedPage::from(page)
        });
        let pages = if bytes.len() <= PAGE {
            Pages::One(chunks.next().expect("nonempty checked region"))
        } else {
            Pages::Many(Shared::new(chunks.collect()))
        };
        self.bytes += bytes.len();
        self.regions.insert(
            start,
            Region {
                kind,
                len: bytes.len(),
                pages,
            },
        );
        Ok(())
    }

    fn same_roots(&self, other: &Self) -> bool {
        self.round.address == other.round.address
            && self
                .regions
                .iter()
                .filter(|(_, r)| r.kind.retained_len().is_none())
                .map(|(a, r)| (a, r.kind, r.len))
                .eq(other
                    .regions
                    .iter()
                    .filter(|(_, r)| r.kind.retained_len().is_none())
                    .map(|(a, r)| (a, r.kind, r.len)))
    }
}

#[cfg(test)]
fn bullet_count(pool: &[u8], base: usize) -> Result<usize> {
    count_bullets(base, |offset| u32_at(pool, offset))
}

fn count_bullets(base: usize, read: impl Fn(usize) -> usize) -> Result<usize> {
    let mut node = read(0x8156d8);
    let mut count = 0;
    while node != 0 {
        let at = node.checked_sub(base).ok_or("bullet node outside pool")?;
        if !(0x60..0x60 + 2000 * 0x1088).contains(&at)
            || !(at - 0x60).is_multiple_of(0x1088)
            || read(at) != node
            || count >= 2000
        {
            return Err("inconsistent bullet list");
        }
        node = read(at + 4);
        count += 1;
    }
    Ok(count)
}

fn capture_enemies(
    stage: &mut Stage,
    prior: Option<&Stage>,
    memory: &impl GameMemory,
    base: usize,
    side: usize,
    manager: usize,
    buffer: &mut [u8],
    capture_pages: &mut impl FnMut(&mut Stage, usize, Kind, usize) -> Result<bool>,
) -> Result<()> {
    let root = base + ROOT + side * STRIDE;
    let mut previous = manager + 0x4b4c;
    let mut node = word(stage, manager + 0x4b50).ok_or("missing enemy head")? as usize;
    while node != 0 {
        let enemy = node.checked_sub(ENEMY_NODE).ok_or("invalid enemy node")?;
        let data = &mut buffer[..ENEMY_LEN];
        if stage.enemies[side] >= MAX_ENEMIES {
            return Err("enemy count exceeded per-side rollback limit");
        }
        let captured = if let Some(old) = prior.and_then(|s| s.regions.get(&enemy))
            && matches!(old.kind, Kind::Enemy(owner, _) if owner == side)
        {
            capture_pages(stage, enemy, old.kind, ENEMY_LEN)?
        } else {
            false
        };
        if !captured {
            if !memory.read(enemy, data) {
                return Err("unreadable enemy allocation");
            }
            stage.insert(prior, enemy, Kind::Enemy(side, u32_at(data, 0x6858)), data)?;
        }
        // Validate the actual checkpoint, including all fields on the short final page.
        let region = &stage.regions[&enemy];
        let read = |offset: usize| u32_at(&region.pages[offset / PAGE], offset % PAGE);
        if read(ENEMY_NODE) != enemy || read(ENEMY_NODE + 8) != previous {
            return Err("inconsistent enemy list links");
        }
        if read(0x68dc) != side || read(0x68e0) != root {
            return Err("inconsistent enemy side or owner");
        }
        if region.kind != Kind::Enemy(side, read(0x6858)) {
            return Err("pinned enemy generation changed");
        }
        stage.enemies[side] += 1;
        previous = node;
        node = read(ENEMY_NODE + 4);
    }
    Ok(())
}

fn capture_stage(
    memory: &impl GameMemory,
    base: usize,
    round: Round,
    prior: Option<&Stage>,
    buffer: &mut Vec<u8>,
    mut capture_pages: impl FnMut(&mut Stage, usize, Kind, usize) -> Result<bool>,
) -> Result<Stage> {
    let app = word(memory, base + layout::APP_ROOT).ok_or("no application")? as usize;
    let tasks = update_tasks(memory, app).ok_or("no task list")?;
    let task = match_task(&tasks, base).ok_or("no Versus task")?;
    let core = capture(memory, base, round, task).ok_or("unreadable core state")?;
    let mut stage = Stage::empty(round);
    stage.insert(
        prior,
        base + layout::APP_ROOT,
        Kind::Core("app_root"),
        &(app as u32).to_le_bytes(),
    )?;
    stage.insert(
        prior,
        base + layout::ROUND_ROOT,
        Kind::Core("round_root"),
        &(round.address as u32).to_le_bytes(),
    )?;
    for region in core.0 {
        if !matches!(region.name, "p1_player_prefix" | "p2_player_prefix") {
            stage.insert(
                prior,
                region.address,
                Kind::Core(region.name),
                &region.bytes,
            )?;
        }
    }
    let mut ids = [0; 8];
    if !memory.read(base + ENEMY_IDS, &mut ids) {
        return Err("unreadable enemy IDs");
    }
    stage.insert(prior, base + ENEMY_IDS, Kind::Core("enemy_ids"), &ids)?;
    let mut roots = [0; 2 * STRIDE];
    if !memory.read(base + ROOT, &mut roots) {
        return Err("unreadable side roots");
    }
    stage.insert(prior, base + ROOT, Kind::Core("roots"), &roots)?;
    for side in 0..2 {
        let root = base + ROOT + side * STRIDE;
        for (slot, priority, callback, len, owner) in MANAGERS {
            let address = u32_at(&roots, side * STRIDE + slot);
            if address == 0 || !tasks.contains(&(priority, base + callback, address)) {
                return Err("stage manager does not match registered task");
            }
            if buffer.len() < len.max(ENEMY_LEN) {
                buffer.resize(len.max(ENEMY_LEN), 0);
            }
            let kind = Kind::Manager(side, priority);
            if !matches!(priority, 37 | 38) || !capture_pages(&mut stage, address, kind, len)? {
                let data = &mut buffer[..len];
                if !memory.read(address, data) {
                    return Err("unreadable manager");
                }
                stage.insert(prior, address, kind, data)?;
            }
            // All offsets, including the linked bullet heads and next
            // fields, are four-byte aligned within the fixed-size pools.
            let pages = &stage.regions[&address].pages;
            let read = |offset: usize| u32_at(&pages[offset / PAGE], offset % PAGE);
            if read(owner) != side || read(owner + 4) != root {
                return Err("manager has incorrect side or owner");
            }
            if priority == 37 {
                stage.bullets[side] = count_bullets(address, read)?;
            }
            if priority == 35 {
                capture_enemies(
                    &mut stage, prior, memory, base, side, address, buffer, &mut capture_pages,
                )?;
            }
        }
    }
    let mut end_roots = [0; 2 * STRIDE];
    if !memory.read(base + ROOT, &mut end_roots)
        || roots != end_roots
        || Round::human_versus(memory, base) != Some(round)
    {
        return Err("stage changed during capture");
    }
    if Round::human_versus(&stage, base) != Some(round) {
        return Err("checkpoint does not resolve to captured round");
    }
    Ok(stage)
}

#[derive(Default)]
pub struct History {
    frames: VecDeque<Stage>,
    scratch: Vec<u8>,
}

impl History {
    pub fn clear(&mut self) {
        self.frames.clear();
    }
    pub fn latest(&self) -> Option<&Stage> {
        self.frames.back()
    }
    pub fn capture(&mut self, memory: &impl GameMemory, base: usize, round: Round) -> Result<()> {
        if self.latest().is_some_and(|s| {
            s.round.address != round.address || s.frame().checked_add(1) != Some(round.frame)
        }) {
            self.clear();
        }
        let stage = capture_stage(
            memory,
            base,
            round,
            self.frames.back(),
            &mut self.scratch,
            |_, _, _, _| Ok(false),
        )?;
        self.push(stage);
        Ok(())
    }

    fn push(&mut self, stage: Stage) {
        if self
            .latest()
            .is_some_and(|s| !s.same_roots(&stage) || s.update.checked_add(1) != Some(stage.update))
        {
            self.clear();
        }
        self.frames.push_back(stage);
        if self.frames.len() > MAX_REWIND + 1 {
            self.frames.pop_front();
        }
    }

    pub fn checkpoint(&self, depth: usize) -> Result<&Stage> {
        self.frames
            .iter()
            .rev()
            .nth(depth)
            .ok_or("stage checkpoint unavailable")
    }

    pub fn stable_entities(&self) -> bool {
        let Ok(first) = self.checkpoint(MAX_REWIND) else {
            return false;
        };
        self.frames.iter().all(|frame| {
            frame.regions.len() == first.regions.len()
                && first.regions.iter().all(|(addr, r)| {
                    frame
                        .regions
                        .get(addr)
                        .is_some_and(|other| other.kind == r.kind)
                })
        })
    }

    /// Keep the window alive for auditing after the timed capture loop.
    pub fn window(&self) -> Result<Window> {
        self.checkpoint(MAX_REWIND)?;
        Ok(Window(self.frames.iter().cloned().collect()))
    }
}

pub struct Window(Vec<Stage>);

#[cfg(test)]
mod tests;

impl Window {
    pub fn audit(&self) -> Result<Audit> {
        let current = self.0.last().ok_or("empty stage history")?;
        let oldest = &self.0[0];
        let mut image = StageImage::new(current);
        let trial_bytes = image.trial(&self.0)?;
        image.verify(current)?;
        let start = Instant::now();
        let restored = image.restore(oldest)?;
        let micros = start.elapsed().as_micros();
        image.verify(oldest)?;
        let mut births = 0;
        let mut deaths = 0;
        let mut replayed = 0;
        // Run multiple simulation updates without a draw. Only confirmed
        // button words enter this branch after the restored starting frame.
        let mut simulation = image.simulation();
        let mut input_steps = 0;
        let mut movement_steps = 0;
        let mut first_input_mismatch = None;
        let mut first_movement_mismatch = None;
        for stage in &self.0[1..] {
            if let Some(sim) = &mut simulation {
                sim.advance(stage.round.inputs);
            }
            let changes = image.restore(stage)?;
            births += changes.created;
            deaths += changes.removed;
            image.verify(stage)?;
            if let Some(sim) = &mut simulation {
                let expected = image
                    .simulation()
                    .ok_or("stage projection lost during catch-up")?;
                input_steps += 1;
                if sim.poll != expected.poll {
                    first_input_mismatch.get_or_insert(stage.frame());
                }
                // Never reseed from a later frame after an unsupported transition.
                if sim.movement.is_some() && expected.movement.is_some() {
                    movement_steps += 1;
                    if sim.movement != expected.movement {
                        first_movement_mismatch.get_or_insert(stage.frame());
                    }
                } else {
                    sim.movement = None;
                }
            }
            replayed += 1;
        }
        Ok(Audit {
            trial_bytes,
            input_steps,
            movement_steps,
            first_input_mismatch,
            first_movement_mismatch,
            start_frame: oldest.frame(),
            end_frame: current.frame(),
            restored_bytes: restored.bytes,
            restore_us: micros,
            created: births,
            removed: deaths,
            replayed,
        })
    }
}
