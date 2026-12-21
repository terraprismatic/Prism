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
    focus_tap: [bool; 2],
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

// v1.10c Versus navigation at RVA 0x1a9ad8, ordered up, down, left, right.
// Slot 19 is not a fighter. Keep both cursors on explicit picks and
// route automated tests through the same native button presses as players.
const GRID: [[u8; 4]; Pick::CHARACTERS.len()] = [
    [17, 2, 1, 1],
    [18, 4, 0, 0],
    [0, 5, 4, 3],
    [1, 6, 2, 4],
    [1, 7, 3, 2],
    [2, 8, 7, 6],
    [3, 9, 5, 7],
    [4, 10, 6, 5],
    [5, 11, 10, 9],
    [6, 12, 8, 10],
    [7, 13, 9, 8],
    [8, 14, 13, 12],
    [9, 15, 11, 13],
    [10, 16, 12, 11],
    [11, 17, 16, 15],
    [12, 18, 14, 16],
    [13, 19, 15, 14],
    [14, 0, 19, 18],
    [15, 1, 17, 19],
];

fn directions(character: u8) -> impl Iterator<Item = (u8, u8)> {
    [16, 32, 64, 128]
        .into_iter()
        .zip(GRID[character as usize])
        .filter(|&(_, next)| (next as usize) < GRID.len())
}

fn scripted_direction(from: u8, to: u8) -> u8 {
    let mut queue = std::collections::VecDeque::from([(from, 0)]);
    let mut seen = [false; GRID.len()];
    seen[from as usize] = true;
    while let Some((current, first)) = queue.pop_front() {
        if current == to {
            return first;
        }
        for (button, next) in directions(current) {
            if !seen[next as usize] {
                seen[next as usize] = true;
                queue.push_back((next, if first == 0 { button } else { first }));
            }
        }
    }
    0
}

// Focus alone cycles cards on release, so only forward it together
// with an allowed direction.
fn buttons(pick: Pick, ready: bool, input: u8, previous: u8) -> u8 {
    let pressed = input & !previous;
    if ready {
        return pressed & 6;
    }
    if pressed & 0xf0 == 0 {
        return pressed & 1;
    }
    if input & 8 == 0 {
        return directions(pick.character)
            .find(|(button, _)| pressed & button != 0)
            .map_or(0, |(button, _)| button);
    }
    card_step(pressed & 0x50 != 0)
}

fn card_step(left: bool) -> u8 {
    if left { 72 } else { 136 }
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
        scripted_direction(pick.character, target.character)
    } else if pick.card != target.card {
        let distance = (target.card + Pick::CARD_COUNT - pick.card) % Pick::CARD_COUNT;
        card_step(distance > Pick::CARD_COUNT / 2)
    } else {
        1
    }
}

// Some two-player keyboard layouts route arrows outside the P1 block.
// Offer the stock navigation keys only while this game owns focus.
fn navigation_keys() -> u8 {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetForegroundWindow() -> usize;
        fn GetWindowThreadProcessId(window: usize, pid: *mut u32) -> u32;
        fn GetAsyncKeyState(key: i32) -> i16;
    }
    let mut pid = 0;
    // SAFETY: The process ID output is writable and the five VK codes
    // below are fixed. No text input or gameplay keys are queried.
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), &mut pid);
        if pid != std::process::id() {
            return 0;
        }
        [(0x10, 8), (0x25, 64), (0x26, 16), (0x27, 128), (0x28, 32)]
            .into_iter()
            .fold(0, |mask, (vk, bit)| {
                if GetAsyncKeyState(vk) < 0 {
                    mask | bit
                } else {
                    mask
                }
            })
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
            let shared = crate::observe::word(&LocalMemory,base+layout::P1_INPUT+2*layout::INPUT_BLOCK_LEN).unwrap_or_default();
            let sample = raw as u8 | (shared as u8 & 0xf8) | navigation_keys() | u8::from(raw & 0x80000 != 0);
            if sample != menu.held[settings.seat] && sample != 0 {
                report(json!({"event":"menu_sample","tick":menu.tick,"local":raw & 255,"shared":shared & 255}));
            }
            sample
        } else {
            scripted(menu.tick, state, settings)
        };
        let pair = network::select(settings, state, input)?;
        // Require a fresh press after entry. Releasing focus while a
        // direction is held must not change the character as well.
        let action = if menu.tick < 30 {
            [0; 2]
        } else {
            std::array::from_fn(|i| {
                let input = pair[i];
                let prior = menu.held[i];
                let tap = menu.focus_tap[i] && input == 0;
                menu.focus_tap[i] = !state.ready[i] && input == 8 && (prior & 8 == 0 || menu.focus_tap[i]);
                if tap && !state.ready[i] {
                    card_step(false)
                } else {
                    buttons(state.picks[i], state.ready[i], input, prior)
                }
            })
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
    fn either_player_can_reach_every_fighter_without_entering_slot_19() {
        for start in Pick::DEFAULTS {
            for target in 0..GRID.len() as u8 {
                let mut pick = start;
                for _ in 0..GRID.len() {
                    if pick.character == target {
                        break;
                    }
                    let key = scripted_direction(pick.character, target);
                    assert_ne!(key, 0);
                    assert_eq!(buttons(pick, false, key, 0), key);
                    pick.character =
                        GRID[pick.character as usize][key.trailing_zeros() as usize - 4];
                    assert!(pick.valid());
                }
                assert_eq!(pick.character, target);
            }
        }
        for (character, key) in [(16, 32), (17, 64), (18, 128)] {
            assert_eq!(buttons(Pick { character, card: 0 }, false, key, 0), 0);
        }
    }

    #[test]
    fn character_and_card_edges_stay_in_supported_range() {
        let first = Pick::DEFAULTS[0];
        let last = Pick {
            character: 1,
            card: Pick::CARD_COUNT - 1,
        };
        for input in 0..=255 {
            if input & 8 != 0 {
                assert_eq!(
                    buttons(first, false, input, 0),
                    buttons(last, false, input, 0)
                );
            }
            assert_eq!(buttons(first, false, input, input), 0);
        }
        assert_eq!(buttons(first, false, 128, 136), 0);
        assert_eq!(buttons(last, true, 4, 0), 4);
        assert_eq!(buttons(last, false, 4, 0), 0);
        assert_eq!(buttons(first, false, 72, 0), 72);
        assert_eq!(buttons(last, false, 136, 0), 136);
        for key in [16, 32, 64, 128] {
            assert_eq!(buttons(first, false, key, 0), key);
            assert_eq!(buttons(last, false, key, 0), key);
        }
    }
}
