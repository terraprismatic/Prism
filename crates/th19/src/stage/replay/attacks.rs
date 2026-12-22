//! Priority 29 processes the controllers in reverse seat order. Follow
//! each side root instead. 0x10df5a calls controller->update, which walks
//! its intrusive list at 0x10d66c. The list is independent of the enemies.
use super::*;

pub(super) const NODE: usize = 0x128;
pub(super) const HEAD: usize = 0x64;
pub(super) const CURVE_CLASS: usize = 0x1a87cc;
pub(super) const CURVE_SEGMENTS: usize = 0x1970;

// Vtable RVA and allocation length from the v1.10c constructors.
// Controller insertion starts at 0x172e0. The field constructors set
// their root link at +0x68 before installing the character's vtable.
const CONTROLLER_LAYOUTS: &[(usize, usize)] = &[
    (0x1a8a18, 0xd4),
    (0x1a8ba8, 0xd8),
    (0x1a8cc0, 0xe8),
    (0x1a8d7c, 0x100),
    (0x1a8de8, 0xdc),
    (0x1a8ea4, 0xe4),
    (0x1a8fb0, 0xe4),
    (0x1a906c, 0x100),
    (0x1a9128, 0x134),
    (0x1a9208, 0x134),
    (0x1a92d0, 0x138),
    (0x1a938c, 0xec),
    (0x1a9448, 0x120),
    (0x1a9504, 0xec),
    (0x1a95c0, 0xec),
    (0x1a967c, 0xec),
    (0x1a9744, 0xec),
    (0x1a9800, 0xec),
    (0x1a98e0, 0x130),
];

const FIELD_LAYOUTS: &[(usize, usize)] = &[
    (0x1a8af0, 0xa0),
    (0x1a8bf8, 0xa0),
    (0x1a8c70, 0xa0),
    (0x1a8d2c, 0xa0),
    (0x1a8e38, 0xd4),
    (0x1a8ef4, 0xa0),
    (0x1a8f60, 0xa0),
    (0x1a901c, 0x124),
    (0x1a90d8, 0xa8),
    (0x1a91b8, 0xd4),
    (0x1a92a0, 0xa8),
    (0x1a935c, 0xdc),
    (0x1a93f8, 0xa8),
    (0x1a94b4, 0xc4),
    (0x1a9590, 0xac),
    (0x1a964c, 0xc8),
    (0x1a9714, 0xa0),
    (0x1a97d0, 0xa8),
    (0x1a98b0, 0xdc),
];

// One primary child per controller in roster order. The v1.10c
// constructors link +0x128 at controller +0x64. The shared cleanup at
// 0x18bd0 handles all except Reimu, Marisa and Aunn (0x13f060).
// Keep the exact controller, child vtable and allocation size together.
pub(super) const PRIMARY_ATTACKS: [(usize, usize, usize); crate::bridge::Pick::CHARACTERS.len()] = [
    (0x1a8a18, 0x1a8ad4, 0x77c),
    (0x1a8ba8, 0x1a8b8c, 0x77c),
    (0x1a8cc0, 0x1a8c54, 0x77c),
    (0x1a8d7c, 0x1a8d10, 0x780),
    (0x1a8de8, 0x1a8dcc, 0x77c),
    (0x1a8ea4, 0x1a8e88, 0x77c),
    (0x1a8fb0, 0x1a8f44, 0x77c),
    (0x1a906c, 0x1a9000, 0x780),
    (0x1a9128, 0x1a90bc, 0x780),
    (0x1a9208, 0x1a919c, 0x784),
    (0x1a92d0, 0x1a9284, 0x784),
    (0x1a938c, 0x1a9340, 0x784),
    (0x1a9448, 0x1a93dc, 0x784),
    (0x1a9504, 0x1a9498, 0x784),
    (0x1a95c0, 0x1a9574, 0x784),
    (0x1a967c, 0x1a9630, 0x784),
    (0x1a9744, 0x1a96f8, 0x784),
    (0x1a9800, 0x1a97b4, 0x784),
    (0x1a98e0, 0x1a9894, 0x784),
];

const REIMU_SECONDARY: (usize, usize, usize) = (0x1a8a18, 0x1a8ab8, 0x7b8);

fn supported_attack(layout: (usize, usize, usize)) -> bool {
    layout == REIMU_SECONDARY || PRIMARY_ATTACKS.contains(&layout)
}

pub(super) fn attack_size(len: usize) -> bool {
    len == REIMU_SECONDARY.2 || PRIMARY_ATTACKS.iter().any(|&(_, _, size)| size == len)
}

pub(super) fn capture_field(
    stage: &mut Stage,
    prior: Option<&Stage>,
    base: usize,
    live: &Allocations,
    field: usize,
) -> Result<()> {
    let len = live.size(field).ok_or("unregistered character field")?;
    let mut bytes = [0; 0x124];
    let data = bytes
        .get_mut(..len)
        .ok_or("unsupported character field size")?;
    if len < 4
        || live.is_array(field)
        || !live.reader(field, len)?.read(field, data)
        || !u32_at(data, 0)
            .checked_sub(base)
            .is_some_and(|class| FIELD_LAYOUTS.contains(&(class, len)))
    {
        return Err("unverified character field");
    }
    stage.insert(prior, field, Kind::Core("character_field"), data)
}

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

// Priority 32 calls the active bomb at 0xedac5. Stock v1.10c
// constructors at 0x13c2bc..0x144a4a use the common base at 0x17520.
// Vtable and complete scalar allocation in character order.
pub(super) const BOMBS: [(usize, usize); crate::bridge::Pick::CHARACTERS.len()] = [
    (0x1a8b50, 0x12c),
    (0x1a8c28, 0xfc),
    (0x1a8ca0, 0x12c),
    (0x1a8d5c, 0xfc),
    (0x1a8e68, 0x134),
    (0x1a8f24, 0x12c),
    (0x1a8f90, 0x12c),
    (0x1a904c, 0xfc),
    (0x1a9108, 0xfc),
    (0x1a91e8, 0x128),
    (0x1a9264, 0x100),
    (0x1a9320, 0x138),
    (0x1a9428, 0x100),
    (0x1a94e4, 0x120),
    (0x1a9554, 0x104),
    (0x1a9610, 0x124),
    (0x1a96d8, 0x104),
    (0x1a9794, 0x104),
    (0x1a9874, 0x138),
];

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
    let len = live.size(child).ok_or("unknown bomb size")?;
    let reader = live.reader(child, len)?;
    let class = word(&reader, child).and_then(|table| (table as usize).checked_sub(base));
    let mut data = [0; 0x138];
    if len > data.len() || !class.is_some_and(|vt| BOMBS.contains(&(vt, len))) {
        report(json!({"event":"unsupported_bomb","side":side,"class_rva":class,"size":len}));
        return Err("unsupported bomb class or size");
    }
    let bytes = &mut data[..len];
    if live.is_array(child)
        || !reader.read(child, bytes)
        || u32_at(bytes, 0xc0) != side
        || u32_at(bytes, 0xc4) != root
    {
        return Err("invalid bomb owner");
    }
    stage.insert(prior, child, Kind::Bomb(len), bytes)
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
        // These v1.10c controllers use the common initializer at 0x172e0.
        // The per-character tail is part of the checkpoint.
        let vt = word(
            &live.reader(owner, live.size(owner).ok_or("unknown attack controller")?)?,
            owner,
        )
        .and_then(|v| (v as usize).checked_sub(base))
        .ok_or("missing attack vtable")?;
        let len = CONTROLLER_LAYOUTS
            .iter()
            .find_map(|&(class, len)| (class == vt).then_some(len))
            .ok_or("unsupported attack controller")?;
        let mut data = [0; 0x138];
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
            if !attack_size(size) {
                report(
                    json!({"event":"unsupported_attack","side":side,"controller_rva":vt,"size":size}),
                );
                return Err("unsupported attack size");
            }
            let mut bytes = [0; 0x7b8];
            if remaining == 0
                || live.is_array(addr)
                || !live.reader(addr, size)?.read(addr, &mut bytes[..size])
                || u32_at(&bytes, NODE) != addr
                || u32_at(&bytes, NODE + 8) != previous
                || u32_at(&bytes, 0x774) != side
                || u32_at(&bytes, 0x778) != root
            {
                return Err("invalid attack list or side");
            }
            let class = u32_at(&bytes, 0)
                .checked_sub(base)
                .ok_or("invalid attack vtable")?;
            if !supported_attack((vt, class, size)) {
                report(
                    json!({"event":"unsupported_attack","side":side,"controller_rva":vt,
                    "class_rva":class,"size":size}),
                );
                return Err("unsupported attack class");
            }
            stage.insert(prior, addr, Kind::Attack(size), &bytes[..size])?;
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
        if remaining == 0 || live.is_array(laser) || !matches!(len, 0x1978 | 0x19b0 | 0x1f88) {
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
            (Some(CURVE_CLASS), 0x19b0) => "laser_curve",
            _ => return Err("invalid laser class"),
        };
        stage.insert(prior, laser, Kind::Core(kind), &bytes[..len])?;
        if kind == "laser_curve" {
            // +0x8a8 is the current point count. A clear can shorten
            // the curve (0x1253fa, 0x1255f8) without resizing storage.
            // +0x86c keeps the original interval capacity (0x128f04).
            let capacity = u32_at(&bytes, 0x86c);
            if !(1..MAX_ENEMIES).contains(&capacity)
                || u32_at(&bytes, 0x8a8) > capacity + 1
                || u32_at(&bytes, 0x870) > capacity
            {
                return Err("invalid curved laser capacity");
            }
            for (offset, len) in [
                (0x1968, (capacity + 1) * 32),
                (0x196c, (capacity + 1) * 56),
                (0x868, capacity * 0x3c),
            ] {
                let ptr = u32_at(&bytes, offset);
                let mut data = vec![0; len];
                if !live.is_array(ptr) || !live.reader(ptr, len)?.read(ptr, &mut data) {
                    return Err("invalid curved laser array");
                }
                stage.insert(prior, ptr, Kind::CurveArray(len), &data)?;
            }
            let mut segment = u32_at(&bytes, CURVE_SEGMENTS);
            let mut count = 0;
            while segment != 0 {
                if count >= MAX_ENEMIES {
                    return Err("invalid curved laser segment list");
                }
                let mut data = [0; 0x3c];
                if live.is_array(segment)
                    || !live.reader(segment, data.len())?.read(segment, &mut data)
                {
                    return Err("invalid curved laser segment");
                }
                stage.insert(prior, segment, Kind::Core("laser_segment"), &data)?;
                segment = u32_at(&data, 0);
                count += 1;
            }
        } else {
            let child = u32_at(&bytes, 0x868);
            let mut data = [0; 0x3c];
            if live.is_array(child)
                || u32_at(&bytes, 0x86c) != 1
                || !live.reader(child, data.len())?.read(child, &mut data)
            {
                return Err("invalid laser segment");
            }
            stage.insert(prior, child, Kind::Core("laser_segment"), &data)?;
        }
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
        for (vt, len) in BOMBS {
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

        // A curved laser owns a separate array with one collision
        // record per interval, even before any records are active.
        let mut curve = vec![0; 0x19b0];
        curve[..laser.len()].copy_from_slice(&laser);
        let mut points = vec![0u8; 4 * 32];
        let mut vertices = vec![0u8; 4 * 56];
        let mut collisions = vec![0u8; 3 * 0x3c];
        let ptr = collisions.as_mut_ptr();
        write(&mut curve, 0, base + CURVE_CLASS);
        write(&mut curve, 0x1968, points.as_ptr().addr());
        write(&mut curve, 0x196c, vertices.as_ptr().addr());
        write(&mut curve, 0x8a8, 2); // shortened from four points
        write(&mut curve, 0x868, ptr.addr());
        write(&mut curve, 0x86c, 3);
        // SAFETY: All vectors remain live and keep their original lengths.
        unsafe {
            live.bind(address, curve.as_mut_ptr(), curve.len());
            live.register_array(points.as_mut_ptr(), points.len());
            live.register_array(vertices.as_mut_ptr(), vertices.len());
            live.register_array(ptr, collisions.len());
        }
        let mut snapshot = stage.clone();
        capture_lasers(&mut snapshot, None, base, 0, &live).unwrap();
        assert_eq!(
            snapshot.regions[&ptr.addr()].kind,
            Kind::CurveArray(collisions.len())
        );
        for (offset, wrong) in [(0x868, child), (0x86c, 2), (0x870, 4), (0x8a8, 5)] {
            let expected = u32_at(&curve, offset);
            write(&mut curve, offset, wrong);
            assert!(capture_lasers(&mut stage.clone(), None, base, 0, &live).is_err());
            write(&mut curve, offset, expected);
        }
    }

    #[test]
    #[ignore = "set PRISM_TH19 to a stock standalone v1.10c directory"]
    fn ecl_1037_factories_match_the_native_roster() {
        let folder = std::path::PathBuf::from(std::env::var_os("PRISM_TH19").unwrap());
        let image = std::fs::read(folder.join("th19.exe")).unwrap();
        crate::layout::verify_image(&image).unwrap();
        // Standalone v1.10c only. Image base 0x400000, RVA minus file
        // offset is 0x1a00 for .rdata and 0xc00 for .text.
        for (i, &(controller, child, size)) in PRIMARY_ATTACKS.iter().enumerate() {
            // 0x1051c2 -> 0xf090 -> opposing controller's virtual slot +0x28.
            let factory = u32_at(&image, controller + 0x28 - 0x1a00) - 0x400000;
            let start = factory - 0xc00;
            let code = &image[start..start + 128];
            // push alignment, push size, call allocator, install child vtable.
            let at = code.windows(3).position(|w| w == [0x6a, 4, 0x68]).unwrap() + 2;
            assert_eq!(u32_at(code, at + 1), size, "pl{i:02} allocation");
            assert_eq!(code[at + 15], 0xe8);
            let rel = u32_at(code, at + 16) as i32;
            assert_eq!(
                (factory + at + 20).wrapping_add_signed(rel as isize),
                0xd6b50
            );
            assert!(matches!(&code[at + 45..at + 47], [0xc7, 6 | 7]));
            assert_eq!(u32_at(code, at + 47), child + 0x400000, "pl{i:02} class");
        }
    }

    #[test]
    fn every_controller_requires_its_own_attack_layout() {
        assert_eq!(CONTROLLER_LAYOUTS.len(), PRIMARY_ATTACKS.len());
        for (i, &(owner, child, len)) in PRIMARY_ATTACKS.iter().enumerate() {
            assert_eq!(CONTROLLER_LAYOUTS[i].0, owner);
            assert!(attack_size(len) && supported_attack((owner, child, len)));
            assert!(!supported_attack((owner, child, len + 4)));
            let other = PRIMARY_ATTACKS[(i + 1) % PRIMARY_ATTACKS.len()].0;
            assert!(!supported_attack((other, child, len)));
        }
        assert!(supported_attack(REIMU_SECONDARY));
        assert!(attack_size(REIMU_SECONDARY.2));
    }
}
