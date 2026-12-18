//! Priority 29 processes the controllers in reverse seat order. Follow
//! each side root instead. 0x10df5a calls controller->update, which walks
//! its intrusive list at 0x10d66c. The list is independent of the enemies.
use super::*;

pub(super) const NODE: usize = 0x128;
pub(super) const HEAD: usize = 0x64;

pub(super) fn controller(stage: &Stage, root: usize) -> Result<usize> {
    let manager = word(stage, root + 0x38).ok_or("missing attack manager")? as usize;
    if !matches!(
        stage.regions.get(&manager).map(|r| r.kind),
        Some(Kind::Manager(_, 29))
    ) {
        return Err("wrong attack manager");
    }
    Ok(word(stage, manager + 0x18).ok_or("missing attack controller")? as usize)
}

// Priority 32 calls the current bomb at 0xedac5. The child is
// created separately at 0x13c2bc or 0x13d7dc. Its destructor at
// 0xed67b resolves the owning manager through the side root.
fn capture_bomb(
    stage: &mut Stage,
    prior: Option<&Stage>,
    base: usize,
    side: usize,
    live: &Allocations,
) -> Result<()> {
    let root = base + ROOT + side * STRIDE;
    let manager = word(stage, root + 0x1c).ok_or("missing bomb manager")? as usize;
    let child = word(stage, manager + 0x14).ok_or("missing bomb link")? as usize;
    if child == 0 {
        return Ok(());
    }
    let (len, table, kind) = match live.size(child) {
        Some(0x12c) => (0x12c, 0x1a8b50, Kind::Core("reimu_bomb")),
        Some(0xfc) => (0xfc, 0x1a8c28, Kind::Core("marisa_bomb")),
        _ => return Err("unknown bomb size"),
    };
    let mut data = [0; 0x12c];
    let bytes = &mut data[..len];
    if live.is_array(child)
        || !live.reader(child, len)?.read(child, bytes)
        || u32_at(bytes, 0).checked_sub(base) != Some(table)
        || u32_at(bytes, 0xc0) != side
        || u32_at(bytes, 0xc4) != root
    {
        return Err("invalid bomb owner");
    }
    stage.insert(prior, child, kind, bytes)
}

pub(super) fn capture(
    stage: &mut Stage,
    prior: Option<&Stage>,
    base: usize,
    live: &Allocations,
) -> Result<()> {
    for side in 0..2 {
        let root = base + ROOT + side * STRIDE;
        capture_bomb(stage, prior, base, side, live)?;
        capture_lasers(stage, prior, base, side, live)?;
        let owner = controller(stage, root)?;
        // Steam v1.10c, Reimu and Marisa only. Controller constructors
        // at 0x13ac1c and 0x13cb7c call the common initializer 0x172e0.
        let vt = word(
            &live.reader(owner, live.size(owner).ok_or("unknown attack controller")?)?,
            owner,
        )
        .and_then(|v| (v as usize).checked_sub(base))
        .ok_or("missing attack vtable")?;
        let len = match vt {
            0x1a8a18 => 0xd4,
            0x1a8ba8 => 0xd8,
            _ => return Err("unsupported attack controller"),
        };
        let mut data = [0; 0xd8];
        if live.is_array(owner)
            || !live.reader(owner, len)?.read(owner, &mut data[..len])
            || u32_at(&data, 0xcc) != side
            || u32_at(&data, 0xd0) != root
        {
            return Err("invalid attack controller");
        }
        stage.insert(prior, owner, Kind::Core("attack_controller"), &data[..len])?;
        let mut previous = owner + HEAD - 4;
        let mut link = u32_at(&data, HEAD);
        let mut remaining = MAX_ENEMIES;
        while link != 0 {
            let addr = link.checked_sub(NODE).ok_or("invalid attack link")?;
            let size = live.size(addr).ok_or("unregistered attack")?;
            let mut bytes = [0; 0x7b8];
            if remaining == 0
                || live.is_array(addr)
                || !matches!(size, 0x77c | 0x7b8)
                || !live.reader(addr, size)?.read(addr, &mut bytes[..size])
                || u32_at(&bytes, NODE) != addr
                || u32_at(&bytes, NODE + 8) != previous
                || u32_at(&bytes, 0x774) != side
                || u32_at(&bytes, 0x778) != root
            {
                return Err("invalid attack list or side");
            }
            let name = match (vt, u32_at(&bytes, 0).checked_sub(base), size) {
                (0x1a8a18, Some(0x1a8ad4), 0x77c) | (0x1a8ba8, Some(0x1a8b8c), 0x77c) => "attack",
                (0x1a8a18, Some(0x1a8ab8), 0x7b8) => "attack_large",
                _ => return Err("unsupported attack class"),
            };
            stage.insert(prior, addr, Kind::Core(name), &bytes[..size])?;
            remaining -= 1;
            previous = link;
            link = u32_at(&bytes, NODE + 4);
        }
    }
    Ok(())
}

// Priority 36 is a second, dynamically allocated projectile list.
// 0x15df0 prepends each laser. Its +0x868 segment is constructed at
// 0x12bbc8 / 0x130154 and released by the base destructor at 0x162b4.
pub(super) fn laser_manager(stage: &Stage, root: usize) -> Result<usize> {
    let manager = word(stage, root + 0x14).ok_or("missing laser manager")? as usize;
    if !matches!(
        stage.regions.get(&manager).map(|r| r.kind),
        Some(Kind::Manager(_, 36))
    ) {
        return Err("wrong laser manager");
    }
    Ok(manager)
}

fn capture_lasers(
    stage: &mut Stage,
    prior: Option<&Stage>,
    base: usize,
    side: usize,
    live: &Allocations,
) -> Result<()> {
    let root = base + ROOT + side * STRIDE;
    let manager = laser_manager(stage, root)?;
    let mut previous = manager + 0x10;
    let mut link = word(stage, manager + 0x14).ok_or("missing laser list")? as usize;
    let mut remaining = word(stage, manager + 0x38).ok_or("missing laser count")? as usize;
    if remaining > MAX_ENEMIES
        || word(stage, manager + 0x60) != Some(side as u32)
        || word(stage, manager + 0x64) != Some(root as u32)
    {
        return Err("invalid laser manager");
    }
    while link != 0 {
        let laser = link.checked_sub(8).ok_or("invalid laser node")?;
        let len = live.size(laser).ok_or("unregistered laser")?;
        let mut bytes = [0; 0x1f88];
        if remaining == 0 || live.is_array(laser) || !matches!(len, 0x1978 | 0x1f88) {
            report(json!({"event":"unsupported_laser","size":len,"count":remaining}));
            return Err("unsupported laser storage");
        }
        if !live.reader(laser, len)?.read(laser, &mut bytes[..len])
            || u32_at(&bytes, 8) != laser
            || u32_at(&bytes, 0x10) != previous
            || u32_at(&bytes, 0x87c) != side
            || u32_at(&bytes, 0x880) != root
        {
            return Err("invalid laser owner");
        }
        let kind = match (u32_at(&bytes, 0).checked_sub(base), len) {
            (Some(0x1a873c), 0x1978) => "laser_1978",
            (Some(0x1a885c), 0x1f88) => "laser_1f88",
            _ => return Err("invalid laser class"),
        };
        let child = u32_at(&bytes, 0x868);
        let mut data = [0; 0x3c];
        if live.is_array(child)
            || u32_at(&bytes, 0x86c) != 1
            || !live.reader(child, data.len())?.read(child, &mut data)
        {
            return Err("invalid laser segment");
        }
        stage.insert(prior, laser, Kind::Core(kind), &bytes[..len])?;
        stage.insert(prior, child, Kind::Core("laser_segment"), &data)?;
        remaining -= 1;
        previous = link;
        link = u32_at(&bytes, 0xc);
    }
    if remaining != 0 {
        return Err("laser count changed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(bytes: &mut [u8], offset: usize, n: usize) {
        bytes[offset..offset + 4].copy_from_slice(&(n as u32).to_le_bytes());
    }

    #[test]
    fn bomb_storage_requires_the_right_class_side_root_and_allocator() {
        let base = 0x400000;
        let manager = 0x10000;
        let child = 0x20000;
        let mut original = Stage::empty(Round {
            address: 1,
            frame: 420,
            flags: layout::ROUND_ACTIVE,
            inputs: [0; 2],
        });
        let mut header = [0; 0x40];
        write(&mut header, 0x14, child);
        original
            .insert(None, manager, Kind::Manager(0, 32), &header)
            .unwrap();
        original
            .insert(
                None,
                base + ROOT + 0x1c,
                Kind::Core("roots"),
                &(manager as u32).to_le_bytes(),
            )
            .unwrap();
        for (len, vt) in [(0xfc, 0x1a8c28), (0x12c, 0x1a8b50)] {
            let mut live = Allocations::default();
            let mut bytes = vec![0; len];
            // SAFETY: Only this test owns the buffer. The registry is
            // used solely while the allocation remains live.
            unsafe { live.bind(child, bytes.as_mut_ptr(), len) };
            let check = || capture_bomb(&mut original.clone(), None, base, 0, &live);
            write(&mut bytes, 0, base + vt);
            write(&mut bytes, 0xc4, base + ROOT);
            assert_eq!(check(), Ok(()));
            for (offset, value) in [(0xc0, 1), (0xc4, base + ROOT + STRIDE), (0, base + vt + 4)] {
                let saved = u32_at(&bytes, offset);
                write(&mut bytes, offset, value);
                assert!(check().is_err());
                write(&mut bytes, offset, saved);
            }
            // SAFETY: The same live buffer is rebound as array storage.
            unsafe { live.register_array(bytes.as_mut_ptr(), len) };
            let mut bad = header;
            write(&mut bad, 0x14, bytes.as_ptr().addr());
            let mut stage = original.clone();
            stage.regions.remove(&manager);
            stage
                .insert(None, manager, Kind::Manager(0, 32), &bad)
                .unwrap();
            assert!(capture_bomb(&mut stage, None, base, 0, &live).is_err());
        }
    }

    #[test]
    fn lasers_require_the_whole_list_and_their_own_segment() {
        let base = 0x400000;
        let manager = 0x10000;
        let address = 0x20000;
        let child = 0x30000;
        let mut stage = Stage::empty(Round {
            address: 1,
            frame: 420,
            flags: layout::ROUND_ACTIVE,
            inputs: [0; 2],
        });
        let mut header = [0; 0x68];
        write(&mut header, 0x14, address + 8);
        write(&mut header, 0x38, 1);
        write(&mut header, 0x64, base + ROOT);
        stage
            .insert(None, manager, Kind::Manager(1, 36), &header)
            .unwrap();
        stage
            .insert(
                None,
                base + ROOT + 0x14,
                Kind::Core("roots"),
                &(manager as u32).to_le_bytes(),
            )
            .unwrap();
        let mut laser = vec![0; 0x1978];
        let mut segment = vec![0; 0x3c];
        for (offset, value) in [
            (0, base + 0x1a873c),
            (8, address),
            (0x10, manager + 0x10),
            (0x880, base + ROOT),
            (0x868, child),
            (0x86c, 1),
        ] {
            write(&mut laser, offset, value);
        }
        let mut live = Allocations::default();
        // SAFETY: Both buffers are private and stay allocated for the test.
        unsafe {
            live.bind(address, laser.as_mut_ptr(), laser.len());
        }
        assert!(capture_lasers(&mut stage.clone(), None, base, 0, &live).is_err());
        unsafe {
            live.bind(child, segment.as_mut_ptr(), segment.len());
        }
        let mut snapshot = stage.clone();
        capture_lasers(&mut snapshot, None, base, 0, &live).unwrap();
        assert_eq!(snapshot.regions[&child].kind, Kind::Core("laser_segment"));
        for (offset, wrong) in [
            (0, base + 0x1a885c),
            (8, child),
            (0xc, address + 8),
            (0x10, 0),
            (0x87c, 1),
            (0x880, 0),
            (0x868, address),
        ] {
            let expected = u32_at(&laser, offset);
            write(&mut laser, offset, wrong);
            assert!(capture_lasers(&mut stage.clone(), None, base, 0, &live).is_err());
            write(&mut laser, offset, expected);
        }
    }
}
