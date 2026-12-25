//! Enemy script state in v1.10c. The first ECL context lives inside
//! the enemy. RVA 0x168302 allocates each parallel context separately,
//! then inserts its node after the embedded head at enemy + 0x121c.
use super::*;

const HEAD: usize = 0x121c;
pub(super) const FIRST: usize = HEAD + 4;
pub(super) const CONTEXT: usize = 0x1208;
pub(super) const NODE: usize = 0x10;
const OWNER: usize = 0x1018;

pub(super) fn count(stage: &Stage) -> usize {
    stage
        .regions
        .values()
        .filter(|r| r.kind == Kind::Core("ecl_context"))
        .count()
}

// RVA 0x16b14a resolves a script location from subroutine index (+4)
// and byte offset (+8). Follow dispatch order, never hash heap pointers.
pub(super) fn cursors(stage: &Stage, enemy: usize, mut visit: impl FnMut([u8; 8])) -> Result<()> {
    let mut node = word(stage, enemy + FIRST).ok_or("missing ECL head")? as usize;
    let mut remaining = 2 * MAX_ENEMIES;
    while node != 0 {
        if remaining == 0
            || stage.regions.get(&node).map(|r| r.kind) != Some(Kind::Core("ecl_node"))
        {
            return Err("invalid confirmed ECL chain");
        }
        remaining -= 1;
        let context = word(stage, node).ok_or("missing ECL pointer")? as usize;
        let mut cursor = [0; 8];
        if stage.regions.get(&context).map(|r| r.kind) != Some(Kind::Core("ecl_context"))
            || word(stage, context + OWNER) != Some(enemy as u32)
            || !stage.read(context + 4, &mut cursor)
        {
            return Err("invalid confirmed ECL context");
        }
        visit(cursor);
        node = word(stage, node + 4).ok_or("missing ECL next")? as usize;
    }
    Ok(())
}

#[cfg(feature = "trial-replay")]
fn trace_enemy_links(stage: &Stage, prior: Option<&Stage>, live: &Allocations, enemies: &[usize]) {
    let mut scripts = [None; 2];
    for (&addr, region) in &stage.regions {
        if let Kind::Manager(side, 35) = region.kind {
            scripts[side] = word(stage, addr + 0x4b48).filter(|&p| p != 0);
        }
    }
    let mut links = Vec::new();
    for &addr in enemies {
        let Kind::Enemy(side, id) = stage.regions[&addr].kind else {
            continue;
        };
        if prior.is_some_and(|s| {
            s.regions
                .get(&addr)
                .is_some_and(|r| r.kind == Kind::Enemy(side, id))
        }) {
            continue;
        }
        let shared = scripts[side];
        links.push(json!({"serial":live.born(addr),"side":side,
            "shared":shared.is_some() && word(stage, addr + 0x1218) == shared,
            "scripts":shared.and_then(|p| live.born(p as usize))}));
    }
    if !links.is_empty() {
        report(json!({"event":"storage_enemy_links","links":links,"active":stage.enemies}));
    }
}

pub(super) fn capture(
    stage: &mut Stage,
    prior: Option<&Stage>,
    memory: &impl GameMemory,
    live: &Allocations,
) -> Result<()> {
    let enemies: Vec<_> = stage
        .regions
        .iter()
        .filter_map(|(&addr, region)| matches!(region.kind, Kind::Enemy(..)).then_some(addr))
        .collect();
    #[cfg(feature = "trial-replay")]
    if crate::native::tracing_storage() {
        trace_enemy_links(stage, prior, live, &enemies);
    }
    let mut remaining = 2 * MAX_ENEMIES;
    #[cfg(feature = "trial-replay")]
    let mut linked = Vec::new();
    for enemy in enemies {
        let mut previous = enemy + HEAD;
        let mut node = word(stage, previous + 4).ok_or("missing ECL head")? as usize;
        while node != 0 {
            if remaining == 0 || live.is_array(node) || live.size(node) != Some(NODE) {
                return Err("unknown ECL node");
            }
            remaining -= 1;
            let mut link = [0u8; NODE];
            if !memory.read(node, &mut link) || u32_at(&link, 8) != previous {
                return Err("invalid ECL chain");
            }
            let address = u32_at(&link, 0);
            let mut context = [0u8; CONTEXT];
            if live.is_array(address)
                || live.size(address) != Some(CONTEXT)
                || !memory.read(address, &mut context)
                || u32_at(&context, OWNER) != enemy
            {
                return Err("invalid ECL owner");
            }
            #[cfg(feature = "trial-replay")]
            if crate::native::tracing_storage()
                && prior.is_none_or(|s| !s.regions.contains_key(&node))
            {
                linked.push((live.born(address), live.born(node), live.born(enemy)));
            }
            stage.insert(prior, node, Kind::Core("ecl_node"), &link)?;
            stage.insert(prior, address, Kind::Core("ecl_context"), &context)?;
            previous = node;
            node = u32_at(&link, 4);
        }
    }
    // A new high-water mark requires a new link. Avoid emitting every
    // surviving pair again on each prediction, correction and audit pass.
    #[cfg(feature = "trial-replay")]
    if !linked.is_empty() {
        report(json!({"event":"storage_ecl","linked":linked,"active":2 * MAX_ENEMIES - remaining}));
    }
    Ok(())
}

// Predictions against a recorded timeline must preserve parallel script
// links. Late inputs use a separate per-tick roster on the corrected path.
pub(super) fn validate(memory: &impl GameMemory, expected: &Stage) -> Result<()> {
    for (&addr, region) in &expected.regions {
        let fields: &[usize] = match region.kind {
            Kind::Core("ecl_node") => &[0, 4, 8, 12],
            Kind::Core("ecl_context") => &[OWNER],
            _ => continue,
        };
        for &offset in fields {
            let value = word(expected, addr + offset).ok_or("missing ECL link")?;
            if word(memory, addr + offset) != Some(value) {
                return Err("prediction changed ECL links");
            }
        }
        if region.kind == Kind::Core("ecl_context") {
            let enemy = word(expected, addr + OWNER).ok_or("missing ECL owner")? as usize;
            let head = enemy + HEAD + 4;
            if word(memory, head) != word(expected, head) {
                return Err("prediction changed ECL head");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_parallel_script_and_reject_detach_reuse_or_cycle() {
        let enemy = 0x10000;
        let round = Round {
            frame: 1,
            address: 1,
            inputs: [0; 2],
            flags: layout::ROUND_ACTIVE,
        };
        let mut link = vec![0u8; NODE];
        let mut context = vec![0u8; CONTEXT];
        let mut live = Allocations::default();
        let node = link.as_mut_ptr();
        let ptr = context.as_mut_ptr();
        // SAFETY: Both allocations remain owned here throughout this test.
        unsafe {
            live.register(node, NODE);
            live.register(ptr, CONTEXT);
        }
        let put = |bytes: &mut [u8], offset: usize, value: usize| {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        };
        let mut data = vec![0; ENEMY_LEN];
        put(&mut data, HEAD + 4, node.addr());
        put(&mut link, 0, ptr.addr());
        put(&mut link, 8, enemy + HEAD);
        put(&mut context, OWNER, enemy);
        put(&mut context, 8, 123);
        let snapshot = |link: &[u8], context: &[u8], registry: &Allocations| {
            let mut memory = Stage::empty(round);
            memory.insert(None, node.addr(), Kind::Core("link"), link)?;
            memory.insert(None, ptr.addr(), Kind::Core("context"), context)?;
            let mut stage = Stage::empty(round);
            stage.insert(None, enemy, Kind::Enemy(0, 1), &data)?;
            capture(&mut stage, None, &memory, registry)?;
            Ok::<Stage, &'static str>(stage)
        };
        let first = snapshot(&link, &context, &live).unwrap();
        assert_eq!(count(&first), 1);
        validate(&first, &first).unwrap();
        assert_eq!(word(&first, ptr.addr() + 8), Some(123));
        let mut locations = Vec::new();
        cursors(&first, enemy, |location| locations.push(location)).unwrap();
        assert_eq!(locations, [[0, 0, 0, 0, 123, 0, 0, 0]]);
        let mut changed = context.clone();
        put(&mut changed, 4, 42);
        let branch = snapshot(&link, &changed, &live).unwrap();
        cursors(&branch, enemy, |location| {
            assert_ne!(location, locations[0])
        })
        .unwrap();
        let mut detached = first.clone();
        let pages = &mut detached.regions.get_mut(&enemy).unwrap().pages;
        put(
            SharedPage::make_mut(&mut pages[HEAD / PAGE]),
            (HEAD + 4) % PAGE,
            0,
        );
        assert!(validate(&detached, &first).is_err());
        put(&mut link, 4, node.addr());
        assert!(snapshot(&link, &context, &live).is_err());
        put(&mut link, 4, 0);
        put(&mut context, OWNER, enemy + 1);
        assert!(snapshot(&link, &context, &live).is_err());
        put(&mut context, OWNER, enemy);
        live.remove(ptr);
        assert!(snapshot(&link, &context, &live).is_err());
    }
}
