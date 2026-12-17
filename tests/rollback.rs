use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use ggrs::{Frame, Message, NonBlockingSocket};
use prism_netplay::rollback::{Buttons, Rollback, Seat, Simulation, Tick, sync_test};

#[derive(Default)]
struct Model {
    state: u128,
    frames: BTreeMap<Frame, u128>,
    confirmed: BTreeMap<Frame, u128>,
    restores: u32,
    diverge: bool,
}

impl Simulation for Model {
    type Snapshot = u128;

    fn capture(&mut self) -> Result<(u128, u128), String> {
        Ok((self.state, self.state))
    }

    fn restore(&mut self, state: &u128) -> Result<(), String> {
        self.state = *state + u128::from(self.diverge);
        self.restores += 1;
        Ok(())
    }

    fn step(&mut self, frame: Frame, [left, right]: [Buttons; 2]) -> Result<(), String> {
        self.state = self.state.wrapping_mul(6364136223846793005).wrapping_add(
            frame as u128 + (u128::from(left.bits()) << 8) + u128::from(right.bits()),
        );
        self.frames.insert(frame, self.state);
        Ok(())
    }

    fn confirm_through(&mut self, frame: Frame) -> Result<(), String> {
        let next = self
            .confirmed
            .last_key_value()
            .map_or(0, |(previous, _)| previous + 1);
        for confirmed in next..=frame {
            self.confirmed.insert(confirmed, self.frames[&confirmed]);
        }
        Ok(())
    }
}

fn input(frame: u16) -> [Buttons; 2] {
    [
        Buttons::new((frame % 13) ^ Buttons::SHOT),
        Buttons::new((frame / 3 % 23) ^ Buttons::FOCUS),
    ]
}

#[test]
fn sync_test_replays_to_the_same_state_for_ten_thousand_frames() {
    let mut model = Model::default();
    sync_test(&mut model, (0..10_000).map(input)).unwrap();
    assert!(model.restores > 9_900);
    let mut reference = Model::default();
    for frame in 0..10_000 {
        reference.step(frame, input(frame as u16)).unwrap();
    }
    assert_eq!(model.state, reference.state);
}

#[test]
fn sync_test_fails_if_restore_changes_state() {
    let mut model = Model {
        diverge: true,
        ..Model::default()
    };
    assert!(sync_test(&mut model, (0..100).map(input)).is_err());
}

struct Packet {
    from: usize,
    delivery: u32,
    message: Message,
}

#[derive(Default)]
struct Link {
    step: u32,
    delayed: bool,
    inbox: [Vec<Packet>; 2],
}

struct Socket {
    seat: usize,
    link: Arc<Mutex<Link>>,
    sent: u32,
}

impl NonBlockingSocket<usize> for Socket {
    fn send_to(&mut self, message: &Message, address: &usize) {
        let mut link = self.link.lock().unwrap();
        self.sent += 1;
        if link.delayed && self.sent.is_multiple_of(19) {
            return;
        }
        let wait = if link.delayed { 2 + (self.sent % 3) } else { 0 };
        let delivery = link.step + wait;
        link.inbox[*address].push(Packet {
            from: self.seat,
            delivery,
            message: message.clone(),
        });
    }

    fn receive_all_messages(&mut self) -> Vec<(usize, Message)> {
        let mut link = self.link.lock().unwrap();
        let step = link.step;
        link.inbox[self.seat]
            .extract_if(.., |packet| packet.delivery <= step)
            .map(|packet| (packet.from, packet.message))
            .collect()
    }
}

#[test]
fn peers_rewind_and_agree_with_late_reordered_and_dropped_input() {
    let link = Arc::new(Mutex::new(Link::default()));
    let sock = |seat| Socket {
        seat,
        link: Arc::clone(&link),
        sent: 0,
    };
    let mut host = Rollback::start(Model::default(), Seat::Host, 1, 1, sock(0)).unwrap();
    let mut guest = Rollback::start(Model::default(), Seat::Guest, 0, 1, sock(1)).unwrap();
    let mut rollbacks = 0;
    for step in 0..800 {
        {
            let mut link = link.lock().unwrap();
            link.step = step;
            link.delayed = step >= 20;
        }
        let [left, right] = input(step as u16);
        for tick in [host.tick(left).unwrap(), guest.tick(right).unwrap()] {
            if matches!(tick, Tick::Advanced { rewound: 1.., .. }) {
                rollbacks += 1;
            }
        }
    }
    assert!(rollbacks > 20, "observed {rollbacks} rollbacks");
    let host = &host.game().confirmed;
    let guest = &guest.game().confirmed;
    assert!(host.len().min(guest.len()) > 400);
    for (frame, state) in host {
        if let Some(peer) = guest.get(frame) {
            assert_eq!(state, peer, "confirmed frame {frame}");
        }
    }
}

#[test]
fn delay_uses_peer_latency_and_clamps() {
    use prism_netplay::rollback::recommended_delay;
    use std::time::Duration;
    for (ms, frames) in [
        (0, 0),
        (80, 0),
        (133, 0),
        (134, 1),
        (200, 2),
        (350, 7),
        (900, 9),
    ] {
        assert_eq!(recommended_delay(Duration::from_millis(ms)), frames);
    }
}

#[test]
fn supports_each_delay_and_live_changes_with_different_peer_settings() {
    for delay in 0..=9 {
        let link = Arc::new(Mutex::new(Link::default()));
        let sock = |seat| Socket {
            seat,
            link: link.clone(),
            sent: 0,
        };
        let mut host = Rollback::start(Model::default(), Seat::Host, 1, delay, sock(0)).unwrap();
        let mut guest =
            Rollback::start(Model::default(), Seat::Guest, 0, 9 - delay, sock(1)).unwrap();
        assert!(host.set_delay(10).is_err());
        assert!(Rollback::start(Model::default(), Seat::Host, 1, 10, sock(0)).is_err());
        let mut next = [0; 2];
        for tick in 0..360 {
            if tick == 145 {
                host.set_delay(9 - delay).unwrap();
                guest.set_delay(delay).unwrap();
            }
            for (id, session) in [&mut host, &mut guest].into_iter().enumerate() {
                if let Tick::Advanced { frame, .. } = session.tick(input(next[id])[id]).unwrap() {
                    next[id] = frame as u16;
                }
            }
        }
        let a = &host.game().confirmed;
        let b = &guest.game().confirmed;
        assert!(a.len().min(b.len()) > 290);
        let mut reference = Model::default();
        for i in 0..a.len().min(b.len()) as i32 {
            assert_eq!(a[&i], b[&i], "delay {delay}, frame {i}");
            if i < 100 {
                let actions = [delay, 9 - delay].map(|d| (i as u16).checked_sub(d as u16));
                reference
                    .step(
                        i,
                        std::array::from_fn(|id| {
                            actions[id].map(|f| input(f)[id]).unwrap_or_default()
                        }),
                    )
                    .unwrap();
                assert_eq!(a[&i], reference.state, "delay {delay}, frame {i}");
            }
        }
    }
}

#[test]
fn long_ack_history_does_not_expand_the_game_prediction_ring() {
    use prism_netplay::rollback::MAX_PREDICTION;
    let link = Arc::new(Mutex::new(Link::default()));
    let peer = |seat, id| {
        Rollback::start(
            Model::default(),
            seat,
            1 - id,
            0,
            Socket {
                seat: id,
                link: link.clone(),
                sent: 0,
            },
        )
        .unwrap()
    };
    let mut host = peer(Seat::Host, 0);
    let mut guest = peer(Seat::Guest, 1);
    for _ in 0..32 {
        let ready = [
            host.poll_synchronization().unwrap(),
            guest.poll_synchronization().unwrap(),
        ];
        if ready == [true; 2] {
            break;
        }
    }
    // No guest gameplay packets at all. Keep polling the host well
    // beyond its limit, then let the missing inputs arrive together.
    let mut next = 0;
    for _ in 0..40 {
        match host.tick(input(next)[0]).unwrap() {
            Tick::Advanced { frame, .. } => next = frame as u16,
            Tick::Waiting { .. } => assert_eq!(usize::from(next), MAX_PREDICTION),
            _ => panic!("handshake incomplete"),
        }
    }
    assert_eq!(usize::from(next), MAX_PREDICTION);
    for i in 0..next {
        assert!(matches!(
            guest.tick(input(i)[1]).unwrap(),
            Tick::Advanced { .. }
        ));
    }
    assert!(
        matches!(host.tick(input(next)[0]).unwrap(),Tick::Advanced{rewound,..} if usize::from(rewound)==MAX_PREDICTION)
    );
    let mut reference = Model::default();
    for i in 0..next {
        reference.step(i.into(), input(i)).unwrap();
        assert_eq!(host.game().confirmed[&i32::from(i)], reference.state);
        assert_eq!(guest.game().confirmed[&i32::from(i)], reference.state);
    }
}
