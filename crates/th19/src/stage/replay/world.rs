//! Cross-process comparisons must never depend on allocation addresses,
//! heap order, stale free-list data or the draw pass. Read only Stage
//! snapshots, including the ones rebuilt during overlapping corrections.
use super::*;
use sha2::{Digest, Sha256};

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub(super) struct World {
    frame: u32,
    inputs: [u32; 2],
    rng: [u32; 4],
    wave: Sequence,
    table: String,
    combat: Combat,
    players: [[i32; 8]; 2],
    enemies: [usize; 2],
    actors: [String; 2],
    bullets: [usize; 2],
    shots: [String; 2],
}

fn get(stage: &Stage, address: usize) -> Result<usize> {
    word(stage, address)
        .map(|v| v as usize)
        .ok_or("missing world field")
}

fn digest_fields(hash: &mut Sha256, stage: &Stage, address: usize, fields: &[usize]) -> Result<()> {
    for &at in fields {
        hash.update((get(stage, address + at)? as u32).to_le_bytes());
    }
    Ok(())
}

fn wave_table(stage: &Stage, base: usize) -> Result<String> {
    let globals = base + layout::VERSUS_GLOBALS;
    let count = get(stage, globals + 0x9b4)?;
    if !(1..=256).contains(&count) {
        return Err("unsupported wave count");
    }
    let mut choices = [0; 1024];
    let mut order = [0; 1024];
    let mut script = [0; 45 * 4];
    if !stage.read(globals + 0x1b4, &mut choices[..4 * count])
        || !stage.read(globals + 0x5b4, &mut order)
        || !stage.read(base + 0x2374f0, &mut script)
    {
        return Err("missing wave state");
    }
    let mut hash = Sha256::new();
    hash.update((count as u32).to_le_bytes());
    hash.update(&choices[..4 * count]);
    hash.update(order);
    hash.update(script);
    Ok(format!("{:x}", hash.finalize()))
}

fn actor_hash(stage: &Stage, manager: usize, side: usize) -> Result<String> {
    let mut hash = Sha256::new();
    let mut node = get(stage, manager + 0x4b50)?;
    // Follow the native dispatch order, never the sorted heap addresses.
    for _ in 0..stage.enemies[side] {
        let actor = node.checked_sub(ENEMY_NODE).ok_or("missing enemy node")?;
        let generation = get(stage, actor + 0x6858)?;
        if stage.regions.get(&actor).map(|r| r.kind) != Some(Kind::Enemy(side, generation)) {
            return Err("enemy identity changed during world check");
        }
        // Native position and motion operands (0xf9e5d, 0xfd83c), ECL
        // flags, counters and the allocation-independent generation.
        digest_fields(
            &mut hash,
            stage,
            actor,
            &[
                0x6858, 0x1230, 0x1234, 0x1278, 0x127c, 0x1280, 0x516c, 0x5170, 0x5634, 0x5638,
                0x6238,
            ],
        )?;
        node = get(stage, node + 4)?;
    }
    if node != 0 {
        return Err("wrong confirmed enemy count");
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn shot_hash(stage: &Stage, pool: usize, side: usize) -> Result<String> {
    let mut hash = Sha256::new();
    let mut node = get(stage, pool + 0x8156d8)?;
    for _ in 0..stage.bullets[side] {
        let Some(offset) = node.checked_sub(pool + 0x60) else {
            return Err("missing bullet node");
        };
        if !offset.is_multiple_of(0x1088) || offset / 0x1088 >= 2000 || get(stage, node)? != node {
            return Err("invalid confirmed bullet");
        }
        hash.update((offset as u32).to_le_bytes());
        // Position, velocity and state used at 0xf189b..0xf18fd.
        digest_fields(
            &mut hash,
            stage,
            node,
            &[0x650, 0x654, 0x658, 0x65c, 0x660, 0x664, 0x1044],
        )?;
        node = get(stage, node + 4)?;
    }
    if node != 0 {
        return Err("wrong confirmed bullet count");
    }
    Ok(format!("{:x}", hash.finalize()))
}

impl World {
    pub(super) fn read(stage: &Stage, base: usize) -> Result<Self> {
        let mut players = [[0; 8]; 2];
        let mut actors = [String::new(), String::new()];
        let mut shots = [String::new(), String::new()];
        for side in 0..2 {
            let root = base + ROOT + side * STRIDE;
            let player = get(stage, root + 4)?;
            let stats = base + layout::VERSUS_GLOBALS + side * 0xc8;
            players[side] = [
                get(stage, stats + 0xc)? as i32,
                get(stage, stats + 0x94)? as i32,
                get(stage, player + 0x698)? as i32,
                get(stage, player + 0x69c)? as i32,
                get(stage, player + 0x6f0)? as i32,
                get(stage, player + 0x6f4)? as i32,
                get(stage, player + 0x6f8)? as i32,
                get(stage, player + 0x2070)? as i32,
            ];
            actors[side] = actor_hash(stage, get(stage, root + 8)?, side)?;
            shots[side] = shot_hash(stage, get(stage, root)?, side)?;
        }
        Ok(Self {
            frame: stage.frame(),
            inputs: stage.round.inputs,
            rng: Round::rng(stage, base).ok_or("missing world RNG")?,
            wave: Sequence::read(stage, base)?,
            table: wave_table(stage, base)?,
            combat: Combat::read(stage, base)?,
            players,
            enemies: stage.enemies,
            actors,
            bullets: stage.bullets,
            shots,
        })
    }
}

#[derive(Default)]
pub(super) struct Confirmations {
    pub(super) through: usize,
}

impl Confirmations {
    // State k is the checkpoint *after* k input pairs. The next input
    // can be confirmed before the live dispatcher actually plays it.
    pub(super) fn collect(
        &mut self,
        history: &History,
        base: usize,
        start: u32,
        through: usize,
        out: &mut Vec<World>,
    ) -> Result<()> {
        if through < self.through {
            return Err("native confirmation reversed");
        }
        while self.through < through {
            let frame = start + self.through as u32 + 1;
            let stage = history
                .frames
                .iter()
                .find(|s| s.frame() == frame)
                .ok_or("lost unconfirmed native checkpoint")?;
            out.push(World::read(stage, base)?);
            self.through += 1;
        }
        Ok(())
    }
}
