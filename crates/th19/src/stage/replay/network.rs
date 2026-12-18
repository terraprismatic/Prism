//! Local-only GGRS bridge for the bounded Steam replay lab. The selected
//! seat drives TH19. Its opponent is an input peer, not a second game.
use super::*;
use crate::input::InputBlock;
use crate::netlab::{BASE_RTT_MS, GAME_TICKS, Match};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Settings {
    pub seat: usize,
    pub audit: bool,
}

struct Pending {
    prior: Poll,
    words: [u32; 2],
}
thread_local! {
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
}

pub(crate) fn after_poll(base: usize) {
    let Some(pending) = PENDING.take() else {
        return;
    };
    for (id, (input, previous)) in [
        (layout::P1_INPUT, layout::P1_PREVIOUS),
        (layout::P2_INPUT, layout::P2_PREVIOUS),
    ]
    .into_iter()
    .enumerate()
    {
        let prior = &pending.prior.current[id];
        let mut bytes = [0; layout::INPUT_BLOCK_LEN];
        let memory = &crate::native::LocalMemory;
        if !prior.enabled()
            || !memory.read(base + previous, &mut bytes)
            || InputBlock::decode(&bytes).as_ref() != Some(prior)
            || word(memory, base + input) != Some(0)
        {
            end(Err(
                "device input changed or manual control during network test",
            ));
        }
        let next = prior.device_poll(pending.words[id]);
        // SAFETY: During the verified poll only these two fixed device
        // blocks are substituted. The normal gameplay task runs next.
        unsafe {
            std::ptr::copy_nonoverlapping(
                next.words().as_ptr(),
                (base + input) as *mut u32,
                next.words().len(),
            );
        }
    }
}

pub(super) struct Session {
    peers: Match,
    start: Round,
    draws: u32,
    poll: Poll,
    ticks: usize,
    began: Instant,
    last: Instant,
}

impl Run {
    pub(super) fn network_update(
        &mut self,
        memory: &impl GameMemory,
        base: usize,
        registry: &Mutex<Allocations>,
        settings: Settings,
        capture_start: Instant,
    ) -> Result<()> {
        let Settings { seat, audit } = settings;
        let present = self.history.checkpoint(0)?;
        let now = present.round;
        let draws = crate::native::draw_count();
        let current = capture(present, base, now, self.tasks[1].owner)
            .and_then(|s| s.poll())
            .ok_or("missing live inputs")?;
        if word(present, base + layout::GAME_SPEED) != Some(1.0f32.to_bits()) {
            return Err("unsupported game speed");
        }
        if self.network.is_none() {
            let peers = Match::new(BASE_RTT_MS)?;
            report(
                json!({"event":"network_start","frame":now.frame,"seat":seat,"base_rtt_ms":BASE_RTT_MS,
                "delay":peers.delay,"ticks":GAME_TICKS,"single_pass":!audit}),
            );
            self.network = Some(Session {
                peers,
                start: now,
                draws,
                poll: current.clone(),
                ticks: 0,
                began: capture_start,
                last: capture_start,
            });
        }
        let session = self.network.as_mut().ok_or("no network lab")?;
        if session.start.address != now.address
            || session.start.frame + session.ticks as u32 != now.frame
            || PENDING.with_borrow(Option::is_some)
            || session.poll != current
        {
            return Err("network input clocks or live handoff diverged");
        }
        // Include normal gameplay, display and frame pacing between
        // consecutive entries. The last interval ends at network_complete.
        let interval_us = capture_start.duration_since(session.last).as_micros() as u64;
        session.last = capture_start;
        if session.ticks >= GAME_TICKS + 18 {
            if session.peers.verified < GAME_TICKS + session.peers.delay || now.inputs != [0; 2] {
                return Err("network tail did not confirm");
            }
            report(
                json!({"event":"network_complete","frame":now.frame,"inputs":now.inputs,
                "verified":session.peers.verified,"stats":session.peers.stats(),"ticks":session.ticks,
                "draws":draws.wrapping_sub(session.draws),"interval_us":interval_us,"elapsed_us":capture_start.duration_since(session.began).as_micros() as u64}),
            );
            end(Ok(()));
        }
        let plan = session.peers.advance(seat)?;
        if plan.frame != session.ticks {
            return Err("wrong network tick");
        }
        session.ticks += 1;
        let depth = plan.redo.len();
        if depth > 0 {
            if depth > MAX_REWIND || depth >= self.history.frames.len() {
                return Err("network rewind exceeds retained checkpoints");
            }
            // Discard only the confirmed prefix preceding this correction.
            // GGRS never asks for a previously confirmed input again.
            while self.history.frames.len() > depth + 1 {
                pages::discard(self.history.frames.pop_front().unwrap());
                self.births.pop_front();
            }
            let mut live = registry.lock().map_err(|_| "registry unavailable")?;
            let expired = retire::collect(&mut live, Some(&self.history.frames))?;
            self.generation = live.sequence();
            // SAFETY: Only unlinked, destroyed objects outside the suffix.
            unsafe { crate::native::release_retired(expired) };
            let first = self.history.checkpoint(depth)?;
            let mut poll = capture(first, base, first.round, self.tasks[1].owner)
                .and_then(|s| s.poll())
                .ok_or("missing network checkpoint inputs")?;
            for (prior, words) in self.history.frames.iter().skip(1).zip(&plan.redo) {
                if prior.round.inputs[seat] != words[seat] {
                    return Err("correction changed local input");
                }
                poll.advance(prior.round.inputs);
                if capture(prior, base, prior.round, self.tasks[1].owner)
                    .and_then(|s| s.poll())
                    .as_ref()
                    != Some(&poll)
                {
                    return Err("network prediction input preflight failed");
                }
            }
            let present = self.history.frames.back().ok_or("missing prediction")?;
            if !verify_pages(
                memory,
                present,
                None,
                &mut self.history.scratch,
                PoolCheck::Preflight(&live, self.tasks[0].owner),
            ) {
                return Err("network prediction changed before rewind");
            }
            retire::start(&self.history.frames, &live)?;
            drop(live);
            self.deliver(
                memory,
                base,
                registry,
                capture_start,
                late::Inputs::Link {
                    words: &plan.redo,
                    audit,
                },
            )?;
        }
        let state = self.history.checkpoint(0)?;
        let prior = capture(state, base, state.round, self.tasks[1].owner)
            .and_then(|s| s.poll())
            .ok_or("missing adopted input state")?;
        let session = self.network.as_mut().ok_or("lost local session")?;
        session.poll = prior.clone();
        session.poll.advance(plan.next);
        PENDING.set(Some(Pending {
            prior,
            words: plan.next,
        }));
        report(
            json!({"event":"network_tick","frame":now.frame,"index":plan.frame,"confirmed":plan.confirmed,
            "depths":plan.depths,"next":plan.next,"live":now.inputs,"draws":draws.wrapping_sub(session.draws),
            "interval_us":interval_us,"total_us":capture_start.elapsed().as_micros() as u64}),
        );
        Ok(())
    }
}
