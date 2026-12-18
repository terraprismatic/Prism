//! A local, clocked lab cable. Each process runs one GGRS seat. TCP
//! bounds the clock skew, while GGRS sees only the delayed,
//! lossy packets. Never use a remote process's state as a checkpoint.
use super::*;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::Instant;

// Leave room for both games to pace their own draws. A packet must be
// queued by its earliest possible delivery tick, including zero jitter.
pub(crate) const PIPELINE: usize = 4;
const LATENCY: usize = (BASE_RTT_MS * 60).div_ceil(2000) as usize;
const _: () = assert!(PIPELINE > 0 && PIPELINE <= LATENCY);

const MAX_BATCH: usize = 16 * 1024;
const TIMEOUT: Duration = Duration::from_secs(20);

pub(crate) struct Wire(TcpStream);

impl Wire {
    pub fn connect(listener: Option<TcpListener>, port: u16, token: u128) -> Result<Self> {
        let host = listener.is_some();
        let stream = if let Some(listener) = listener {
            listener
                .set_nonblocking(true)
                .map_err(|_| "listener error")?;
            let start = Instant::now();
            loop {
                match listener.accept() {
                    Ok((s, addr)) if addr.ip().is_loopback() => break s,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            && start.elapsed() < TIMEOUT =>
                    {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    _ => return Err("local guest did not connect"),
                }
            }
        } else {
            TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), TIMEOUT)
                .map_err(|_| "local host unavailable")?
        };
        stream
            .set_nonblocking(false)
            .and_then(|_| stream.set_nodelay(true))
            .and_then(|_| stream.set_write_timeout(Some(TIMEOUT)))
            .and_then(|_| stream.set_read_timeout(Some(TIMEOUT)))
            .map_err(|_| "local stream setup failed")?;
        let mut wire = Self(stream);
        let hello = (2u32, token);
        if !host {
            wire.send(&hello)?;
        }
        if wire.receive::<(u32, u128)>()? != hello {
            return Err("wrong local session");
        }
        if host {
            wire.send(&hello)?;
        }
        Ok(wire)
    }

    fn exchange<T: Serialize + serde::de::DeserializeOwned>(&mut self, value: &T) -> Result<T> {
        self.send(value)?;
        self.receive()
    }

    fn send(&mut self, value: &impl Serialize) -> Result<()> {
        let bytes = bincode::DefaultOptions::new()
            .with_limit(MAX_BATCH as u64)
            .serialize(value)
            .map_err(|_| "oversized local batch")?;
        self.0
            .write_all(&(bytes.len() as u16).to_le_bytes())
            .and_then(|_| self.0.write_all(&bytes))
            .map_err(|_| "local peer stopped")
    }

    fn receive<T: serde::de::DeserializeOwned>(&mut self) -> Result<T> {
        let mut header = [0; 2];
        self.0
            .read_exact(&mut header)
            .map_err(|_| "local peer stopped")?;
        let len = u16::from_le_bytes(header) as usize;
        if len == 0 || len > MAX_BATCH {
            return Err("invalid local batch length");
        }
        let mut incoming = vec![0; len];
        self.0
            .read_exact(&mut incoming)
            .map_err(|_| "incomplete local batch")?;
        bincode::DefaultOptions::new()
            .with_limit(MAX_BATCH as u64)
            .reject_trailing_bytes()
            .deserialize(&incoming)
            .map_err(|_| "invalid local batch")
    }

    pub fn round(&mut self, host: bool, current: [u32; 4]) -> Result<[u32; 4]> {
        let selected = host.then_some(current);
        let remote = self.exchange(&selected)?;
        let Some(seed) = selected.xor(remote) else {
            return Err("wrong round authority");
        };
        if !valid_seed(seed) || self.exchange(&seed)? != seed {
            return Err("round seeds differ");
        }
        Ok(seed)
    }
}

pub(crate) fn valid_seed(seed: [u32; 4]) -> bool {
    [seed[0], seed[2]]
        .into_iter()
        .all(|v| (1..0x7fff_ffff).contains(&v))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Batch {
    frame: usize,
    ready: bool,
    confirmed: usize,
    depth: usize,
    outgoing: Vec<Packet>,
    worlds: Vec<[u8; 32]>,
}

pub(crate) struct Pair {
    script: Script,
    wire: Wire,
    seat: usize,
    peer: Rollback<Timeline, usize>,
    link: Rc<RefCell<Link>>,
    pub delay: usize,
    remote_confirmed: usize,
    remote_depth: usize,
    pub matched: usize,
    hashes: [Vec<[u8; 32]>; 2],
}

impl Pair {
    pub fn start(mut wire: Wire, seat: usize, initial: [u8; 32], script: Script) -> Result<Self> {
        if wire.exchange(&initial)? != initial {
            return Err("different initial native worlds or rules");
        }
        let delay = recommended_delay(Duration::from_millis(BASE_RTT_MS));
        let link = Rc::new(RefCell::new(Link::default()));
        let local = if seat == 0 { Seat::Host } else { Seat::Guest };
        let peer = Rollback::start(
            Timeline::default(),
            local,
            1 - seat,
            delay,
            Socket(seat, link.clone()),
        )
        .map_err(|_| "failed to start paired rollback")?;
        let mut session = Self {
            script,
            wire,
            seat,
            peer,
            link,
            delay: delay.into(),
            remote_confirmed: 0,
            remote_depth: 0,
            matched: 0,
            hashes: Default::default(),
        };
        for _ in 0..32 {
            let ready = session
                .peer
                .poll_synchronization()
                .map_err(|_| "paired synchronization failed")?;
            session.send(ready, 0, Vec::new())?;
            if session.receive(0)? && ready {
                session.link.borrow_mut().latency = LATENCY;
                session.link.borrow_mut().stats = Stats::default();
                return Ok(session);
            }
        }
        Err("paired synchronization timed out")
    }

    fn send(&mut self, ready: bool, depth: usize, worlds: Vec<[u8; 32]>) -> Result<()> {
        let mut link = self.link.borrow_mut();
        if link.failed {
            return Err("invalid paired packet");
        }
        self.wire.send(&Batch {
            frame: link.clock,
            ready,
            depth,
            confirmed: self.peer.game().confirmed,
            outgoing: std::mem::take(&mut link.inbox[1 - self.seat]),
            worlds,
        })
    }

    fn receive(&mut self, frame: usize) -> Result<bool> {
        let mut link = self.link.borrow_mut();
        let mut other: Batch = self.wire.receive()?;
        let remote = 1 - self.seat;
        if other.frame != frame
            || (link.latency != 0 && !other.ready)
            || other.depth > 8
            || other.depth > frame
            || other.confirmed < self.remote_confirmed
            || other.confirmed > frame + 1
            || other.worlds.len() + self.hashes[remote].len() != other.confirmed.min(frame)
            || other
                .outgoing
                .iter()
                .any(|p| p.sent != frame || Some(p.due) != delivery(remote, frame, link.latency))
        {
            return Err("wrong paired packet clock or world count");
        }
        self.remote_confirmed = other.confirmed;
        self.remote_depth = other.depth;
        self.hashes[remote].append(&mut other.worlds);
        link.inbox[self.seat].append(&mut other.outgoing);
        Ok(other.ready)
    }

    pub fn advance(&mut self) -> Result<Plan> {
        let frame = self.link.borrow().clock;
        if frame >= self.script.ticks() + TAIL {
            return Err("paired input limit exceeded");
        }
        if let Some(due) = frame.checked_sub(PIPELINE) {
            self.receive(due)?;
        }
        let previous = self.peer.game().confirmed;
        let tick = self
            .peer
            .tick(from_native(self.script.controls(frame)[self.seat]))
            .map_err(|_| "paired session failed")?;
        let Tick::Advanced {
            frame: next,
            rewound,
            ..
        } = tick
        else {
            return Err("paired prediction window exhausted");
        };
        if next as usize != frame + 1 {
            return Err("nonconsecutive paired session");
        }
        let depth = usize::from(rewound);
        let game = self.peer.game();
        let mut depths = [depth; 2];
        let mut confirmed = [game.confirmed; 2];
        depths[1 - self.seat] = self.remote_depth;
        confirmed[1 - self.seat] = self.remote_confirmed;
        for i in previous..game.confirmed {
            if game.words[i] != self.script.expected(i, self.delay) {
                return Err("paired confirmation differs from script");
            }
        }
        Ok(Plan {
            frame,
            depths,
            confirmed,
            redo: game.words[frame - depth..frame].to_vec(),
            next: game.words[frame],
        })
    }

    pub fn stats(&self) -> Stats {
        self.link.borrow().stats
    }

    // Counts differ in the two directions. Retain the faster seat's
    // fingerprints until that prefix is final and playable on both sides.
    pub fn compare(&mut self, plan: &Plan, fresh: impl Iterator<Item = [u8; 32]>) -> Result<()> {
        let worlds: Vec<_> = fresh.collect();
        if plan.frame != self.link.borrow().clock
            || self.hashes[self.seat].len() + worlds.len()
                != self.peer.game().confirmed.min(plan.frame)
        {
            return Err("missing paired confirmation");
        }
        self.hashes[self.seat].extend_from_slice(&worlds);
        self.send(true, plan.redo.len(), worlds)?;
        self.link.borrow_mut().clock += 1;
        self.check_worlds()
    }

    fn check_worlds(&mut self) -> Result<()> {
        while self.matched < self.hashes[0].len().min(self.hashes[1].len()) {
            if self.hashes[0][self.matched] != self.hashes[1][self.matched] {
                return Err("paired native world diverged");
            }
            self.matched += 1;
        }
        Ok(())
    }

    pub fn finish(&mut self) -> Result<[usize; 2]> {
        let end = self.link.borrow().clock;
        if end != self.script.ticks() + TAIL {
            return Err("incomplete paired session");
        }
        for frame in end - PIPELINE..end {
            self.receive(frame)?;
        }
        self.check_worlds()?;
        let mut counts = [self.remote_confirmed; 2];
        counts[self.seat] = self.peer.game().confirmed;
        if self.matched != counts[0].min(counts[1]) || self.wire.exchange(&counts)? != counts {
            return Err("missing paired worlds");
        }
        Ok(counts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(listener: Option<TcpListener>, port: u16, corrupt: bool) -> Result<(usize, Stats)> {
        let id = usize::from(listener.is_none());
        let mut wire = Wire::connect(listener, port, 123)?;
        let seed = wire.round(id == 0, [5 + id as u32; 4])?;
        assert_eq!(seed, [5; 4]);
        let mut pair = Pair::start(wire, id, [7; 32], Script::Long)?;
        assert_eq!(pair.delay, 1);
        let mut count = 0;
        for n in 0..Script::Long.ticks() + TAIL {
            let plan = pair.advance()?;
            let end = plan.confirmed[id].min(n);
            assert_eq!(plan.next[id], on_time(n, 1, Script::Long).next[id]);
            pair.compare(
                &plan,
                (count..end).map(|i| {
                    let change = u8::from(corrupt && id == 1 && i == 42);
                    [(i as u8).wrapping_add(change); 32]
                }),
            )?;
            count = end;
        }
        let counts = pair.finish()?;
        assert_eq!(counts[0].min(counts[1]), pair.matched);
        Ok((pair.matched, pair.stats()))
    }

    #[test]
    fn session_and_initial_world_must_match_before_play() {
        for mismatch in [true, false] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let start = move |listener: Option<TcpListener>, token, world| {
                let seat = usize::from(listener.is_none());
                let wire = Wire::connect(listener, port, token)?;
                Pair::start(wire, seat, [world; 32], Script::Short).map(|_| ())
            };
            let host = std::thread::spawn(move || start(Some(listener), 123, 1));
            let guest = start(None, if mismatch { 456 } else { 123 }, 2);
            let host = host.join().unwrap();
            if mismatch {
                assert_eq!(host, Err("wrong local session"));
                assert!(guest.is_err());
            } else {
                assert_eq!(host, Err("different initial native worlds or rules"));
                assert_eq!(host, guest);
            }
        }
    }

    #[test]
    fn two_sockets_match_every_confirmation_and_catch_one_bad_frame() {
        for corrupt in [false, true] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let host = std::thread::spawn(move || play(Some(listener), port, corrupt));
            let guest = play(None, port, corrupt);
            let results = [host.join().unwrap(), guest];
            if corrupt {
                assert!(
                    results
                        .iter()
                        .any(|r| matches!(r, Err("paired native world diverged")))
                );
            }
            for result in results {
                if corrupt {
                    assert!(result.is_err());
                } else {
                    let (frames, stats) = result.unwrap();
                    assert!(
                        frames > Script::Long.ticks()
                            && stats.received > Script::Long.ticks()
                            && stats.dropped > 0
                            && stats.reordered > 0
                    );
                }
            }
        }
    }
}
