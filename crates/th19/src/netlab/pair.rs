//! A local, clocked lab cable. Each process runs one GGRS seat. TCP
//! keeps both virtual clocks together, while GGRS sees only the delayed,
//! lossy packets. Never use a remote process's state as a checkpoint.
use super::*;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::Instant;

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
        let expected = (1u32, !host, token);
        if wire.exchange(&(1u32, host, token))? != expected {
            return Err("wrong local session");
        }
        Ok(wire)
    }

    fn exchange<T: Serialize + serde::de::DeserializeOwned>(&mut self, value: &T) -> Result<T> {
        let codec = || {
            bincode::DefaultOptions::new()
                .with_limit(MAX_BATCH as u64)
                .reject_trailing_bytes()
        };
        let bytes = codec()
            .serialize(value)
            .map_err(|_| "oversized local batch")?;
        let mut header = [0; 2];
        self.0
            .write_all(&(bytes.len() as u16).to_le_bytes())
            .and_then(|_| self.0.write_all(&bytes))
            .and_then(|_| self.0.read_exact(&mut header))
            .map_err(|_| "local peer stopped")?;
        let len = u16::from_le_bytes(header) as usize;
        if len == 0 || len > MAX_BATCH {
            return Err("invalid local batch length");
        }
        let mut incoming = vec![0; len];
        self.0
            .read_exact(&mut incoming)
            .map_err(|_| "incomplete local batch")?;
        codec()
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
}

pub(crate) struct Pair {
    wire: Wire,
    seat: usize,
    peer: Rollback<Timeline, usize>,
    link: Rc<RefCell<Link>>,
    pub delay: usize,
    pub verified: usize,
    pub matched: usize,
    hashes: Vec<[u8; 32]>,
}

impl Pair {
    pub fn start(mut wire: Wire, seat: usize, initial: [u8; 32]) -> Result<Self> {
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
            wire,
            seat,
            peer,
            link,
            delay: delay.into(),
            verified: 0,
            matched: 0,
            hashes: Vec::new(),
        };
        for _ in 0..32 {
            let ready = session
                .peer
                .poll_synchronization()
                .map_err(|_| "paired synchronization failed")?;
            let remote = session.batch(ready, 0)?;
            if ready && remote.ready {
                session.link.borrow_mut().latency = (BASE_RTT_MS * 60).div_ceil(2000) as usize;
                session.link.borrow_mut().stats = Stats::default();
                return Ok(session);
            }
        }
        Err("paired synchronization timed out")
    }

    fn batch(&mut self, ready: bool, depth: usize) -> Result<Batch> {
        let mut link = self.link.borrow_mut();
        let frame = link.clock;
        let out = Batch {
            frame,
            ready,
            depth,
            confirmed: self.peer.game().confirmed,
            outgoing: std::mem::take(&mut link.inbox[1 - self.seat]),
        };
        let mut other = self.wire.exchange(&out)?;
        if link.failed
            || other.frame != frame
            || other.depth > 8
            || other.depth > frame
            || other.confirmed > frame + 1
            || other.outgoing.iter().any(|p| {
                p.sent != frame || Some(p.due) != delivery(1 - self.seat, frame, link.latency)
            })
        {
            return Err("wrong paired packet clock");
        }
        link.inbox[self.seat].append(&mut other.outgoing);
        Ok(other)
    }

    pub fn advance(&mut self) -> Result<Plan> {
        let frame = self.link.borrow().clock;
        let tick = self
            .peer
            .tick(from_native(controls(frame)[self.seat]))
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
        let remote = self.batch(true, depth)?;
        self.link.borrow_mut().clock += 1;
        let game = self.peer.game();
        let mut depths = [depth; 2];
        let mut confirmed = [game.confirmed; 2];
        depths[1 - self.seat] = remote.depth;
        confirmed[1 - self.seat] = remote.confirmed;
        for i in self.verified..game.confirmed {
            if game.words[i] != i.checked_sub(self.delay).map(controls).unwrap_or_default() {
                return Err("paired confirmation differs from script");
            }
        }
        self.verified = confirmed[0].min(confirmed[1]);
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
    pub fn compare(&mut self, frame: usize, fresh: impl Iterator<Item = [u8; 32]>) -> Result<()> {
        self.hashes.extend(fresh);
        let through = self.verified.min(frame);
        if through < self.matched
            || through > self.hashes.len()
            || self.hashes.len() > GAME_TICKS + 18
        {
            return Err("missing paired confirmation");
        }
        if through > self.matched {
            let batch = (self.matched, self.hashes[self.matched..through].to_vec());
            let remote = self.wire.exchange(&batch)?;
            if remote != batch {
                return Err("paired native world diverged");
            }
            self.matched = through;
        }
        Ok(())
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
        let mut pair = Pair::start(wire, id, [7; 32])?;
        assert_eq!(pair.delay, 1);
        let mut count = 0;
        for n in 0..GAME_TICKS + 18 {
            let plan = pair.advance()?;
            let end = plan.confirmed[id].min(n);
            assert_eq!(plan.next[id], on_time(n, 1).next[id]);
            pair.compare(
                n,
                (count..end).map(|i| {
                    let change = u8::from(corrupt && id == 1 && i == 42);
                    [(i as u8).wrapping_add(change); 32]
                }),
            )?;
            count = end;
        }
        assert_eq!(pair.verified, pair.matched);
        Ok((pair.matched, pair.stats()))
    }

    #[test]
    fn two_sockets_match_every_confirmation_and_catch_one_bad_frame() {
        for corrupt in [false, true] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let host = std::thread::spawn(move || play(Some(listener), port, corrupt));
            let guest = play(None, port, corrupt);
            for result in [host.join().unwrap(), guest] {
                if corrupt {
                    assert_eq!(result.unwrap_err(), "paired native world diverged");
                } else {
                    let (frames, stats) = result.unwrap();
                    assert!(
                        frames > GAME_TICKS
                            && stats.received > GAME_TICKS
                            && stats.dropped > 0
                            && stats.reordered > 0
                    );
                }
            }
        }
    }
}
