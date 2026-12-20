//! Inspect the native CPU duel's character-specific allocations before
//! adding them to the rollback checkpoint allowlist.
use super::*;
use std::collections::BTreeSet;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Survey {
    pub picks: [u8; 2],
    pub updates: u32,
}

pub(super) static SETTINGS: OnceLock<Survey> = OnceLock::new();
type Shape = (&'static str, usize, usize, u32);
thread_local! {
    static SEEN: RefCell<BTreeSet<Shape>> = const { RefCell::new(BTreeSet::new()) };
}

pub(super) fn sample(base: usize) {
    let Some(registry) = TRACKED.get().and_then(|registry| registry.lock().ok()) else {
        return;
    };
    let read = |address| crate::observe::word(&LocalMemory, address).unwrap_or_default() as usize;
    let classify = |kind, side, address| {
        if address == 0 {
            return;
        }
        let class = read(address).checked_sub(base).unwrap_or_default();
        let len = registry.size(address).unwrap_or_default();
        let character = read(base + layout::VERSUS_GLOBALS + side * 0xc8 + 12);
        if !SEEN.with_borrow_mut(|seen| seen.insert((kind, character, class, len as u32))) {
            return;
        }
        let links: Vec<_> = (4..len.min(0x3000))
            .step_by(4)
            .filter_map(|offset| {
                let ptr = read(address + offset);
                let len = registry.size(ptr)?;
                (ptr != address).then_some([
                    offset,
                    len,
                    read(ptr)
                        .checked_sub(base)
                        .filter(|&rva| rva < 0x1c0000)
                        .unwrap_or_default(),
                ])
            })
            .collect();
        report(
            json!({"event":"roster_object","kind":kind,"character":character,
            "class_rva":class,"size":len,"allocation_links":links}),
        );
    };
    for side in 0..2 {
        let root = base + layout::P1_ROOT - 4 + side * 0x3c;
        let controller = read(read(root + 0x38) + 0x18);
        classify("controller", side, controller);
        classify("field", side, read(read(root + 0x18) + 0x8c));
        classify("bomb", side, read(read(root + 0x1c) + 0x14));
        for (kind, head, node) in [
            ("attack", read(controller + 0x64), 0x128),
            ("laser", read(read(root + 0x14) + 0x14), 8),
        ] {
            let mut link = head;
            for _ in 0..256 {
                let Some(address) = link.checked_sub(node) else {
                    break;
                };
                if registry.size(address).is_none() {
                    break;
                }
                classify(kind, side, address);
                link = read(link + 4);
            }
        }
    }
}
