use super::*;

fn fixture(frame: u32) -> Stage {
    Stage::empty(Round {
        frame,
        flags: layout::ROUND_ACTIVE,
        inputs: [0; 2],
        address: 0x10000,
    })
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
