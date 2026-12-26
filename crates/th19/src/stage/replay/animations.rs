//! Native shot simulation resolves sprite IDs via the animation pool. Keep
//! the active lists, free list head, serial number, and bounded pool slots.
//! Do not roll back graphics devices, resources or the draw command buffer.
use super::*;
pub(super) const LEN: usize = watch::ANIMATION_LEN;
const STRIDE: usize = 0x64c;
const POOL: usize = 0x754;
const FREE: usize = 0x64c076c;
const COUNT: usize = 65536;
const BLOCK: usize = 256;
const MAX_BLOCKS: usize = 80;
// Leave room for prediction to consume free slots while retaining the
// full 128-node validation horizon at the end of the branch.
const VALIDATE_FREE: usize = 128;
const RESERVE: usize = VALIDATE_FREE + 96;
// Thousands of slots can be live at once, including attack effects that
// aren't counted as projectiles. Reserve before any predicted allocation.
const SESSION_FREE: usize = RESERVE + 64 * BLOCK;
const ACTIVE: [usize; 4] = [0x714, 0x71c, 0x734, 0x73c];

fn block_address(manager: usize, index: usize) -> usize {
    manager + POOL + index / BLOCK * BLOCK * STRIDE
}

fn index_of(manager: usize, node: usize, link: usize) -> Result<usize> {
    let offset = node
        .checked_sub(manager + POOL + link)
        .ok_or("animation address underflow")?;
    if !offset.is_multiple_of(STRIDE) || offset / STRIDE >= COUNT {
        return Err("invalid animation node");
    }
    Ok(offset / STRIDE)
}

fn mark(seen: &mut [u64; COUNT / 64], index: usize) -> Result<()> {
    let mask = 1u64 << (index % 64);
    let entry = &mut seen[index / 64];
    if *entry & mask != 0 {
        return Err("duplicate animation node");
    }
    *entry |= mask;
    Ok(())
}

fn blocks(stage: &Stage) -> impl Iterator<Item = usize> + '_ {
    stage
        .regions
        .iter()
        .filter_map(|(&addr, r)| (r.kind == Kind::Core("sprites")).then_some(addr))
}

pub(super) fn block_count(stage: &Stage) -> usize {
    blocks(stage).count()
}

// Each saved page starts at a slot-block boundary plus a multiple of
// 4096. The first block begins at +0x754, so either of two OS pages
// can dirty one saved page. Include the short tail of every block.
fn written(dirty: &[bool], offset: usize, len: usize) -> bool {
    dirty[offset / PAGE] || dirty[(offset + len - 1) / PAGE]
}

fn block_written(dirty: &[bool], offset: usize) -> bool {
    dirty[offset / PAGE..=(offset + BLOCK * STRIDE - 1) / PAGE].contains(&true)
}

// Follow the live lists anywhere in the pool. Capture whole aligned groups of
// slots, including inactive neighbors that can be allocated during prediction.
// Keep prior groups until a new window starts. If the set grows, same_roots
// rejects the transition before any native rewind can occur.
pub(super) fn capture(
    stage: &mut Stage,
    prior: Option<&Stage>,
    memory: &impl GameMemory,
    manager: usize,
    live: &Allocations,
    buffer: &mut [u8],
) -> Result<()> {
    manager.checked_add(LEN).ok_or("animation base overflow")?;
    let dirty = if let (Some(last), Some(pool)) = (prior, live.pools.get(&manager)) {
        let mut dirty = vec![false; LEN.div_ceil(PAGE)];
        for i in pool.changes(last, stage)? {
            dirty[i] = true;
        }
        Some(dirty)
    } else {
        None
    };
    let mut copy = |stage: &mut Stage, address, len, name| {
        let data = buffer.get_mut(..len).ok_or("short animation scratch")?;
        if name == "sprites"
            && let Some(old) = prior.and_then(|s| s.regions.get(&address))
            && live.size(manager) == Some(LEN)
        {
            if old.kind != Kind::Core(name) || old.len != len {
                return Err("animation block changed");
            }
            stage.check_region(address, len)?;
            // Most of the session reserve stays untouched. Reuse its page
            // lists without iterating over every saved page on every tick.
            if dirty
                .as_ref()
                .is_some_and(|d| !block_written(d, address - manager))
            {
                stage.bytes += len;
                stage.regions.insert(address, old.clone());
                return Ok(());
            }
            let reader = live.reader(manager, LEN)?;
            let mut region = old.clone();
            for (i, page) in old.pages.iter().enumerate() {
                let offset = address - manager + i * PAGE;
                if dirty
                    .as_ref()
                    .is_some_and(|d| !written(d, offset, page.len()))
                {
                    continue;
                }
                if !reader.same_bytes(offset, page)? {
                    region.pages[i] = pages::read(&reader, address + i * PAGE, page.len())?;
                    stage.fresh_bytes += page.len();
                }
            }
            stage.bytes += len;
            stage.regions.insert(address, region);
            return Ok(());
        }
        if !memory.read(address, data) {
            return Err("animation allocation unreadable");
        }
        stage.insert(prior, address, Kind::Core(name), data)
    };
    for (offset, len, name) in [
        (0x714, 0x40, "sprite_lists"),
        (FREE, 0x14, "sprite_free"),
        (0x8200f7c, 4, "sprite_serial"),
    ] {
        copy(stage, manager + offset, len, name)?;
    }
    let mut count = 0;
    let mut ensure = |stage: &mut Stage, address| {
        if let Some(r) = stage.regions.get(&address) {
            return if r.kind == Kind::Core("sprites") {
                Ok(())
            } else {
                Err("overlapping animation group")
            };
        }
        if count >= MAX_BLOCKS {
            return Err("animation checkpoint budget exceeded");
        }
        copy(stage, address, BLOCK * STRIDE, "sprites")?;
        count += 1;
        Ok(())
    };
    if let Some(last) = prior {
        for address in blocks(last) {
            let relative = address
                .checked_sub(manager + POOL)
                .ok_or("animation owner changed")?;
            if !relative.is_multiple_of(BLOCK * STRIDE) || relative >= COUNT * STRIDE {
                return Err("animation owner changed");
            }
            ensure(stage, address)?;
        }
    }
    // A terminal audit has no next prediction. Check the same free list
    // horizon used by validate(), without extending the saved pool.
    let reserve = if prior.is_some_and(|p| p.update == stage.update) {
        VALIDATE_FREE
    } else {
        RESERVE
    };
    let sprites = walk(stage, manager, reserve, |s, addr| ensure(s, addr))?;
    effects(
        stage,
        prior,
        memory,
        sprites.into_iter(),
        live,
        buffer,
        "sprite_effect",
    )
}

// A continuous session cannot restart its history when the free list
// reaches a new block. Capture spare slots once, before the first live
// prediction. Future captures inherit the same blocks and remain strict.
pub(super) fn reserve_session(
    stage: &mut Stage,
    memory: &impl GameMemory,
    manager: usize,
    buffer: &mut [u8],
) -> Result<()> {
    let data = buffer
        .get_mut(..BLOCK * STRIDE)
        .ok_or("short sprite reserve scratch")?;
    walk(stage, manager, SESSION_FREE, |s, addr| {
        if s.regions
            .get(&addr)
            .is_some_and(|r| r.kind == Kind::Core("sprites"))
        {
            return Ok(());
        }
        if block_count(s) >= MAX_BLOCKS || !memory.read(addr, data) {
            return Err("unable to reserve animation groups");
        }
        s.insert(None, addr, Kind::Core("sprites"), data)
    })?;
    Ok(())
}

fn walk<M: GameMemory>(
    memory: &mut M,
    manager: usize,
    reserve: usize,
    mut ensure: impl FnMut(&mut M, usize) -> Result<()>,
) -> Result<Vec<usize>> {
    let mut effects = Vec::new();
    let mut seen = [0u64; COUNT / 64];
    let mut covered_groups = [false; COUNT / BLOCK];
    let mut fields = [0; 0x574 - 0x50c];
    for list in ACTIVE.into_iter().chain([FREE + 4]) {
        let mut node = word(memory, manager + list).ok_or("missing animation list")? as usize;
        let free = list == FREE + 4;
        let link = if free { 0x634 } else { 0x50c };
        let mut remaining = if free { reserve } else { BLOCK * MAX_BLOCKS };
        while node != 0 && remaining > 0 {
            let index = index_of(manager, node, link)?;
            mark(&mut seen, index)?;
            if !covered_groups[index / BLOCK] {
                ensure(memory, block_address(manager, index))?;
                covered_groups[index / BLOCK] = true;
            }
            // The active link and effect pointer share a short span.
            // Free nodes are near the end of the slot and only need the link.
            let bytes = if free {
                &mut fields[..8]
            } else {
                &mut fields[..]
            };
            if !memory.read(node, bytes) || u32_at(bytes, 0) != node - link {
                return Err("inconsistent animation link");
            }
            // A type 5 effect expires at timer 20 (0xdc250). Its timer
            // is at +0xf8 in a private buffer, outside the sprite pool.
            if !free && u32_at(bytes, 0x570 - 0x50c) != 0 {
                effects.push(node - link);
            }
            node = u32_at(bytes, 4);
            remaining -= 1;
        }
        if (free && remaining > 0) || (!free && node != 0) {
            return Err("invalid animation population");
        }
    }
    Ok(effects)
}

fn covered(stage: &Stage, address: usize) -> Result<()> {
    match stage.regions.get(&address) {
        Some(r) if r.kind == Kind::Core("sprites") && r.len == BLOCK * STRIDE => Ok(()),
        _ => Err("prediction left captured animation groups"),
    }
}

pub(super) fn validate(memory: &impl GameMemory, manager: usize, stage: &Stage) -> Result<()> {
    // The reader remains read-only. The mutable argument lets capture fill
    // its snapshot incrementally while using the same list checks.
    struct Reader<'a, T>(&'a T);
    impl<T: GameMemory> GameMemory for Reader<'_, T> {
        fn read(&self, address: usize, data: &mut [u8]) -> bool {
            self.0.read(address, data)
        }
    }
    let sprites = walk(&mut Reader(memory), manager, VALIDATE_FREE, |_, addr| {
        covered(stage, addr)
    })?;
    if sprites.len()
        != stage
            .regions
            .values()
            .filter(|r| matches!(r.kind, Kind::Core("sprite_effect") | Kind::SpriteEffect(..)))
            .count()
    {
        return Err("prediction changed active sprite effects");
    }
    for sprite in sprites {
        verify_effect_owners(memory, stage, sprite, 1)?;
        let address = word(stage, sprite + 0x570).ok_or("missing sprite effect")? as usize;
        if !stage
            .regions
            .get(&address)
            .is_some_and(|r| matches!(r.kind, Kind::Core("sprite_effect") | Kind::SpriteEffect(..)))
        {
            return Err("untracked sprite effect");
        }
    }
    Ok(())
}

// v1.10c 0x4a70 uses repeated single-precision operations. Taking a
// remainder changes the low bits. The loop exits after at most 34 turns.
fn local_angle(mut angle: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    if angle > PI {
        for _ in 0..34 {
            angle -= TAU;
            if angle <= PI {
                break;
            }
        }
    } else if angle < -PI {
        for _ in 0..34 {
            angle += TAU;
            if angle >= -PI {
                break;
            }
        }
    }
    angle
}

// The dispatch at 0xc50f0 checks visibility, layer state and both alpha
// bytes. Only the child transform paths 0xc7460, 0xc8210 and 0xc8780
// write local angles back. Do not dereference the parent pointer.
fn wraps_child(slot: &[u8]) -> bool {
    let flags = u32_at(slot, 0x4bc);
    slot[0x4b4] != 0
        && slot[0x4b5] != 0
        && u32_at(slot, 0x578) == 0
        && (slot[0x4af] != 0 || slot[0x4b3] != 0)
        && u32_at(slot, 0x564) != 0
        && flags & 0x100 == 0
        && match slot[0x4b7] {
            1 | 3 | 4 | 6 => true,
            5 | 7 => flags & 0x400000 == 0,
            _ => false,
        }
}

// Use the update lists, never last frame's scratch draw list. Addresses
// passed to the callback are derived from checked pool indices only.
pub(super) fn rotations(
    memory: &impl GameMemory,
    manager: usize,
    checkpoint: &Stage,
    effects: &mut Vec<usize>,
    mut apply: impl FnMut(usize, u32),
) -> Result<usize> {
    let pool = manager.checked_add(POOL).ok_or("animation base overflow")?;
    let mut seen = [0u64; COUNT / 64];
    // Only the visibility, links and effect fields are needed on
    // every live slot. Fetch angles separately for visible children.
    let mut slot = [0u8; 0x5fc];
    let mut covered_groups = [false; COUNT / BLOCK];
    let mut groups = 0;
    let mut writes = 0;
    for list in ACTIVE {
        let mut node = word(memory, manager + list).ok_or("missing active list")? as usize;
        while node != 0 {
            let index = index_of(manager, node, 0x50c)?;
            mark(&mut seen, index)?;
            if !covered_groups[index / BLOCK] {
                covered(checkpoint, block_address(manager, index))?;
                groups += 1;
                if groups > MAX_BLOCKS {
                    return Err("animation read budget exceeded");
                }
                covered_groups[index / BLOCK] = true;
            }
            let address = pool + index * STRIDE;
            if !memory.read(address + 0x4ac, &mut slot[0x4ac..]) {
                return Err("unreadable active sprite");
            }
            let slot = &slot;
            if u32_at(slot, 0x50c) != address {
                return Err("invalid active sprite");
            }
            node = u32_at(slot, 0x510);
            if u32_at(slot, 0x570) != 0 && u32_at(slot, 0x5f8) == 5 {
                if u32_at(slot, 0x574) != 0x108 {
                    return Err("wrong type 5 sprite storage");
                }
                effects.push(u32_at(slot, 0x570));
            }
            if !wraps_child(slot) {
                continue;
            }
            let mut angles = [0; 12];
            if !memory.read(address + 0x3c, &mut angles) {
                return Err("unreadable sprite angles");
            }
            for axis in [0x3c, 0x40, 0x44] {
                let value = u32_at(&angles, axis - 0x3c) as u32;
                let wrapped = local_angle(f32::from_bits(value)).to_bits();
                if value != wrapped {
                    apply(address + axis, wrapped);
                    writes += 1;
                }
            }
        }
    }
    Ok(writes)
}

// The update table at 0x196450 selects a native effect by +0x5f8.
// Its mutable timer and particle history are a separate allocation at
// +0x570. For example callback 7 checks (+0x408 % 4) before using RNG.

fn effects(
    stage: &mut Stage,
    prior: Option<&Stage>,
    memory: &impl GameMemory,
    sprites: impl Iterator<Item = usize>,
    live: &Allocations,
    scratch: &mut [u8],
    name: &'static str,
) -> Result<()> {
    for sprite in sprites {
        let ptr = word(stage, sprite + 0x570).ok_or("missing effect pointer")? as usize;
        if ptr == 0 {
            continue;
        }
        let callback = word(stage, sprite + 0x5f8).ok_or("missing effect callback")? as usize;
        let size = word(stage, sprite + 0x574).ok_or("missing effect length")? as usize;
        if !EFFECT_LAYOUTS.contains(&(callback, size)) || live.size(ptr) != Some(size) {
            crate::probe::report(
                serde_json::json!({"event":"unknown_animation_effect","callback":callback,"size":size,"registered":live.size(ptr)}),
            );
            return Err("unverified animation effect");
        }
        let bytes = scratch.get_mut(..size).ok_or("short effect scratch")?;
        if !memory.read(ptr, bytes) {
            return Err("unreadable animation effect");
        }
        let kind = if name == "sprite_effect" && (callback == 5 || crate::native::network_lab()) {
            if !live.is_array(ptr) {
                return Err("wrong allocator for sprite effect");
            }
            Kind::SpriteEffect(callback, size)
        } else {
            Kind::Core(name)
        };
        stage.insert(prior, ptr, kind, bytes)?;
    }
    Ok(())
}

// The optional child at enemy + 0x67fc is destroyed at 0x10ab11.
// Its constructor at 0x10657b allocates two width*4-1 arrays and
// two width*height arrays. Only the observed 17x17 layout is supported.
pub(super) fn capture_meshes(
    stage: &mut Stage,
    prior: Option<&Stage>,
    base: usize,
    live: &Allocations,
    scratch: &mut [u8],
) -> Result<()> {
    let enemies: Vec<_> = stage
        .regions
        .iter()
        .filter_map(|(&addr, r)| match r.kind {
            Kind::Enemy(side, _) => Some((addr, side)),
            _ => None,
        })
        .collect();
    for (enemy, side) in enemies {
        let owner = word(stage, enemy + 0x67fc).ok_or("missing enemy mesh link")? as usize;
        if owner == 0 {
            continue;
        }
        let mut header = [0; 0x24];
        if live.is_array(owner)
            || !live.reader(owner, header.len())?.read(owner, &mut header)
            || u32_at(&header, 0) != 17
            || u32_at(&header, 4) != 17
            || u32_at(&header, 0x1c) != side
            || u32_at(&header, 0x20) != base + ROOT + side * super::super::STRIDE
        {
            return Err("unverified enemy mesh");
        }
        stage.insert(prior, owner, Kind::Core("enemy_mesh"), &header)?;
        for (offset, name) in [
            (0xc, "mesh_links"),
            (0x10, "mesh_links"),
            (0x14, "mesh_vertices"),
            (0x18, "mesh_positions"),
        ] {
            let kind = Kind::Core(name);
            let len = kind.retained_len().ok_or("unknown mesh buffer")?;
            let ptr = u32_at(&header, offset);
            let data = scratch.get_mut(..len).ok_or("short mesh scratch")?;
            if !live.is_array(ptr) || !live.reader(ptr, len)?.read(ptr, data) {
                return Err("invalid mesh allocation");
            }
            stage.insert(prior, ptr, kind, data)?;
        }
        #[cfg(feature = "trial-replay")]
        if crate::native::tracing_storage() && prior.is_none_or(|s| !s.regions.contains_key(&owner))
        {
            let arrays = [0xc, 0x10, 0x14, 0x18].map(|offset| live.born(u32_at(&header, offset)));
            report(
                json!({"event":"storage_enemy_mesh","owner":live.born(enemy),
                "mesh":live.born(owner),"arrays":arrays}),
            );
        }
    }
    Ok(())
}

pub(super) fn verify_effect_owners(
    memory: &impl GameMemory,
    expected: &Stage,
    address: usize,
    count: usize,
) -> Result<()> {
    for i in 0..count {
        for field in [0x570, 0x574, 0x5f8] {
            let at = address + i * 0x634 + field;
            let original = word(expected, at).ok_or("missing original animation")?;
            if word(memory, at) != Some(original) {
                return Err("prediction changed animation effect");
            }
        }
    }
    Ok(())
}

// 0xec10d allocates one embedded animation per stage quad. The
// background controller at 0xec920 advances them and consumes RNG.
pub(super) fn background(
    stage: &mut Stage,
    prior: Option<&Stage>,
    memory: &impl GameMemory,
    owner: usize,
    live: &Allocations,
    scratch: &mut [u8],
) -> Result<()> {
    let address = word(stage, owner + 0x35e8).ok_or("missing background array")? as usize;
    let header = word(stage, owner + 0x35ec).ok_or("missing stage header")? as usize;
    // The stage loader makes a private mutable copy of the STD data.
    // Object enable flags in that copy gate animation advancement.
    let size = word(stage, owner + 0x3630).ok_or("missing stage data length")? as usize;
    if size < 0x90
        || size > scratch.len()
        || live.size(header) != Some(size)
        || !memory.read(header, &mut scratch[..size])
    {
        return Err("unsupported background data");
    }
    let count = u32_at(scratch, 0) >> 16;
    let len = count * 0x634;
    if count == 0 || len > scratch.len() || live.size(address) != Some(len) {
        return Err("unsupported background array");
    }
    stage.insert(
        prior,
        header,
        Kind::Core("background_data"),
        &scratch[..size],
    )?;
    let bytes = &mut scratch[..len];
    if !memory.read(address, bytes) {
        return Err("unreadable background array");
    }
    stage.insert(prior, address, Kind::Core("background_sprites"), bytes)?;
    let quads = (0..count).map(|i| address + i * 0x634);
    let overlay = (0..8).map(|i| owner + 0x3c4 + i * 0x634);
    effects(
        stage,
        prior,
        memory,
        quads.chain(overlay),
        live,
        scratch,
        "background_effect",
    )
}

// The STD loader sets manager + 0x35f4 to header + header[4] (0xec0d9).
// Draw walks 16-byte placements until a negative ID, clearing bit zero
// at +2 for culled instances (0xebc25) and setting it at 0xebe09.
// The separate object table at +0x35f0 has update flags at +3. Those
// affect animation advancement and must remain strictly compared.
pub(super) fn placement_visibility(data: &[u8], offset: usize, old: &[u8]) -> bool {
    if data.len() < 0x90 || old.len() != 4 || offset > data.len() - 4 {
        return false;
    }
    let start = u32_at(data, 4);
    let end = u32_at(data, 8);
    if start < 0x90
        || end > data.len()
        || start > offset
        || offset + 4 > end
        || !(offset - start).is_multiple_of(16)
        || u32_at(data, offset) ^ u32_at(old, 0) != 0x10000
    {
        return false;
    }
    let count = u32_at(data, 0) & 0xffff;
    let mut found = false;
    for (index, record) in data[start..end].chunks(16).enumerate() {
        if record.len() < 2 {
            return false;
        }
        let id = i16::from_le_bytes([record[0], record[1]]);
        if id < 0 {
            return found;
        }
        if record.len() != 16 || id as usize >= count {
            return false;
        }
        found |= index == (offset - start) / 16;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dirty_physical_page_covers_both_unaligned_sprite_blocks() {
        let mut dirty = vec![false; LEN.div_ceil(PAGE)];
        for index in (0..COUNT).step_by(BLOCK) {
            let boundary = block_address(0, index) + BLOCK * STRIDE;
            let tail = (BLOCK * STRIDE) % PAGE;
            let i = boundary / PAGE;
            dirty[i] = true;
            assert_eq!(
                block_written(&dirty, boundary - BLOCK * STRIDE),
                !boundary.is_multiple_of(PAGE)
            );
            assert_eq!(
                written(&dirty, boundary - tail, tail),
                !boundary.is_multiple_of(PAGE)
            );
            assert!(written(&dirty, boundary, PAGE));
            assert!(!written(&dirty, boundary + PAGE, PAGE));
            dirty[i] = false;
            dirty[i + 1] = true;
            assert_eq!(
                written(&dirty, boundary, PAGE),
                !boundary.is_multiple_of(PAGE)
            );
            dirty[i + 1] = false;
        }
    }

    #[test]
    fn only_the_placement_draw_bit_is_ignored() {
        let mut data = vec![0u8; 0x600];
        data[..2].copy_from_slice(&7u16.to_le_bytes());
        data[4..8].copy_from_slice(&0x550u32.to_le_bytes());
        data[8..12].copy_from_slice(&0x590u32.to_le_bytes());
        data[0x560..0x564].copy_from_slice(&[6, 0, 0, 1]);
        data[0x570..0x572].copy_from_slice(&(-1i16).to_le_bytes());
        assert!(placement_visibility(&data, 0x560, &[6, 0, 1, 1]));
        for old in [[6, 0, 0, 0], [6, 0, 2, 1], [7, 0, 1, 1]] {
            assert!(!placement_visibility(&data, 0x560, &old));
        }
        for offset in [0x540, 0x564, 0x580] {
            assert!(!placement_visibility(&data, offset, &[0, 0, 1, 0]));
        }
        data[0x570..0x572].fill(0);
        assert!(!placement_visibility(&data, 0x560, &[6, 0, 1, 1]));
    }
    #[test]
    fn child_angles_match_live_failed_words_bit_for_bit() {
        for (before, expected) in [
            (0xc200ce38, 0xbf4913b0),
            (0x4280ce38, 0x3fc913f8),
            (0xc22c00a8, 0x3f7b4df0),
            (0x42ac00a8, 0xbffb4df8),
            (0x42afedf8, 0x39410000),
            (0xc22fedf8, 0xb8c20000),
            (0xc2185e18, 0xbec919a0),
            (0x42985e18, 0x3f491a30),
            (0xc21c4b68, 0xbfaff078),
            (0x429c4b68, 0x402ff07a),
        ] {
            assert_eq!(local_angle(f32::from_bits(before)).to_bits(), expected);
        }
        for angle in [0., -0., std::f32::consts::PI, -std::f32::consts::PI] {
            assert_eq!(local_angle(angle).to_bits(), angle.to_bits());
        }
        assert!(local_angle(300.) > std::f32::consts::PI);
    }

    #[test]
    fn only_visible_linked_children_change_and_cycles_fail() {
        let manager: usize = 0x10000;
        let address = manager + POOL + (COUNT - BLOCK) * STRIDE;
        let mut data = vec![0u8; BLOCK * STRIDE];
        data[0x50c..0x510].copy_from_slice(&address.to_le_bytes());
        data[0x564] = 1;
        data[0x4af] = 255;
        data[0x4b4] = 1;
        data[0x4b5] = 1;
        data[0x4b7] = 5;
        data[0x44..0x48].copy_from_slice(&0xc2185e18u32.to_le_bytes());
        assert!(wraps_child(&data));
        for (offset, value) in [
            (0x4af, 0),
            (0x4b4, 0),
            (0x4b5, 0),
            (0x4b7, 0),
            (0x4bd, 1),
            (0x4be, 0x40),
            (0x564, 0),
            (0x578, 1),
        ] {
            let mut excluded = data.clone();
            excluded[offset] = value;
            assert!(!wraps_child(&excluded));
        }
        for cycle in [true, false] {
            let mut stage = Stage::empty(Round {
                frame: 1,
                address: 1,
                inputs: [0; 2],
                flags: layout::ROUND_ACTIVE,
            });
            let mut heads = [0; 0x40];
            let node = address + 0x50c;
            heads[0x28..0x2c].copy_from_slice(&node.to_le_bytes());
            data[0x510..0x514].copy_from_slice(&(if cycle { node } else { 0 }).to_le_bytes());
            stage
                .insert(None, manager + 0x714, Kind::Core("sprite_lists"), &heads)
                .unwrap();
            stage
                .insert(None, address, Kind::Core("sprites"), &data)
                .unwrap();
            let mut changed = Vec::new();
            let result = rotations(&stage, manager, &stage, &mut Vec::new(), |addr, value| {
                changed.push((addr, value))
            });
            assert_eq!(changed, vec![(address + 0x44, 0xbec919a0)]);
            assert_eq!(result.is_err(), cycle);
        }
    }

    #[test]
    fn particle_buffers_require_the_exact_callback_and_extent() {
        for len in [48 * 56, 256 * 56] {
            assert_eq!(Kind::SpriteEffect(0, len).retained_len(), Some(len));
            assert!(spawns::effect_size(len));
            for (callback, size) in [(1, len), (0, len - 56), (0, len + 56)] {
                assert_eq!(Kind::SpriteEffect(callback, size).retained_len(), None);
            }
        }
    }

    #[test]
    fn background_effect_timer_requires_matching_owner_callback_and_live_size() {
        let round = Round {
            frame: 1,
            address: 1,
            inputs: [0; 2],
            flags: layout::ROUND_ACTIVE,
        };
        let mut scratch = vec![0u8; 0x418];
        let mut particles = vec![0u8; 0x418];
        particles[0x408] = 3;
        let ptr = particles.as_mut_ptr();
        let mut live = Allocations::default();
        // SAFETY: particles remains allocated throughout the test.
        unsafe {
            live.register(ptr, particles.len());
        }
        let mut memory = Stage::empty(round);
        memory
            .insert(None, ptr.addr(), Kind::Core("source"), &particles)
            .unwrap();
        let sprite = |callback: u32, len: u32| {
            let mut stage = Stage::empty(round);
            let mut data = vec![0; 0x634];
            data[0x570..0x574].copy_from_slice(&ptr.addr().to_le_bytes());
            data[0x574..0x578].copy_from_slice(&len.to_le_bytes());
            data[0x5f8..0x5fc].copy_from_slice(&callback.to_le_bytes());
            stage
                .insert(None, 0x10000, Kind::Core("background_sprites"), &data)
                .unwrap();
            stage
        };
        let mut original = sprite(7, 0x418);
        let load = |stage: &mut Stage, registry: &Allocations, temp: &mut [u8]| {
            effects(
                stage,
                None,
                &memory,
                [0x10000].into_iter(),
                registry,
                temp,
                "background_effect",
            )
        };
        load(&mut original, &live, &mut scratch).unwrap();
        assert_eq!(word(&original, ptr.addr() + 0x408), Some(3));
        verify_effect_owners(&original, &original, 0x10000, 1).unwrap();
        for mut bad in [sprite(8, 0x418), sprite(6, 0x418), sprite(7, 0x414)] {
            assert!(load(&mut bad, &live, &mut scratch).is_err());
            assert!(verify_effect_owners(&bad, &original, 0x10000, 1).is_err());
        }
        live.remove(ptr);
        assert!(load(&mut sprite(7, 0x418), &live, &mut scratch).is_err());
    }

    #[test]
    fn background_animation_capture_requires_exact_array_extent() {
        let count = 2;
        let size = count * 0x634;
        let mut live = Allocations::default();
        let mut data = vec![0x52u8; size];
        for sprite in data.chunks_mut(0x634) {
            sprite[0x570..0x574].fill(0);
        }
        let addr = data.as_mut_ptr();
        let mut scratch = vec![0; size];
        let mut header = vec![0u8; 0x100];
        header[2] = count as u8;
        // SAFETY: Private backing is kept alive below.
        unsafe {
            live.register(header.as_mut_ptr(), header.len());
        }
        let header_addr = header.as_ptr().addr();
        let round = Round {
            frame: 1,
            address: 1,
            inputs: [0; 2],
            flags: layout::ROUND_ACTIVE,
        };
        let mut stage = Stage::empty(round);
        let mut memory = Stage::empty(round);
        let mut controller = vec![0; 0x3638];
        controller[0x35e8..0x35ec].copy_from_slice(&(addr.addr() as u32).to_le_bytes());
        controller[0x35ec..0x35f0].copy_from_slice(&(header_addr as u32).to_le_bytes());
        controller[0x3630..0x3634].copy_from_slice(&(header.len() as u32).to_le_bytes());
        stage
            .insert(None, 0x1000, Kind::Manager(0, 22), &controller)
            .unwrap();
        memory
            .insert(None, header_addr, Kind::Core("header"), &header)
            .unwrap();
        memory
            .insert(None, addr.addr(), Kind::Core("actual"), &data)
            .unwrap();
        // SAFETY: Private vector backing stays alive throughout this test.
        unsafe {
            live.register(addr, size - 1);
        }
        assert!(background(&mut stage, None, &memory, 0x1000, &live, &mut scratch).is_err());
        live.remove(addr);
        unsafe {
            live.register(addr, size);
        }
        background(&mut stage, None, &memory, 0x1000, &live, &mut scratch).unwrap();
        assert_eq!(word(&stage, addr.addr() + size - 4), Some(0x52525252));
    }
    #[test]
    fn active_and_free_slots_can_cross_the_old_cutoff() {
        let manager = 0x10000;
        let pool = manager + POOL;
        let mut scratch = vec![0; BLOCK * STRIDE];
        let round = Round {
            frame: 1,
            address: 1,
            inputs: [0; 2],
            flags: layout::ROUND_ACTIVE,
        };
        // Simulate an old menu sprite in the middle of the pool plus the
        // two neighboring groups straddling the observed high-end cutoff.
        let mut memory = Stage::empty(round);
        let mut heads = [0; 0x40];
        let put = |data: &mut [u8], index: usize, value: usize| {
            data[index..index + 4].copy_from_slice(&value.to_le_bytes())
        };
        let first = COUNT - 1024;
        let middle = COUNT / 2;
        let mut live = Allocations::default();
        let mut effect = vec![0u8; 0x108];
        let ptr = effect.as_mut_ptr();
        // SAFETY: The effect buffer stays allocated throughout both captures.
        unsafe { live.register_array(ptr, effect.len()) };
        put(&mut effect, 0xf8, 19);
        memory
            .insert(None, ptr.addr(), Kind::Core("source"), &effect)
            .unwrap();
        put(&mut heads, 0, pool + middle * STRIDE + 0x50c);
        memory
            .insert(None, manager + 0x714, Kind::Core("sprite_lists"), &heads)
            .unwrap();
        let mut free = [0; 0x14];
        put(&mut free, 4, pool + (first - 1) * STRIDE + 0x634);
        memory
            .insert(None, manager + FREE, Kind::Core("sprite_free"), &free)
            .unwrap();
        memory
            .insert(
                None,
                manager + 0x8200f7c,
                Kind::Core("sprite_serial"),
                &[0; 4],
            )
            .unwrap();
        for group in [middle, first - BLOCK, first] {
            let mut bytes = vec![0u8; BLOCK * STRIDE];
            if group == middle {
                put(&mut bytes, 0x50c, pool + middle * STRIDE);
                put(&mut bytes, 0x510, pool + (first + RESERVE) * STRIDE + 0x50c);
                put(&mut bytes, 0x570, ptr.addr());
                put(&mut bytes, 0x574, effect.len());
                put(&mut bytes, 0x5f8, 5);
            } else {
                if group == first {
                    put(
                        &mut bytes,
                        RESERVE * STRIDE + 0x50c,
                        pool + (first + RESERVE) * STRIDE,
                    );
                }
                for i in first - 1..first - 1 + RESERVE {
                    if (group..group + BLOCK).contains(&i) {
                        let offset = (i - group) * STRIDE + 0x634;
                        put(&mut bytes, offset, pool + i * STRIDE);
                        put(&mut bytes, offset + 4, pool + (i + 1) * STRIDE + 0x634);
                    }
                }
            }
            memory
                .insert(None, pool + group * STRIDE, Kind::Core("sprites"), &bytes)
                .unwrap();
        }
        let mut stage = Stage::empty(round);
        capture(&mut stage, None, &memory, manager, &live, &mut scratch).unwrap();
        assert_eq!(word(&stage, ptr.addr() + 0xf8), Some(19));
        assert_eq!(block_count(&stage), 3);
        validate(&memory, manager, &stage).unwrap();
        let mut next = Stage::empty(round);
        capture(
            &mut next,
            Some(&stage),
            &memory,
            manager,
            &live,
            &mut scratch,
        )
        .unwrap();
        assert!(stage.same_roots(&next));
        assert_eq!(next.fresh_bytes, 0);
        let mut branch = memory.clone();
        let head = branch.regions.get_mut(&(manager + FREE)).unwrap();
        put(
            SharedPage::make_mut(&mut head.pages[0]),
            4,
            pool + (first - 1 + RESERVE - VALIDATE_FREE) * STRIDE + 0x634,
        );
        validate(&branch, manager, &stage).unwrap();
        let block = branch.regions.get_mut(&(pool + middle * STRIDE)).unwrap();
        put(SharedPage::make_mut(&mut block.pages[0]), 0x570, 0);
        assert!(validate(&branch, manager, &stage).is_err());
        stage.regions.remove(&(pool + middle * STRIDE));
        assert!(!stage.same_roots(&next));
        assert!(validate(&memory, manager, &stage).is_err());
    }

    struct Pool {
        manager: usize,
        corrupt: bool,
    }
    impl GameMemory for Pool {
        fn read(&self, addr: usize, out: &mut [u8]) -> bool {
            out.fill(0);
            let pool = self.manager + POOL;
            let mut put =
                |at: usize, x: usize| out[at..at + 4].copy_from_slice(&(x as u32).to_le_bytes());
            match addr - self.manager {
                0x714 => put(0, pool + 0x50c),
                POOL => {
                    put(0x50c, pool);
                    if self.corrupt {
                        put(0x510, pool + STRIDE * COUNT + 0x50c);
                    }
                    for i in 1..=RESERVE {
                        let node = STRIDE * i + 0x634;
                        put(node, pool + STRIDE * i);
                        put(node + 4, pool + node + STRIDE);
                    }
                }
                FREE => put(4, pool + STRIDE + 0x634),
                _ => {}
            }
            true
        }
    }
    #[test]
    fn session_survives_respawn_beyond_the_old_24_spare_groups() {
        // Model the free list moving beyond the old session reserve.
        struct Contiguous(usize);
        const MANAGER: usize = 0x10000;
        impl GameMemory for Contiguous {
            fn read(&self, address: usize, data: &mut [u8]) -> bool {
                data.fill(0);
                let mut put = |at: usize, value: usize| {
                    data[at..at + 4].copy_from_slice(&(value as u32).to_le_bytes())
                };
                let pool = MANAGER + POOL;
                if address == MANAGER + FREE {
                    put(4, pool + self.0 * STRIDE + 0x634);
                } else if (pool..pool + COUNT * STRIDE).contains(&address) {
                    for i in 0..BLOCK {
                        let offset = i * STRIDE;
                        put(offset + 0x634, address + offset);
                        put(offset + 0x638, address + offset + STRIDE + 0x634);
                    }
                }
                true
            }
        }
        let round = Round {
            frame: 90,
            address: 1,
            inputs: [0; 2],
            flags: layout::ROUND_ACTIVE,
        };
        let mut scratch = vec![0; BLOCK * STRIDE];
        let live = Allocations::default();
        let mut first = Stage::empty(round);
        capture(
            &mut first,
            None,
            &Contiguous(0),
            MANAGER,
            &live,
            &mut scratch,
        )
        .unwrap();
        reserve_session(&mut first, &Contiguous(0), MANAGER, &mut scratch).unwrap();
        let mut next = Stage::empty(round);
        next.update += 1;
        capture(
            &mut next,
            Some(&first),
            &Contiguous(32 * BLOCK),
            MANAGER,
            &live,
            &mut scratch,
        )
        .unwrap();
        assert!(first.same_roots(&next));
        assert_eq!(next.fresh_bytes, 0x14);
    }
    #[test]
    fn reject_links_that_leave_the_captured_slots() {
        let mut scratch = vec![0; BLOCK * STRIDE];
        for corrupt in [false, true] {
            let mem = Pool {
                manager: 0x10000,
                corrupt,
            };
            let mut stage = Stage::empty(Round {
                frame: 1,
                address: 1,
                inputs: [0; 2],
                flags: layout::ROUND_ACTIVE,
            });
            let result = capture(
                &mut stage,
                None,
                &mem,
                mem.manager,
                &Allocations::default(),
                &mut scratch,
            );
            assert_eq!(result.is_err(), corrupt);
        }
    }
}
