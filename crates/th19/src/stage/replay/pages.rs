//! Recycle only private checkpoint bytes on the game thread. Game
//! allocations and objects pending their original free never enter here.
use super::*;

const LIMIT: usize = 16 * 1024 * 1024 / PAGE;

thread_local! {
    static SPARE: RefCell<Vec<SharedPage>> = const { RefCell::new(Vec::new()) };
}

pub(in crate::stage) fn copy(bytes: &[u8]) -> SharedPage {
    if bytes.len() == PAGE
        && let Some(mut page) = SPARE.with_borrow_mut(Vec::pop)
        && let Some(unique) = SharedPage::get_mut(&mut page)
    {
        unique.copy_from_slice(bytes);
        return page;
    }
    SharedPage::from(bytes)
}

pub(super) fn discard(expired: Stage) {
    SPARE.with_borrow_mut(|spare| {
        for region in expired.regions.into_values() {
            if spare.len() == LIMIT {
                break;
            }
            // Filter out pages shared with another checkpoint now, then
            // require exclusive access again when a page is reused.
            for page in region.pages {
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
