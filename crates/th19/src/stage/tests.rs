use super::*;

#[test]
fn in_process_trial_checks_ownership_and_puts_back_present_bytes() {
    let mut allocations = trial::Allocations::default();
    let mut backing: Vec<_> = (0..5).map(|_| vec![8u8; PAGE + 3]).collect();
    let mut addresses = Vec::new();
    for bytes in &mut backing {
        let p = bytes.as_mut_ptr();
        // SAFETY: The buffers remain live and stationary until the trial returns.
        unsafe { allocations.register(p, bytes.len()) };
        addresses.push(p.addr());
    }
    let generation = allocations.sequence();
    let mut history = History::default();
    for frame in 0..=8 {
        let mut stage = fixture(frame);
        for (i, &address) in addresses.iter().enumerate() {
            // Use real host pointers for this test even on a 64-bit test runner.
            let kind = [
                Kind::Manager(0, 28),
                Kind::Manager(1, 28),
                Kind::Manager(0, 35),
                Kind::Manager(1, 35),
                Kind::Enemy(0, 1),
            ][i];
            stage.regions.insert(
                address,
                Region {
                    kind,
                    len: PAGE + 3,
                    pages: Pages::Many(Shared::new(vec![
                        SharedPage::from(vec![frame as u8; PAGE]),
                        SharedPage::from(vec![frame as u8; 3]),
                    ])),
                },
            );
        }
        history.push(stage);
    }
    // SAFETY: The single-threaded test owns every allocation exclusively.
    let frames: Vec<_> = history.frames.iter().collect();
    let run =
        |registry: &trial::Allocations| unsafe { trial::round_trip(&frames, registry, generation) };
    let result = run(&allocations).unwrap();
    assert_eq!(result.pages, 10);
    assert_eq!(result.bytes, 5 * (PAGE + 3));
    assert!(backing.iter().flatten().all(|&byte| byte == 8));
    backing[3][4] = 6;
    assert_eq!(run(&allocations), Err("stage changed before restore"));
    assert_eq!(backing[3][4], 6);
    backing[3][4] = 8;
    let p = backing[1].as_mut_ptr();
    allocations.remove(p);
    assert_eq!(run(&allocations), Err("allocation not tracked"));
    // SAFETY: Simulate a new allocation at the same address.
    unsafe { allocations.register(p, PAGE + 3) };
    assert_eq!(run(&allocations), Err("allocation changed during window"));
}

fn fixture(frame: u32) -> Stage {
    Stage::empty(Round {
        frame,
        flags: layout::ROUND_ACTIVE,
        inputs: [0; 2],
        address: 0x10000,
    })
}

#[test]
fn dense_enemy_lists_keep_owner_link_and_count_guards() {
    const START: usize = 0x1000000;
    const MANAGER: usize = 0x20000;
    struct Enemies(usize, bool);
    impl GameMemory for Enemies {
        fn read(&self, address: usize, data: &mut [u8]) -> bool {
            let i = (address - START) / ENEMY_LEN;
            assert!(i < self.0);
            data.fill(0);
            let mut put = |offset, value: usize| {
                data[offset..offset + 4].copy_from_slice(&(value as u32).to_le_bytes());
            };
            put(ENEMY_NODE, address);
            if i + 1 < self.0 {
                put(ENEMY_NODE + 4, address + ENEMY_LEN + ENEMY_NODE);
            }
            put(
                ENEMY_NODE + 8,
                if i == 0 {
                    MANAGER + 0x4b4c
                } else {
                    address - ENEMY_LEN + ENEMY_NODE
                },
            );
            put(0x6858, i + 1);
            put(0x68e0, ROOT + usize::from(self.1 && i == 256));
            true
        }
    }
    let run = |memory: Enemies| {
        let mut stage = fixture(1);
        let first = ((START + ENEMY_NODE) as u32).to_le_bytes();
        stage.insert(None, MANAGER + 0x4b50, Kind::Manager(0, 35), &first)?;
        capture_enemies(
            &mut stage,
            None,
            &memory,
            0,
            0,
            MANAGER,
            &mut vec![0; ENEMY_LEN],
            &mut |_, _, _, _| Ok(false),
        )?;
        Ok(stage.enemies[0])
    };
    assert_eq!(run(Enemies(300, false)), Ok(300));
    assert_eq!(
        run(Enemies(300, true)),
        Err("inconsistent enemy side or owner")
    );
    assert_eq!(
        run(Enemies(MAX_ENEMIES + 1, false)),
        Err("enemy count exceeded per-side rollback limit")
    );
}

#[test]
fn catch_up_recomputes_from_the_rewound_frame_and_flags_corrupt_history() {
    use crate::input::Poll;
    let mut poll = Poll {
        current: Default::default(),
        previous: Default::default(),
    };
    let mut history = History::default();
    for frame in 0..=8 {
        let mut stage = fixture(frame);
        stage.round.inputs = [
            if frame >= 2 { 0x10 } else { 0 },
            if frame == 4 { 1 } else { 0 },
        ];
        poll.advance(stage.round.inputs);
        for (i, (name, block)) in [
            ("p1_input", &poll.current[0]),
            ("p2_input", &poll.current[1]),
            ("p1_previous", &poll.previous[0]),
            ("p2_previous", &poll.previous[1]),
        ]
        .into_iter()
        .enumerate()
        {
            let bytes: Vec<_> = block.words().iter().flat_map(|w| w.to_le_bytes()).collect();
            stage
                .insert(
                    history.latest(),
                    0x30000 + i * PAGE,
                    Kind::Core(name),
                    &bytes,
                )
                .unwrap();
        }
        stage
            .insert(
                history.latest(),
                0x40000,
                Kind::Core("game_speed"),
                &0f32.to_le_bytes(),
            )
            .unwrap();
        history.push(stage);
    }
    let mut window = history.window().unwrap();
    let report = window.audit().unwrap();
    assert_eq!((report.input_steps, report.first_input_mismatch), (8, None));
    window.0[4].round.inputs[1] = 0;
    assert_eq!(window.audit().unwrap().first_input_mismatch, Some(4));
}

#[test]
fn restores_across_enemy_reuse_birth_and_death() {
    let mut history = History::default();
    for frame in 0..=12 {
        let mut s = fixture(frame);
        let mut bytes = vec![0; 2 * PAGE + 3];
        bytes[PAGE - 1] = frame as u8;
        bytes[2 * PAGE + 2] = frame as u8;
        s.insert(history.latest(), 0x10000, Kind::Core("round"), &bytes)
            .unwrap();
        if frame != 7 {
            let generation = if frame < 9 { 1 } else { 2 };
            s.insert(
                history.latest(),
                0x20000,
                Kind::Enemy(1, generation),
                &[frame as u8; 12],
            )
            .unwrap();
        }
        history.push(s);
    }
    assert!(history.checkpoint(9).is_err());
    let audit = history.window().unwrap().audit().unwrap();
    assert_eq!((audit.start_frame, audit.end_frame), (4, 12));
    assert_eq!((audit.created, audit.removed, audit.replayed), (2, 2, 8));
    assert_eq!(audit.restored_bytes, PAGE + 3 + 12);
    let mut image = StageImage::new(history.latest().unwrap());
    image.restore(history.checkpoint(5).unwrap()).unwrap();
    assert!(word(&image, 0x20000).is_none());
    let mut cross_page = [0; 3];
    assert!(image.read(0x10000 + PAGE - 1, &mut cross_page));
    assert_eq!(cross_page, [7, 0, 0]);
    assert!(!image.read(0x10000 + 2 * PAGE + 1, &mut cross_page));
}

#[test]
fn invalid_layout_or_frame_gap_breaks_the_window() {
    let mut history = History::default();
    for frame in 0..=8 {
        history.push(fixture(frame));
    }
    assert!(history.window().is_ok());
    history.push(fixture(10));
    assert!(history.checkpoint(1).is_err());
    let mut invalid = fixture(11);
    invalid
        .insert(None, 0x10000, Kind::Core("changed"), &[1; 100])
        .unwrap();
    assert!(
        invalid
            .insert(None, 0x10001, Kind::Enemy(0, 5), &[2; 5])
            .is_err()
    );
    let mut image = StageImage::new(history.latest().unwrap());
    assert!(image.restore(&invalid).is_err());
    image.verify(history.latest().unwrap()).unwrap();
    history.push(invalid);
    assert!(history.checkpoint(1).is_err());
}

#[test]
fn rejects_out_of_range_and_cyclic_bullet_links() {
    let mut pool = vec![0; 0x815728];
    let base = 0x20000;
    let pointer = ((base + 0x60) as u32).to_le_bytes();
    pool[0x8156d8..0x8156dc].copy_from_slice(&pointer);
    pool[0x60..0x64].copy_from_slice(&pointer);
    assert_eq!(bullet_count(&pool, base), Ok(1));
    pool[0x64..0x68].copy_from_slice(&pointer);
    assert!(bullet_count(&pool, base).is_err());
    pool[0x64..0x68].copy_from_slice(&1u32.to_le_bytes());
    assert!(bullet_count(&pool, base).is_err());
}

#[test]
fn page_comparison_covers_every_byte_and_handles_short_pages() {
    let source = vec![0x55; PAGE + 1];
    let a = &source[1..];
    let mut b = a.to_vec();
    assert!(same_page(a, &b));
    for i in 0..PAGE {
        b[i] ^= 1;
        assert!(!same_page(a, &b), "offset {i}");
        b[i] ^= 1;
    }
    assert!(same_page(&a[..PAGE - 1], &b[..PAGE - 1]));
    assert!(!same_page(a, &b[..PAGE - 1]));
}

#[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
#[test]
fn compare_only_live_pool_bytes_within_the_original_extent() {
    let mut storage = vec![0x9au8; PAGE * 2 + 39];
    let ptr = storage.as_mut_ptr();
    let addr = ptr.addr();
    let len = storage.len();
    let mut live = trial::Allocations::default();
    // SAFETY: storage stays allocated without resizing until remove.
    unsafe { live.register(ptr, len) };
    for offset in [0, PAGE, PAGE * 2] {
        let mut page = storage[offset..len.min(offset + PAGE)].to_vec();
        assert_eq!(live.same_bytes(addr, len, offset, &page), Ok(true));
        for i in 0..page.len() {
            page[i] ^= 1;
            assert_eq!(live.same_bytes(addr, len, offset, &page), Ok(false));
            page[i] ^= 1;
        }
    }
    assert!(live.same_bytes(addr, len + 1, 0, &storage).is_err());
    assert!(live.same_bytes(addr, len, 1, &storage).is_err());
    assert!(live.same_bytes(addr, len, usize::MAX, &storage).is_err());
    live.remove(ptr);
    assert!(live.same_bytes(addr, len, 0, &storage).is_err());
}
