//! Only the two real player input blocks drive the native Versus cursors.
use super::*;
use crate::bridge::{Pick, Selection};
use crate::input::InputBlock;
use crate::stage::replay::network::{self, Settings};

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Default)]
struct Menu {
    initialized: [bool; 2],
    tick: usize,
    last: Option<Selection>,
    held: [u8; 2],
    done: bool,
}

pub(super) fn card_initialized(side: usize) {
    MENU.with_borrow_mut(|m| m.initialized[side] = true);
}

thread_local! {
    static MENU: RefCell<Menu> = RefCell::new(Menu::default());
}

fn read_state(base: usize, ready: [u32; 2]) -> Result<Selection> {
    let read = |a| crate::observe::word(&LocalMemory, a).ok_or("unreadable selection");
    let app = read(base + layout::APP_ROOT)? as usize;
    let (_, _, menu) = update_tasks(&LocalMemory, app)
        .and_then(|list| list.into_iter().find(|t| t.0 == 11))
        .ok_or("missing character menu")?;
    let mut picks = Pick::DEFAULTS;
    for (side, pick) in picks.iter_mut().enumerate() {
        let cards = read(base + 0x1d1a28 + side * 4)? as usize;
        pick.character = read(menu + 0x104 + side * 0xd8)?
            .try_into()
            .map_err(|_| "invalid character cursor")?;
        pick.card = read(cards + 0x1c0)?
            .try_into()
            .map_err(|_| "invalid card cursor")?;
        if !pick.valid() || ready[side] > 1 {
            report(json!({"event":"bad_selector","side":side,"pick":pick,"ready":ready}));
            return Err("unsupported character or card cursor");
        }
    }
    Ok(Selection {
        picks,
        ready: ready.map(|v| v == 1),
    })
}

// Do not let either cursor enter a character or card whose native
// allocations cannot yet be restored. Focus alone cycles cards on release,
// so only forward it together with an allowed direction.
fn buttons(pick: Pick, ready: bool, input: u8, previous: u8) -> u8 {
    let pressed = input & !previous;
    if ready {
        return pressed & 6;
    }
    let (index, count) = if input & 8 != 0 {
        (pick.card, Pick::CARD_COUNT)
    } else {
        (pick.character, Pick::CHARACTERS.len() as u8)
    };
    match input & 0xc0 {
        64 if index > 0 && pressed & 64 != 0 => input & 0xc8,
        128 if index + 1 < count && pressed & 128 != 0 => input & 0xc8,
        _ => pressed & 1,
    }
}

fn scripted(tick: usize, state: Selection, settings: Settings) -> u8 {
    let i = settings.seat;
    // The two-window test exercises unready before choosing the target.
    if tick < 100 {
        return match (i, tick) {
            (0, 60) => 1,
            (0, 80) => 4,
            _ => 0,
        };
    }
    if !tick.is_multiple_of(20) || state.ready[i] {
        return 0;
    }
    let target = settings.picks[i];
    let pick = state.picks[i];
    if pick.character != target.character {
        if target.character > pick.character {
            128
        } else {
            64
        }
    } else if pick.card != target.card {
        if target.card > pick.card { 136 } else { 72 }
    } else {
        1
    }
}

fn inject(base: usize, pair: [u8; 2]) -> Result<()> {
    for (side, input) in [pair[0], pair[1], 0].into_iter().enumerate() {
        let addr = base + layout::P1_INPUT + side * layout::INPUT_BLOCK_LEN;
        let mut bytes = [0; layout::INPUT_BLOCK_LEN];
        if !LocalMemory.read(addr + 4 * layout::INPUT_BLOCK_LEN, &mut bytes) {
            return Err("missing prior menu poll");
        }
        let next = InputBlock::decode(&bytes)
            .ok_or("bad menu block")?
            .device_poll(input.into());
        // SAFETY: Verified game device blocks and shared menu block.
        unsafe {
            std::ptr::copy_nonoverlapping(
                next.words().as_ptr(),
                addr as *mut u32,
                next.words().len(),
            )
        };
    }
    Ok(())
}

pub(super) fn poll(base: usize, settings: Settings) -> Result<bool> {
    MENU.with_borrow_mut(|menu| {
        if menu.done {
            inject(base, [0; 2])?;
            return Ok(true);
        }
        let Some((11, _, 19, 2, 0, a, b)) = menu_state(&LocalMemory, base) else {
            if menu.tick > 0 {
                return Err("left character select before agreement");
            }
            // Keep physical input from steering automatic navigation.
            inject(base, [0; 2])?;
            return Ok(false);
        };
        if menu.initialized != [true; 2] {
            inject(base, [0; 2])?;
            return Ok(true);
        }
        if menu.tick == 0 {
            network::trial_cards(base, Pick::DEFAULTS);
        }
        let state = read_state(base, [a, b])?;
        if !settings.human && menu.tick == 100 && state.ready != [false; 2] {
            return Err("unable to undo scripted selection");
        }
        let input = if settings.human {
            let raw = crate::observe::word(&LocalMemory, base + layout::P1_INPUT)
                .ok_or("missing local menu poll")?;
            // TH19 accepts both the local shot binding and menu confirm.
            raw as u8 | u8::from(raw & 0x80000 != 0)
        } else {
            scripted(menu.tick, state, settings)
        };
        let pair = network::select(settings, state, input)?;
        // Require a fresh press after entry. Releasing focus while a
        // direction is held must not change the character as well.
        let action = if menu.tick < 30 {
            [0; 2]
        } else {
            std::array::from_fn(|i| buttons(state.picks[i], state.ready[i], pair[i], menu.held[i]))
        };
        menu.held = pair;
        hud::select(settings.seat, state, menu.tick >= 30);
        if menu.last != Some(state) || action != [0; 2] {
            report(json!({"event":"selection","tick":menu.tick,"state":state,"buttons":action}));
        }
        menu.last = Some(state);
        menu.tick += 1;
        inject(base, action)?;
        if state.ready == [true; 2] {
            if !settings.human && state.picks != settings.picks {
                return Err("scripted choices differ from test settings");
            }
            network::trial_cards(base, state.picks);
            network::prepare(base, settings);
            menu.done = true;
        }
        Ok(true)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn character_and_card_edges_stay_in_supported_range() {
        let first = Pick::DEFAULTS[0];
        let last = Pick {
            character: 1,
            card: 2,
        };
        for input in 0..=255 {
            assert!(matches!(buttons(first, false, input, 0), 0 | 1 | 128 | 136));
            assert!(matches!(buttons(last, false, input, 0), 0 | 1 | 64 | 72));
            assert_eq!(buttons(first, false, input, input), 0);
        }
        assert_eq!(buttons(first, false, 128, 136), 0);
        assert_eq!(buttons(last, true, 4, 0), 4);
        assert_eq!(buttons(last, false, 4, 0), 0);
        assert_eq!(buttons(first, false, 136, 0), 136);
        assert_eq!(buttons(last, false, 64, 0), 64);
    }
}
