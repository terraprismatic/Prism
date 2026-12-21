//! Recycle only private checkpoint bytes on the game thread. Game
//! allocations and objects pending their original free never enter here.
use super::*;

const LIMIT: usize = 16 * 1024 * 1024 / PAGE;

thread_local! {
    static SPARE: RefCell<Vec<SharedPage>> = const { RefCell::new(Vec::new()) };
}

fn spare(len: usize) -> Option<SharedPage> {
    if len != PAGE {
        return None;
    }
    SPARE.with_borrow_mut(Vec::pop)
}

pub(in crate::stage) fn copy(bytes: &[u8]) -> SharedPage {
    if let Some(mut page) = spare(bytes.len())
        && let Some(unique) = SharedPage::get_mut(&mut page)
    {
        unique.copy_from_slice(bytes);
        page
    } else {
        SharedPage::from(bytes)
    }
}

// A reused page already owns the destination buffer. Read straight
// into it and publish it only after the entire read succeeded.
pub(super) fn read(memory: &impl GameMemory, address: usize, len: usize) -> Result<SharedPage> {
    let mut page = spare(len).unwrap_or_else(|| SharedPage::from(&[0u8; PAGE][..len]));
    let unique = SharedPage::get_mut(&mut page).ok_or("shared checkpoint destination")?;
    if !memory.read(address, unique) {
        return Err("unreadable checkpoint page");
    }
    Ok(page)
}

pub(super) fn discard(expired: Stage) {
    SPARE.with_borrow_mut(|spare| {
        for region in expired.regions.into_values() {
            if spare.len() == LIMIT {
                break;
            }
            // Filter out pages shared with another checkpoint now, then
            // require exclusive access again when a page is reused.
            // A shared list still owns every page, even when an individual
            // page has a reference count of one.
            let pages = match region.pages {
                Pages::One(page) => {
                    if page.len() == PAGE && SharedPage::strong_count(&page) == 1 {
                        spare.push(page);
                    }
                    continue;
                }
                Pages::Many(list) => match Shared::try_unwrap(list) {
                    Ok(pages) => pages,
                    Err(_) => continue,
                },
            };
            for page in pages {
                if page.len() == PAGE && SharedPage::strong_count(&page) == 1 {
                    spare.push(page);
                    if spare.len() == LIMIT {
                        break;
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_read_reuses_only_private_storage_and_rejects_short_reads() {
        let mut stage = Stage::empty(Round {
            address: 1,
            frame: 1,
            flags: layout::ROUND_ACTIVE,
            inputs: [0; 2],
        });
        let addr = 0x10000;
        stage
            .insert(None, addr, Kind::Core("data"), &[7; PAGE])
            .unwrap();
        let spare = SharedPage::from(&[1; PAGE][..]);
        let ptr = spare.as_ptr();
        SPARE.with_borrow_mut(|pages| *pages = vec![spare]);
        let new = read(&stage, addr, PAGE).unwrap();
        assert_eq!(new.as_ptr(), ptr);
        assert_eq!(&*new, &[7; PAGE]);
        SPARE.with_borrow_mut(|pages| pages.push(new.clone()));
        assert!(read(&stage, addr, PAGE).is_err());
        assert!(read(&stage, addr + 1, PAGE).is_err());
        assert_eq!(&*read(&stage, addr + PAGE - 3, 3).unwrap(), &[7; 3]);
    }

    #[test]
    fn cloned_lists_detach_on_write_and_never_recycle_live_pages() {
        SPARE.with_borrow_mut(Vec::clear);
        let mut first = Stage::empty(Round {
            address: 1,
            frame: 4,
            flags: layout::ROUND_ACTIVE,
            inputs: [0; 2],
        });
        first
            .insert(None, 0x10000, Kind::Core("data"), &vec![7; 2 * PAGE])
            .unwrap();
        let mut next = first.clone();
        discard(first.clone());
        assert_eq!(SPARE.with_borrow(Vec::len), 0);
        let old = &first.regions[&0x10000].pages;
        let new = &mut next.regions.get_mut(&0x10000).unwrap().pages;
        assert_eq!(old.as_ptr(), new.as_ptr());
        new[1] = copy(&[9; PAGE]);
        assert_ne!(old.as_ptr(), new.as_ptr());
        assert!(SharedPage::ptr_eq(&old[0], &new[0]));
        assert_eq!(old[1][0], 7);
        discard(first);
        assert_eq!(SPARE.with_borrow(Vec::len), 1);
        assert_eq!(next.regions[&0x10000].pages[0][0], 7);
    }

    #[test]
    fn reuse_only_expired_full_pages_and_overwrite_every_byte() {
        SPARE.with_borrow_mut(Vec::clear);
        let mut stage = Stage::empty(Round {
            address: 1,
            frame: 4,
            flags: layout::ROUND_ACTIVE,
            inputs: [0; 2],
        });
        stage
            .insert(None, 0x10000, Kind::Core("data"), &vec![7; 2 * PAGE + 13])
            .unwrap();
        let pages = &stage.regions[&0x10000].pages;
        let retained = pages[0].clone();
        let available = pages[1].as_ptr();
        discard(stage);
        assert_eq!(SPARE.with_borrow(Vec::len), 1);
        assert_eq!(&*copy(&[9; 13]), &[9; 13]);
        let new = copy(&[8; PAGE]);
        assert_eq!(new.as_ptr(), available);
        assert_eq!(&*new, &[8; PAGE]);
        assert_eq!(&*retained, &[7; PAGE]);
        assert_eq!(SPARE.with_borrow(Vec::len), 0);
    }
}
