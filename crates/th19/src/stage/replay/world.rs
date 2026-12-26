//! Cross-process comparisons must never depend on allocation addresses,
//! heap order, stale free-list data or the draw pass. Read only Stage
//! snapshots, including the ones rebuilt during overlapping corrections.
use super::*;
use sha2::{Digest, Sha256};

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub(super) struct World {
    frame: u32,
    native_frame: u32,
    inputs: [u32; 2],
    rng: [u32; 4],
    wave: Sequence,
    table: String,
    combat: Combat,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) timeout: Option<Timeout>,
    players: [[i32; 8]; 2],
    enemies: [usize; 2],
    // Included explicitly in the live check. Preserve the v10 recording
    // format and report these separately at round boundaries.
    #[serde(skip)]
    pub(super) enemy_ids: [u32; 2],
    actors: [String; 2],
    ecl: String,
    bullets: [usize; 2],
    shots: [String; 2],
    attacks: [usize; 2],
    attack_state: [String; 2],
    lasers: [usize; 2],
    laser_state: [String; 2],
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub(super) struct Timeout {
    flags: u32,
    limit: usize,
    remaining: usize,
    wins: [usize; 2],
}

impl Timeout {
    fn read(stage: &Stage, base: usize, combat: Combat) -> Result<Option<Self>> {
        if stage.frame() != 18000 || combat.lives.contains(&0) {
            return Ok(None);
        }
        let globals = base + layout::VERSUS_GLOBALS;
        Ok(Some(Self {
            flags: stage.round.flags,
            limit: get(stage, globals + 0xa5c)?,
            remaining: get(stage, globals + 0xa60)?,
            wins: [get(stage, globals + 0xbc)?, get(stage, globals + 0xc8 + 0xbc)?],
        }))
    }

    fn winner(&self, mut score: crate::bridge::Score) -> Result<u8> {
        // 115975 skips the award for a draw. Otherwise bit 22 selects
        // the side whose +BC win counter is incremented at 1159B6.
        if self.limit != 18000 || self.remaining != 0 || self.flags & 0x80000 == 0 {
            return Err("unverified timeout clock or result");
        }
        if self.flags & 0x300000 == 0x300000 {
            return Err("unsupported timeout draw");
        }
        let side = ((self.flags >> 22) & 1) as u8;
        score.award(side)?;
        if self.wins != score.0.map(usize::from) {
            return Err("native timeout score mismatch");
        }
        Ok(side)
    }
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

// The VM's main context starts at enemy + 0x10 (RVA 0x11183).
// The instruction dispatcher instead receives enemy + 0x1230 (0x1058b0).
// Keep this digest separate so older recordings retain their actor hashes.
fn script_fields(enemy: &Region, scripts: &mut Sha256) -> Result<()> {
    // Primary clock and cursor, operands set by 1028..1033, then the
    // two flag words including the bit counted by the -9889 wave gate.
    let mut data = [0; 44];
    if !enemy.read_at(0x10, &mut data[..12])
        || !enemy.read_at(0x6340, &mut data[12..36])
        || !enemy.read_at(0x639c, &mut data[36..])
    {
        return Err("missing enemy script state");
    }
    scripts.update(data);
    Ok(())
}

fn actor_hash(stage: &Stage, manager: usize, side: usize, scripts: &mut Sha256) -> Result<String> {
    let mut hash = Sha256::new();
    // Offline CPU tapes omit parallel contexts. Keep their references
    // comparable to offline replay, and check cursors on both trial seats.
    let compare_scripts = crate::native::trial_bridge();
    let mut node = get(stage, manager + 0x4b50)?;
    // Follow the native dispatch order, never the sorted heap addresses.
    for _ in 0..stage.enemies[side] {
        let actor = node.checked_sub(ENEMY_NODE).ok_or("missing enemy node")?;
        let generation = get(stage, actor + 0x6858)?;
        let enemy = stage.regions.get(&actor).ok_or("missing enemy")?;
        if enemy.kind != Kind::Enemy(side, generation) {
            return Err("enemy identity changed during world check");
        }
        script_fields(enemy, scripts)?;
        // Archived matches include these two legacy words at +0x516c
        // and +0x5170. The actual flags are in script_fields above.
        let mut record = [0; 44];
        record[..4].copy_from_slice(&(generation as u32).to_le_bytes());
        if !enemy.read_at(0x1230, &mut record[4..12])
            || !enemy.read_at(0x1278, &mut record[12..24])
            || !enemy.read_at(0x516c, &mut record[24..32])
            || !enemy.read_at(0x5634, &mut record[32..40])
            || !enemy.read_at(0x6238, &mut record[40..])
        {
            return Err("missing enemy state");
        }
        hash.update(record);
        #[cfg(feature = "trial-replay")]
        if stage.update == 90 && compare_scripts {
            let mut cursors = Vec::new();
            ecl::cursors(stage, actor, |cursor| cursors.push(cursor))?;
            report(
                json!({"event":"opening_enemy","side":side,"fields":record.as_slice(),"cursors":cursors}),
            );
        }
        if compare_scripts {
            ecl::cursors(stage, actor, |cursor| {
                hash.update([1]);
                hash.update(cursor);
            })?;
            hash.update([0]);
        }
        node = get(stage, node + 4)?;
    }
    if node != 0 {
        return Err("wrong confirmed enemy count");
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn shot_hash(stage: &Stage, pool: usize, side: usize) -> Result<String> {
    let mut hash = Sha256::new();
    let region = stage.regions.get(&pool).ok_or("missing bullet pool")?;
    let mut node = get(stage, pool + 0x8156d8)?;
    // All three reads are within the same checked pool. Feed the same
    // little-endian field sequence to SHA in one call per bullet.
    let mut record = [0; 32];
    for _ in 0..stage.bullets[side] {
        let Some(offset) = node.checked_sub(pool + 0x60) else {
            return Err("missing bullet node");
        };
        let mut link = [0; 8];
        if !offset.is_multiple_of(0x1088)
            || offset / 0x1088 >= 2000
            || !region.read_at(offset + 0x60, &mut link)
            || u32_at(&link, 0) != node
            || !region.read_at(offset + 0x60 + 0x650, &mut record[4..28])
            || !region.read_at(offset + 0x60 + 0x1044, &mut record[28..])
        {
            return Err("invalid confirmed bullet");
        }
        record[..4].copy_from_slice(&(offset as u32).to_le_bytes());
        hash.update(record);
        node = u32_at(&link, 4);
    }
    if node != 0 {
        return Err("wrong confirmed bullet count");
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn attack_hash(stage: &Stage, base: usize, root: usize) -> Result<(usize, String)> {
    let owner = attacks::controller(stage, root)?;
    let mut hash = Sha256::new();
    let bomb = get(stage, get(stage, root + 0x1c)? + 0x14)?;
    if bomb != 0 {
        let class = get(stage, bomb)?
            .checked_sub(base)
            .ok_or("invalid bomb class")?;
        hash.update(b"bomb");
        hash.update((class as u32).to_le_bytes());
        // Duration, current timer, power and side. Skip sprite IDs and pointers.
        digest_fields(
            &mut hash,
            stage,
            bomb,
            &[4, 8, 0xc, 0x10, 0x88, 0x8c, 0xb0, 0xb4, 0xc0],
        )?;
    }
    let mut count = 0;
    digest_fields(
        &mut hash,
        stage,
        get(stage, root + 0x38)?,
        &[0x20, 0x24, 0x28, 0x30, 0x34, 0x40],
    )?;
    digest_fields(
        &mut hash,
        stage,
        owner,
        &[4, 8, 0xc, 0x88, 0x8c, 0x90, 0xb0, 0xb4, 0xc0, 0xcc],
    )?;
    let mut node = get(stage, owner + attacks::HEAD)?;
    while node != 0 {
        let address = node.checked_sub(attacks::NODE).ok_or("missing attack")?;
        let class = get(stage, address)?
            .checked_sub(base)
            .ok_or("unknown attack")?;
        hash.update((class as u32).to_le_bytes());
        digest_fields(
            &mut hash,
            stage,
            address,
            &[0x10, 0x14, 0x18, 0x40, 0x4c, 0x54, 0x58, 0x5c, 0x60, 0x6c],
        )?;
        // Primary attacks write display-scaled X/Y to +0x70/+0x74
        // (e.g. Ran 0x19816, Yachie 0x21b01/0x21b82). Snapshot them
        // locally, but compare world coordinates across resolutions.
        if !attacks::PRIMARY_ATTACKS
            .iter()
            .any(|&(_, vt, _)| vt == class)
        {
            digest_fields(&mut hash, stage, address, &[0x70, 0x74])?;
        }
        digest_fields(&mut hash, stage, address, &[0x78, 0x774])?;
        count += 1;
        if count > MAX_ATTACKS {
            return Err("cyclic attack list");
        }
        node = get(stage, node + 4)?;
    }
    Ok((count, format!("{:x}", hash.finalize())))
}

fn laser_hash(stage: &Stage, base: usize, root: usize) -> Result<(usize, String)> {
    let manager = attacks::laser_manager(stage, root)?;
    let count = get(stage, manager + 0x38)?;
    let mut link = get(stage, manager + 0x14)?;
    let mut hash = Sha256::new();
    for _ in 0..count {
        let laser = link.checked_sub(8).ok_or("missing laser")?;
        let class = get(stage, laser)?
            .checked_sub(base)
            .ok_or("unknown laser")?;
        hash.update((class as u32).to_le_bytes());
        digest_fields(
            &mut hash,
            stage,
            laser,
            &[
                0x18, 0x1c, 0x20, 0x24, 0x28, 0x2c, 0x38, 0x3c, 0x60, 0x64, 0x68, 0x84, 0x94, 0x87c,
            ],
        )?;
        if class == attacks::CURVE_CLASS {
            // Only active records are initialized at 0x127b1e.
            // +0x38 also contains preserved bits from heap storage.
            let active = get(stage, laser + 0x870)?;
            let collisions = get(stage, laser + 0x868)?;
            digest_fields(&mut hash, stage, laser, &[0x8a8, 0x870])?;
            for i in 0..active {
                digest_fields(
                    &mut hash,
                    stage,
                    collisions + i * 0x3c,
                    &[0, 4, 8, 0x18, 0x1c, 0x24, 0x28, 0x2c],
                )?;
            }
            let mut segment = get(stage, laser + attacks::CURVE_SEGMENTS)?;
            let mut count = 0;
            while segment != 0 {
                if count >= MAX_ATTACKS {
                    return Err("invalid confirmed curved laser");
                }
                digest_fields(&mut hash, stage, segment, &[8, 0xc, 0x10, 0x14, 0x18, 0x1c])?;
                segment = get(stage, segment)?;
                count += 1;
            }
            hash.update((count as u32).to_le_bytes());
        } else {
            digest_fields(
                &mut hash,
                stage,
                get(stage, laser + 0x868)?,
                &[0, 4, 8, 0x18, 0x1c, 0x24, 0x38],
            )?;
        }
        link = get(stage, link + 4)?;
    }
    if link != 0 {
        return Err("invalid confirmed laser list");
    }
    Ok((count, format!("{:x}", hash.finalize())))
}

// Vanilla v1.10c All selector, indexed by card ID. Class RVA and
// allocation size from the constructor switch at RVA 0xdf87c.
const CARDS: [(usize, usize); crate::bridge::Pick::CARD_COUNT as usize] = [
    (0x1a823c, 0x60),
    (0x1a81dc, 0x64),
    (0x1a817c, 0x60),
    (0x1a811c, 0x64),
    (0x1a80bc, 0x60),
    (0x1a7e1c, 0x64),
    (0x1a7dbc, 0x64),
    (0x1a7d5c, 0x64),
    (0x1a7cfc, 0x64),
    (0x1a805c, 0x60),
    (0x1a7ffc, 0x60),
    (0x1a7f9c, 0x60),
    (0x1a7f3c, 0x60),
    (0x1a7edc, 0x64),
    (0x1a7e7c, 0x64),
    (0x1a7c9c, 0x64),
    (0x1a7c3c, 0x60),
    (0x1a7bdc, 0x64),
    (0x1a7b7c, 0x64),
    (0x1a7b1c, 0x64),
    (0x1a7abc, 0x60),
    (0x1a7a5c, 0x60),
    (0x1a79fc, 0x60),
    (0x1a799c, 0x60),
    (0x1a793c, 0x60),
    (0x1a78dc, 0x60),
    (0x1a787c, 0x60),
    (0x1a781c, 0x64),
    (0x1a77bc, 0x60),
    (0x1a775c, 0x64),
    (0x1a76fc, 0x60),
    (0x1a769c, 0x64),
    (0x1a763c, 0x60),
    (0x1a75dc, 0x64),
    (0x1a757c, 0x60),
    (0x1a751c, 0x64),
    (0x1a74bc, 0x60),
    (0x1a745c, 0x64),
    (0x1a73fc, 0x60),
];

// Priority 26 owns an intrusive list. Its manager snapshot only
// contains the head, not the mutable state in the equipped card.
pub(super) fn capture_cards(
    stage: &mut Stage,
    prior: Option<&Stage>,
    base: usize,
    live: &Allocations,
) -> Result<()> {
    for side in 0..2 {
        let root = base + ROOT + side * STRIDE;
        let manager = get(stage, root + 0x20)?;
        let node = get(stage, manager + 0x20)?;
        let addr = node.checked_sub(0xc).ok_or("missing trial card")?;
        let len = live.size(addr).ok_or("untracked trial card")?;
        let mut buf = [0u8; 0x64];
        if !matches!(len, 0x60 | 0x64)
            || live.is_array(addr)
            || !live.reader(addr, len)?.read(addr, &mut buf[..len])
        {
            return Err("invalid trial card storage");
        }
        let id = u32_at(&buf, 4);
        let class = u32_at(&buf, 0)
            .checked_sub(base)
            .ok_or("invalid trial card class")?;
        if CARDS.get(id) != Some(&(class, len))
            || u32_at(&buf, 0xc) != addr
            || u32_at(&buf, 0x10) != 0
            || u32_at(&buf, 0x5c) != root
        {
            report(
                json!({"event":"invalid_card","side":side,"id":id,"class_rva":class,"size":len}),
            );
            return Err("invalid trial card identity");
        }
        stage.insert(prior, addr, Kind::Core("ability_card"), &buf[..len])?;
    }
    Ok(())
}

impl World {
    // On v1.10c the firing loop at 0x14e808 walks a separate list, even
    // when both player selection words at +0x94 are zero. Compare the
    // equipped classes, independent of process addresses, before GO.
    pub(super) fn starting_cards(
        &self,
        memory: &impl GameMemory,
        base: usize,
        picks: [crate::bridge::Pick; 2],
    ) -> Result<[u32; 2]> {
        if self
            .players
            .iter()
            .zip(picks)
            .any(|(player, p)| player[..2] != [i32::from(p.character), i32::from(p.card)])
        {
            report(json!({"event":"selection_mismatch","expected":picks,"players":self.players}));
            return Err("unexpected starting character or card");
        }
        let actual = Self::equipped_cards(memory, base)?;
        if picks
            .iter()
            .zip(actual)
            .any(|(p, c)| CARDS[usize::from(p.card)].0 != c as usize)
        {
            report(json!({"event":"card_mismatch","picks":picks,"equipped":actual}));
            return Err("equipped card differs from the agreed choice");
        }
        Ok(actual)
    }

    fn equipped_cards(memory: &impl GameMemory, base: usize) -> Result<[u32; 2]> {
        let mut cards = [0; 2];
        let read = |ptr: usize, offset: usize| {
            ptr.checked_add(offset)
                .and_then(|a| word(memory, a))
                .map(|w| w as usize)
                .ok_or("missing ability card data")
        };
        for (side, class) in cards.iter_mut().enumerate() {
            let root = base + ROOT + side * STRIDE;
            let manager = read(root, 0x20)?;
            let node = read(manager, 0x20)?;
            if node == 0 || read(node, 4)? != 0 {
                return Err("unexpected starting ability cards");
            }
            let card = read(node, 0)?;
            if read(card, 0x5c)? != root {
                return Err("incorrect ability card owner");
            }
            *class = read(card, 0)?
                .checked_sub(base)
                .filter(|rva| *rva < 0x1c0000)
                .ok_or("unsupported ability card type")? as u32;
        }
        Ok(cards)
    }

    pub(super) fn check(&self) -> crate::bridge::WorldCheck {
        fn tag(value: &impl serde::Serialize) -> u32 {
            u32::from_le_bytes(network::checksum(value)[..4].try_into().unwrap())
        }
        crate::bridge::WorldCheck {
            digest: network::checksum(&(self, self.enemy_ids)),
            inputs: self.inputs,
            rng: self.rng,
            tags: [
                tag(&(self.frame, self.native_frame)),
                tag(&self.players[0]),
                tag(&self.players[1]),
                tag(&self.combat),
                tag(&(&self.wave, &self.table)),
                tag(&(self.enemies, &self.actors, self.enemy_ids)),
                tag(&(self.bullets, &self.shots)),
                tag(&(self.attacks, &self.attack_state)),
                tag(&(self.lasers, &self.laser_state)),
                tag(&self.ecl),
            ],
        }
    }

    pub(super) fn winner(&self, score: crate::bridge::Score) -> Result<Option<u8>> {
        if let Some(timeout) = &self.timeout {
            if !self.combat.lives.iter().all(|n| (1..=2).contains(n)) {
                return Err("invalid timeout lives");
            }
            return timeout.winner(score).map(Some);
        }
        match self.combat.lives {
            [0, 0] => Err("simultaneous knockout"),
            [0, 1..=2] if self.combat.state[0] == 2 => Ok(Some(1)),
            [1..=2, 0] if self.combat.state[1] == 2 => Ok(Some(0)),
            _ => Ok(None),
        }
    }
    pub(super) fn index_from(&self, start: u32) -> usize {
        (self.frame - start) as usize
    }

    pub(super) fn read(stage: &Stage, base: usize) -> Result<Self> {
        let combat = Combat::read(stage, base)?;
        let mut players = [[0; 8]; 2];
        let mut lasers = [0; 2];
        let mut laser_state: [String; 2] = Default::default();
        let mut attacks = [0; 2];
        let mut attack_state: [String; 2] = Default::default();
        let mut actors = [String::new(), String::new()];
        let mut scripts = Sha256::new();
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
            (lasers[side], laser_state[side]) = laser_hash(stage, base, root)?;
            (attacks[side], attack_state[side]) = attack_hash(stage, base, root)?;
            let manager = get(stage, root + 8)?;
            scripts.update((stage.enemies[side] as u32).to_le_bytes());
            // Script reads -9887 and -9886 (RVAs 0xfe0db and 0xfe0ef).
            digest_fields(&mut scripts, stage, manager, &[0x40, 0x44])?;
            actors[side] = actor_hash(stage, manager, side, &mut scripts)?;
            shots[side] = shot_hash(stage, get(stage, root)?, side)?;
        }
        Ok(Self {
            frame: stage.update,
            native_frame: stage.frame(),
            inputs: stage.round.inputs,
            rng: Round::rng(stage, base).ok_or("missing world RNG")?,
            wave: Sequence::read(stage, base)?,
            table: wave_table(stage, base)?,
            timeout: Timeout::read(stage, base, combat)?,
            combat,
            players,
            enemies: stage.enemies,
            enemy_ids: [
                get(stage, base + ENEMY_IDS)? as u32,
                get(stage, base + ENEMY_IDS + 4)? as u32,
            ],
            actors,
            ecl: format!("{:x}", scripts.finalize()),
            bullets: stage.bullets,
            shots,
            attacks,
            attack_state,
            lasers,
            laser_state,
        })
    }
}

#[derive(Default)]
pub(super) struct Confirmations {
    pub(super) through: usize,
}

impl Confirmations {
    // The recorder owns a single forward stream. A held native frame
    // still produces a distinct update, including the final tail sample.
    pub(super) fn record(
        &mut self,
        stage: &Stage,
        base: usize,
        frame: u32,
        confirmed: usize,
        out: &mut Vec<World>,
    ) -> Result<()> {
        if confirmed == 0 && self.through == 0 {
            return Ok(());
        }
        if confirmed != self.through + 1 {
            return Err("nonconsecutive recording");
        }
        let mut world = World::read(stage, base)?;
        world.frame = frame;
        out.push(world);
        self.through = confirmed;
        Ok(())
    }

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
                .find(|s| s.update == frame)
                .ok_or("lost unconfirmed native checkpoint")?;
            out.push(World::read(stage, base)?);
            self.through += 1;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_requires_a_decisive_native_award() {
        let score = crate::bridge::Score([0, 1]);
        let mut t = Timeout { flags: 0x4680000, limit: 18000, remaining: 0, wins: [0, 2] };
        assert_eq!(t.winner(score), Ok(1));
        t.flags &= !0x400000;
        assert!(t.winner(score).is_err());
        t.wins = [1, 1];
        assert_eq!(t.winner(score), Ok(0));
        t.remaining = 1;
        assert!(t.winner(score).is_err());
        t.remaining = 0;
        t.flags |= 0x300000;
        assert!(t.winner(score).is_err());
        t.flags = layout::ROUND_ACTIVE;
        assert!(t.winner(score).is_err());
    }

    fn empty() -> Stage {
        Stage::empty(Round {
            address: 1,
            flags: layout::ROUND_ACTIVE,
            inputs: [0; 2],
            frame: 420,
        })
    }

    fn put(bytes: &mut [u8], offset: usize, value: usize) {
        bytes[offset..offset + 4].copy_from_slice(&(value as u32).to_le_bytes());
    }

    #[test]
    fn attack_checks_ignore_only_verified_display_coordinates() {
        let check = |class, len, world, pixel| {
            let mut stage = empty();
            let mut root = [0; 0x40];
            put(&mut root, 0x38, 0x2000);
            put(&mut root, 0x1c, 0x2000);
            let mut manager = [0; 0x50];
            put(&mut manager, 0x18, 0x3000);
            let mut owner = [0; 0xd8];
            put(&mut owner, attacks::HEAD, 0x4000 + attacks::NODE);
            let mut child = vec![0; len];
            put(&mut child, 0, class);
            put(&mut child, 0x10, world);
            put(&mut child, 0x70, pixel);
            put(&mut child, 0x74, pixel);
            stage
                .insert(None, 0x1000, Kind::Core("root"), &root)
                .unwrap();
            stage
                .insert(None, 0x2000, Kind::Manager(0, 29), &manager)
                .unwrap();
            stage
                .insert(None, 0x3000, Kind::Core("attack_controller"), &owner)
                .unwrap();
            stage
                .insert(None, 0x4000, Kind::Attack(child.len()), &child)
                .unwrap();
            attack_hash(&stage, 0, 0x1000).unwrap()
        };
        for (_, class, len) in attacks::PRIMARY_ATTACKS {
            assert_eq!(check(class, len, 42, 100), check(class, len, 42, 200));
            assert_ne!(check(class, len, 42, 100), check(class, len, 43, 100));
        }
        assert_ne!(
            check(0x1a8ab8, 0x7b8, 42, 100),
            check(0x1a8ab8, 0x7b8, 42, 200)
        );
    }

    #[test]
    fn every_card_captures_its_full_object_on_both_seats() {
        let base = 0x400000;
        for (id, &(class, len)) in CARDS.iter().enumerate() {
            let mut cards = [vec![0u8; len], vec![0u8; len]];
            let mut live = Allocations::default();
            let mut stage = empty();
            for (side, card) in cards.iter_mut().enumerate() {
                let root = base + ROOT + side * STRIDE;
                let manager = 0x20000 + side * 0x2000;
                let addr = card.as_mut_ptr();
                put(card, 0, base + class);
                put(card, 4, id);
                put(card, 0xc, addr.addr());
                put(card, 0x5c, root);
                if len > 0x60 {
                    put(card, 0x60, 123 + side);
                }
                // SAFETY: Both vectors stay allocated through capture.
                unsafe { live.register(addr, len) };
                let mut image = [0; 0x24];
                put(&mut image, 0x20, addr.addr() + 0xc);
                stage
                    .insert(None, manager, Kind::Manager(side, 26), &image)
                    .unwrap();
                stage
                    .insert(
                        None,
                        root + 0x20,
                        Kind::Core("root"),
                        &(manager as u32).to_le_bytes(),
                    )
                    .unwrap();
            }
            capture_cards(&mut stage, None, base, &live).unwrap();
            assert_eq!(
                World::equipped_cards(&stage, base).unwrap(),
                [class as u32; 2]
            );
            for card in &cards {
                let mut actual = vec![0; len];
                assert!(stage.read(card.as_ptr().addr(), &mut actual));
                assert_eq!(&actual, card);
            }
        }
    }

    #[test]
    fn same_card_index_can_equip_different_firing_classes() {
        let observe = |base: usize, second: usize, next: usize, wrong_owner: bool| {
            let mut stage = empty();
            for side in 0..2 {
                let root = base + ROOT + side * STRIDE;
                let manager = base + 0x300000 + side * 0x1000;
                let node = manager + 0x200;
                let card = manager + 0x400;
                let mut image = [0; 0x460];
                put(&mut image, 0x20, node);
                put(&mut image, 0x200, card);
                put(&mut image, 0x204, next);
                put(
                    &mut image,
                    0x400,
                    base + if side == 0 { 0x1a823c } else { second },
                );
                put(&mut image, 0x45c, root + usize::from(wrong_owner));
                stage
                    .insert(
                        None,
                        root + 0x20,
                        Kind::Core("root"),
                        &(manager as u32).to_le_bytes(),
                    )
                    .unwrap();
                stage
                    .insert(None, manager, Kind::Manager(side, 26), &image)
                    .unwrap();
            }
            World::equipped_cards(&stage, base)
        };
        let left = observe(0x400000, 0x1a823c, 0, false).unwrap();
        assert_eq!(left, observe(0x600000, 0x1a823c, 0, false).unwrap());
        assert_ne!(left, observe(0x400000, 0x1a811c, 0, false).unwrap());
        assert!(observe(0x400000, 0x1a823c, 1, false).is_err());
        assert!(observe(0x400000, 0x1a823c, 0, true).is_err());
    }

    #[test]
    fn script_check_follows_the_native_enemy_base_without_changing_recording_hashes() {
        let hashes = |offset, value| {
            let mut stage = empty();
            let actor = 0x20000;
            stage.enemies[0] = 1;
            let first = ((actor + ENEMY_NODE) as u32).to_le_bytes();
            stage
                .insert(None, 0x14b50, Kind::Manager(0, 35), &first)
                .unwrap();
            let mut enemy = vec![0; ENEMY_LEN];
            for (i, at) in [
                0x6858, 0x1230, 0x1234, 0x1278, 0x127c, 0x1280, 0x516c, 0x5170, 0x5634, 0x5638,
                0x6238,
            ]
            .into_iter()
            .enumerate()
            {
                put(&mut enemy, at, i + 1);
            }
            put(&mut enemy, offset, value);
            stage
                .insert(None, actor, Kind::Enemy(0, 1), &enemy)
                .unwrap();
            let mut scripts = Sha256::new();
            let actors = actor_hash(&stage, 0x10000, 0, &mut scripts).unwrap();
            (actors, scripts.finalize())
        };
        let baseline = hashes(0, 0);
        let legacy: Vec<_> = (1u32..=11).flat_map(u32::to_le_bytes).collect();
        assert_eq!(baseline.0, format!("{:x}", Sha256::digest(legacy)));
        for offset in [0x10, 0x14, 0x18, 0x6340, 0x6354, 0x639c, 0x63a0] {
            let changed = hashes(offset, 1 << 28);
            assert_eq!(baseline.0, changed.0);
            assert_ne!(baseline.1, changed.1, "missed {offset:#x}");
        }
        assert_eq!(baseline, hashes(0xc, 0x12345678)); // active context pointer
    }

    #[test]
    fn enemies_follow_dispatch_order_independent_of_heap_addresses() {
        let actors = |addresses: [usize; 2], generations: [usize; 2], x: usize| {
            let mut stage = empty();
            stage.enemies[0] = 2;
            let first = ((addresses[0] + ENEMY_NODE) as u32).to_le_bytes();
            stage
                .insert(None, 0x10000 + 0x4b50, Kind::Manager(0, 35), &first)
                .unwrap();
            for (i, &address) in addresses.iter().enumerate() {
                let mut enemy = vec![0; ENEMY_LEN];
                put(&mut enemy, 0x6858, generations[i]);
                put(&mut enemy, 0x1230, x);
                if i == 0 {
                    put(&mut enemy, ENEMY_NODE + 4, addresses[1] + ENEMY_NODE);
                }
                stage
                    .insert(None, address, Kind::Enemy(0, generations[i]), &enemy)
                    .unwrap();
            }
            actor_hash(&stage, 0x10000, 0, &mut Sha256::new()).unwrap()
        };
        let original = actors([0x20000, 0x30000], [17, 18], 40);
        assert_eq!(original, actors([0x50000, 0x40000], [17, 18], 40));
        assert_ne!(original, actors([0x20000, 0x30000], [18, 17], 40));
        assert_ne!(original, actors([0x20000, 0x30000], [17, 18], 41));
    }

    #[test]
    fn projectile_identity_is_relative_to_the_pool() {
        let shot = |pool: usize, slot: usize, velocity: usize| {
            let mut stage = empty();
            stage.bullets[1] = 1;
            let address = pool + 0x60 + slot * 0x1088;
            let mut data = vec![0; 0x815728];
            put(&mut data, 0x8156d8, address);
            if slot < 2000 {
                let bullet = &mut data[address - pool..];
                put(bullet, 0, address);
                put(bullet, 0x65c, velocity);
                put(bullet, 0x1044, 7);
            }
            stage
                .insert(None, pool, Kind::Manager(1, 37), &data)
                .unwrap();
            shot_hash(&stage, pool, 1)
        };
        // Slot 168's motion fields straddle two checkpoint pages.
        let mut expected = Sha256::new();
        expected.update((168u32 * 0x1088).to_le_bytes());
        let mut motion = [0; 24];
        put(&mut motion, 12, 60);
        expected.update(motion);
        expected.update(7u32.to_le_bytes());
        assert_eq!(
            shot(0x10000, 168, 60).unwrap(),
            format!("{:x}", expected.finalize())
        );
        let a = shot(0x10000, 10, 60).unwrap();
        assert_eq!(a, shot(0x30000, 10, 60).unwrap());
        assert_ne!(a, shot(0x10000, 11, 60).unwrap());
        assert_ne!(a, shot(0x10000, 10, 61).unwrap());
        assert!(shot(0x10000, 2000, 60).is_err());
    }

    #[test]
    fn held_clocks_retain_distinct_updates_and_evict_only_the_oldest() {
        let mut history = History::default();
        for step in 0..=39 {
            let mut stage = empty();
            stage.update += step;
            history.push(stage);
        }
        for depth in 0..=MAX_REWIND {
            let stage = history.checkpoint(depth).unwrap();
            assert_eq!(stage.frame(), 420);
            assert_eq!(stage.update, 459 - depth as u32);
        }
        assert!(history.checkpoint(MAX_REWIND + 1).is_err());
    }

    // A real match may never fill the two fixed pools. Exercise all
    // slots, including the final nodes, without modifying game memory.
    #[test]
    fn dense_history_restores_both_full_pools_and_changing_actor_lists() {
        let mut history = History::default();
        let mut pool = vec![0; 0x815728];
        let mut enemy = vec![0; ENEMY_LEN];
        let mut signatures = Vec::new();
        for t in 0..=MAX_REWIND {
            let mut stage = empty();
            stage.round.frame += t as u32;
            stage.update = stage.round.frame;
            let mut hashes = Vec::new();
            for side in 0..2 {
                let base = 0x1000000 + side * 0x2000000;
                let manager = base + 0x900000;
                let node = |i| base + 0x60 + 0x1088 * i;
                put(&mut pool, 0x8156d8, node(0));
                for i in 0..2000 {
                    let offset = node(i) - base;
                    put(&mut pool, offset, node(i));
                    put(
                        &mut pool,
                        offset + 4,
                        if i == 1999 { 0 } else { node(i + 1) },
                    );
                    put(&mut pool, offset + 0x650, t + i);
                }
                stage.bullets[side] = bullet_count(&pool, base).unwrap();
                stage
                    .insert(history.latest(), base, Kind::Manager(side, 37), &pool)
                    .unwrap();
                let count = 128 + (t + side) % 2;
                stage.enemies[side] = count;
                let actor = |i| manager + 0x10000 + i * ENEMY_LEN;
                let first = ((actor(0) + ENEMY_NODE) as u32).to_le_bytes();
                stage
                    .insert(
                        history.latest(),
                        manager + 0x4b50,
                        Kind::Manager(side, 35),
                        &first,
                    )
                    .unwrap();
                for i in 0..count {
                    put(
                        &mut enemy,
                        ENEMY_NODE + 4,
                        if i + 1 == count {
                            0
                        } else {
                            actor(i + 1) + ENEMY_NODE
                        },
                    );
                    put(&mut enemy, 0x6858, i);
                    put(&mut enemy, 0x1230, t + i);
                    stage
                        .insert(history.latest(), actor(i), Kind::Enemy(side, i), &enemy)
                        .unwrap();
                }
                hashes.push((
                    shot_hash(&stage, base, side).unwrap(),
                    actor_hash(&stage, manager, side, &mut Sha256::new()).unwrap(),
                ));
            }
            assert_eq!(stage.bullets, [2000; 2]);
            assert_eq!(hashes[0].0, hashes[1].0);
            assert_ne!(hashes[0].1, hashes[1].1);
            assert!(!signatures.contains(&hashes));
            signatures.push(hashes);
            history.push(stage);
        }
        let mut image = StageImage::new(history.latest().unwrap());
        for depth in (0..=MAX_REWIND).rev() {
            let stage = history.checkpoint(depth).unwrap();
            let changes = image.restore(stage).unwrap();
            if depth < MAX_REWIND {
                assert_eq!((changes.created, changes.removed), (1, 1));
            }
            image.verify(stage).unwrap();
        }
    }

    #[test]
    fn missing_or_reversed_confirmations_cannot_advance_the_cursor() {
        let history = History::default();
        let mut confirmed = Confirmations { through: 1 };
        let mut out = Vec::new();
        for next in [0, 1, 2] {
            assert_eq!(
                confirmed.collect(&history, 1, 420, next, &mut out).is_ok(),
                next == 1
            );
            assert_eq!(confirmed.through, 1);
            assert!(out.is_empty());
        }
    }
}
