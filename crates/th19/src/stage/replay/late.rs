//! A simulated late remote input. The real dispatcher plays (and draws)
//! neutral P2 until delivery. Only the corrected timeline is resumed.
use super::*;

#[derive(Clone, Copy)]
struct Packet {
    start: Round,
    depth: usize,
    draws: u32,
    remote: u32,
}

#[derive(Default)]
pub(super) struct Delivery {
    pending: Option<Packet>,
    committed: Option<Round>,
    completed: usize,
}

impl Delivery {
    pub(super) fn cancel(&mut self, reason: &'static str) {
        if let Some(packet) = self.pending.take() {
            report(json!({"event":"late_cancel","from":packet.start.frame,"reason":reason}));
        }
    }

    // Schedule before the first predicted update. Do not pick a packet
    // after seeing which inputs or enemies occurred in the window.
    pub(super) fn due(
        &mut self,
        now: Round,
        retained: usize,
        depth: usize,
        ready: bool,
        draws: u32,
    ) -> Result<bool> {
        if let Some(packet) = self.pending {
            let elapsed = now
                .frame
                .checked_sub(packet.start.frame)
                .ok_or("late frame reversal")? as usize;
            if now.address != packet.start.address
                || elapsed > packet.depth
                || depth != packet.depth
                || retained <= elapsed
                || now.inputs[1] != 0
            {
                return Err("interrupted neutral prediction");
            }
            if elapsed < depth {
                return Ok(false);
            }
            if !ready || draws == packet.draws {
                return Err("prediction was not displayed");
            }
            return Ok(true);
        }
        if ready && now.inputs[1] == 0 {
            let remote = if self.completed.is_multiple_of(2) {
                0x41
            } else {
                0x81
            };
            self.pending = Some(Packet {
                start: now,
                depth,
                draws,
                remote,
            });
            report(json!({"event":"late_queued","from":now.frame,"depth":depth,"remote":remote}));
        }
        Ok(false)
    }

    pub(super) fn check_live(
        &mut self,
        memory: &impl GameMemory,
        base: usize,
        now: Option<Round>,
    ) -> Result<()> {
        let Some(last) = self.committed.take() else {
            return Ok(());
        };
        let now = now.ok_or("left round after late input")?;
        if now.address != last.address
            || last.frame.checked_add(1) != Some(now.frame)
            || word(memory, base + layout::P2_PREVIOUS) != Some(last.inputs[1])
            || now.inputs[1] != 0
        {
            return Err("live input did not continue from correction");
        }
        report(
            json!({"event":"late_continued","frame":now.frame,"previous":last.inputs[1],
            "inputs":now.inputs,"x":positions(memory,base)?}),
        );
        Ok(())
    }
}

fn positions(memory: &impl GameMemory, base: usize) -> Result<[i32; 2]> {
    let read = |rva| {
        let player = word(memory, base + rva)? as usize;
        word(memory, player.checked_add(0x698)?).map(|x| x as i32)
    };
    Ok([
        read(layout::P1_ROOT).ok_or("missing P1")?,
        read(layout::P2_ROOT).ok_or("missing P2")?,
    ])
}

// Copy only the objects whose lifetimes can change. The multi-megabyte
// bullet and animation pools are checked at the end of each pass.
fn roster(
    memory: &impl GameMemory,
    base: usize,
    round: Round,
    first: &Stage,
    live: &Allocations,
    buffer: &mut Vec<u8>,
    effects: &[usize],
) -> Result<Stage> {
    let mut out = Stage::empty(round);
    buffer.resize(buffer.len().max(ENEMY_LEN), 0);
    for (&addr, r) in &first.regions {
        let Kind::Manager(side, priority @ (34 | 35)) = r.kind else {
            continue;
        };
        let data = &mut buffer[..r.len];
        if live.size(addr) != Some(r.len) || !memory.read(addr, data) {
            return Err("missing corrected manager");
        }
        out.insert(Some(first), addr, r.kind, data)?;
        if priority == 34 {
            capture_world(&mut out, Some(first), memory, live, addr, buffer)?;
        } else {
            if word(memory, base + ROOT + side * STRIDE + 8) != Some(addr as u32) {
                return Err("corrected enemy manager replaced");
            }
            capture_enemies(
                &mut out, Some(first), memory, base, side, addr, buffer,
                &mut |_, _, _, _| Ok(false),
            )?;
        }
    }
    ecl::capture(&mut out, Some(first), memory, live)?;
    for &ptr in effects {
        let bytes = &mut buffer[..0x108];
        if !live.is_array(ptr) || live.size(ptr) != Some(bytes.len()) || !memory.read(ptr, bytes) {
            return Err("invalid corrected type 5 effect");
        }
        out.insert(Some(first), ptr, Kind::SpriteEffect(5, 0x108), bytes)?;
    }
    Ok(out)
}

#[derive(Default)]
struct Correction {
    tick_us: u64,
    stage_us: u64,
    retain: bool,
    frames: VecDeque<Stage>,
    births: Vec<Vec<u64>>,
    traces: Vec<TickTrace>,
    combat: Vec<Combat>,
    restored_bytes: usize,
    generation: u64,
}

pub(super) enum Inputs<'a> {
    Pulse(&'a [Combat]),
    Link { words: &'a [[u32; 2]], audit: bool },
}

impl Run {
    fn late_pass(
        &self,
        memory: &impl GameMemory,
        base: usize,
        registry: &Mutex<Allocations>,
        inputs: &[[u32; 2]],
        buffer: &mut Vec<u8>,
        branch: &mut Correction,
    ) -> Result<(Round, u64, u64)> {
        let first = self.history.checkpoint(inputs.len())?;
        let mut poll = capture(first, base, first.round, self.tasks[1].owner)
            .and_then(|s| s.poll())
            .ok_or("missing late poll")?;
        let live = registry.lock().map_err(|_| "registry unavailable")?;
        if live.sequence() != branch.generation || schedule(memory, base, &live)? != self.tasks {
            return Err("late restore lost owners");
        }
        let recording = branch.frames.is_empty();
        let present = self.history.checkpoint(0)?;
        let started = Instant::now();
        // SAFETY: Preflight verified the full window, including all retained
        // storage. No game task can run concurrently with this dispatch.
        unsafe {
            if recording {
                branch.restored_bytes = install(first, present);
            } else {
                // The independently corrected image can have changed
                // even pages the two original checkpoints shared.
                restore_current(memory, first, buffer)?;
            }
        }
        let restore_us = started.elapsed().as_micros() as u64;
        if recording {
            if branch.retain {
                branch.frames.push_back(first.clone());
            } else {
                let effects = first
                    .regions
                    .iter()
                    .filter_map(|(&addr, r)| {
                        (r.kind == Kind::SpriteEffect(5, 0x108)).then_some(addr)
                    })
                    .collect::<Vec<_>>();
                branch.frames.push_back(roster(
                    first,
                    base,
                    first.round,
                    first,
                    &live,
                    buffer,
                    &effects,
                )?);
            }
            branch.combat.push(Combat::read(first, base)?);
            spawns::start_fresh(branch.generation, branch.retain)?;
        }
        if !verify_pages(
            memory,
            first,
            recording.then_some(present),
            buffer,
            PoolCheck::Compare(&live, self.tasks[0].owner),
        ) {
            return Err("late restore mismatch");
        }
        if branch.retain && recording {
            rebase_pools(first, &live, self.tasks[0].owner, inputs.len())?;
        }
        // The repeat does not capture. Its writes accumulate against the
        // final recording, which is the next live capture's predecessor.
        drop(live);
        let started = Instant::now();
        for (index, &words) in inputs.iter().enumerate() {
            let predicted = self.history.frames[index + 1].round;
            let before = &branch.frames[index];
            poll.advance(words);
            {
                let live = registry.lock().map_err(|_| "registry unavailable")?;
                retire::begin(before, &live)?;
            }
            // A network correction can rewind detached constructor slots
            // from earlier corrections. Only the repeat requires their
            // exact allocation order.
            let births: &[u64] = if recording {
                &[]
            } else {
                &branch.births[index]
            };
            let tick = Instant::now();
            let trace = self.tick(base, registry, &poll, births, branch.generation)?;
            if trace.held {
                poll = poll.device_only();
            }
            branch.tick_us += tick.elapsed().as_micros() as u64;
            let current = Round::human_versus(memory, base).ok_or("late input crossed round")?;
            if current.address != first.round.address
                || before.frame().checked_add(u32::from(!trace.held)) != Some(current.frame)
                || (!branch.retain && current.frame != predicted.frame)
                || current.inputs != words
            {
                return Err("incorrect frame or late input");
            }
            let live = registry.lock().map_err(|_| "registry unavailable")?;
            let combat = Combat::read(memory, base)?;
            if recording {
                branch.combat.push(combat);
                let capture = Instant::now();
                let after = if branch.retain {
                    // A later packet can invalidate any tick after the last
                    // confirmation, including a tick in this very replay.
                    read_stage(
                        memory,
                        base,
                        current,
                        Some(before),
                        &self.tasks,
                        &live,
                        buffer,
                    )?
                } else {
                    roster(memory, base, current, first, &live, buffer, &trace.effects)?
                };
                branch.stage_us += capture.elapsed().as_micros() as u64;
                let events =
                    spawns::transition(before, &after, branch.generation, &live, Mode::Late)?;
                retire::finish(before, &after, &live)?;
                branch.generation = live.sequence();
                branch.traces.push(trace);
                branch.births.push(events);
                branch.frames.push_back(after);
            } else {
                if combat != branch.combat[index + 1] {
                    return Err("late hit or life history diverged");
                }
                let original = &branch.traces[index];
                if trace.held != original.held
                    || trace.rng != original.rng
                    || trace.rotations != original.rotations
                    || trace.effects != original.effects
                {
                    report(json!({"event":"late_trace_mismatch","frame":current.frame,
                        "rng":trace.rng,"expected":original.rng,"rotations":trace.rotations,"expected_rotations":original.rotations}));
                    return Err("late RNG, angle or effect trace diverged");
                }
                let after = &branch.frames[index + 1];
                retire::finish(before, after, &live)?;
                if !verify_pages(
                    memory,
                    after,
                    None,
                    buffer,
                    PoolCheck::Compare(&live, self.tasks[0].owner),
                ) {
                    return Err("corrected checkpoint diverged during repeat");
                }
            }
        }
        if recording {
            spawns::finish_fresh(branch.generation)?;
        }
        let update_us = started.elapsed().as_micros() as u64;
        let now = Round::human_versus(memory, base).ok_or("lost corrected round")?;
        if capture(memory, base, now, self.tasks[1].owner).and_then(|c| c.poll()) != Some(poll) {
            return Err("incorrect late input timers");
        }
        Ok((now, restore_us, update_us))
    }

    pub(super) fn deliver(
        &mut self,
        memory: &impl GameMemory,
        base: usize,
        registry: &Mutex<Allocations>,
        capture_start: Instant,
        source: Inputs<'_>,
    ) -> Result<()> {
        let mut buffer = std::mem::take(&mut self.history.scratch);
        let present = self.history.checkpoint(0)?;
        let predicted_x = positions(present, base)?;
        let draws = crate::native::draw_count();
        let predicted: Vec<_> = self
            .history
            .frames
            .iter()
            .skip(1)
            .map(|s| s.round.inputs)
            .collect();
        let pulse;
        let (inputs, check, repeat) = match source {
            Inputs::Link { words, audit } => (words, None, audit),
            Inputs::Pulse(combat) => {
                let packet = self.late.pending.take().ok_or("missing late packet")?;
                if packet.start != self.history.checkpoint(packet.depth)?.round
                    || predicted.len() != packet.depth
                    || self.history.frames.iter().any(|s| s.round.inputs[1] != 0)
                {
                    return Err("wrong late input window");
                }
                report(
                    json!({"event":"late_arrived","from":packet.start.frame,"frame":present.frame(),
                    "combat":combat,"draws":draws.wrapping_sub(packet.draws),"predicted":predicted,"x":predicted_x}),
                );
                pulse = predicted
                    .iter()
                    .map(|w| [w[0], packet.remote])
                    .collect::<Vec<_>>();
                (pulse.as_slice(), Some((packet, combat)), true)
            }
        };
        if inputs.is_empty() || inputs.len() != predicted.len() {
            return Err("wrong correction width");
        }
        let mut branch = Correction {
            generation: self.generation,
            retain: check.is_none(),
            ..Default::default()
        };
        let (corrected, restore_us, update_us) =
            self.late_pass(memory, base, registry, inputs, &mut buffer, &mut branch)?;
        let first_pass_us = capture_start.elapsed().as_micros() as u64;
        let tick_us = branch.tick_us;
        let corrected_x = positions(memory, base)?;
        if let Some((packet, predicted_combat)) = check {
            // Hit stun and respawn can override P2 movement even when the
            // input timers correctly advance. Verify those transitions on
            // every tick in the repeat, including any changed life counts.
            let mobile = predicted_combat
                .iter()
                .chain(&branch.combat)
                .all(|c| c.state[1] == 1);
            let moved = if packet.remote == 0x41 {
                corrected_x[1] < predicted_x[1]
            } else {
                corrected_x[1] > predicted_x[1]
            };
            if corrected_x[0] != predicted_x[0] || (mobile && !moved) {
                return Err("late remote movement missing or local position changed");
            }
        }
        // Audit by repeating the correction from scratch. The first pass
        // supplies fresh allocation slots and comparisons, never simulated state.
        let live = registry.lock().map_err(|_| "registry unavailable")?;
        // The network path already owns the final checkpoint. Only the
        // independent repeat needs an image across a mutable branch borrow.
        use std::borrow::Cow;
        let audit = if branch.retain {
            Cow::Borrowed(branch.frames.back().ok_or("missing corrected stage")?)
        } else {
            Cow::Owned(read_stage(
                memory,
                base,
                corrected,
                Some(present),
                &self.tasks,
                &live,
                &mut buffer,
            )?)
        };
        let (audit_update, audit_bytes) = (audit.update, audit.bytes);
        if !present.same_roots(&audit) || live.sequence() != branch.generation {
            let lost = |a: &Stage, b: &Stage| {
                a.regions
                    .iter()
                    .filter(|(addr, r)| {
                        r.kind.retained_len().is_none() && !b.regions.contains_key(*addr)
                    })
                    .map(|(_, r)| format!("{:?}", r.kind))
                    .collect::<Vec<_>>()
            };
            report(json!({"event":"late_owners","frame":corrected.frame,
                "added":lost(&audit,present),"lost":lost(present,&audit),
                "generation":live.sequence(),"expected":branch.generation}));
            return Err("late correction changed stage ownership");
        }
        // Compare persistent owner links, excluding the lists whose
        // membership is verified independently on the corrected branch.
        let manager = self.tasks[0].owner;
        animations::validate(&live.reader(manager, animations::LEN)?, manager, &audit)?;
        check_links(memory, present, true, true)?;
        drop(live);
        let validated_us = capture_start.elapsed().as_micros() as u64;
        // Only the explicit single-pass network benchmark can omit
        // the independent repeat. All adoption guards still run.
        if repeat {
            let audit = audit.into_owned();
            let (repeated, _, _) =
                self.late_pass(memory, base, registry, inputs, &mut buffer, &mut branch)?;
            let (diff, draw, visibility) = differences(memory, &audit, &mut buffer)?;
            if corrected != repeated || !diff.is_empty() || draw != 0 || visibility != 0 {
                report(
                    json!({"event":"late_mismatch","differences":diff,"draw":draw,"visibility":visibility}),
                );
                return Err("late correction was not repeatable");
            }
        }
        let live = registry.lock().map_err(|_| "registry unavailable")?;
        if live.sequence() != branch.generation
            || schedule(memory, base, &live)? != self.tasks
            || crate::native::draw_count() != draws
        {
            return Err("late correction changed schedule or drew during replay");
        }
        let discarded = retire::adopt(&self.history.frames, &branch.frames, &live)?;
        drop(live);
        if branch.retain {
            // Replace the whole speculative suffix. Retirements needed by
            // the new suffix must survive into the next live dispatch.
            for expired in std::mem::replace(&mut self.history.frames, branch.frames) {
                pages::discard(expired);
            }
            self.history.scratch = buffer;
            self.births = std::iter::once(Vec::new()).chain(branch.births).collect();
            let mut live = registry.lock().map_err(|_| "registry unavailable")?;
            let expired = retire::collect(&mut live, Some(&self.history.frames))?;
            self.generation = live.sequence();
            retire::start(&self.history.frames, &live)?;
            retire::resume(&self.history.frames, &live)?;
            // SAFETY: Only storage absent from all new checkpoints and
            // already destroyed by the game can be returned here.
            unsafe { crate::native::release_retired(expired) };
            drop(live);
            let (recycled, reserved_bytes) = spawns::storage_stats();
            report(
                json!({"event":"network_corrected","recycled":recycled,"reserved_bytes":reserved_bytes,"frame":audit_update,"native_frame":corrected.frame,
                "predicted":predicted,"applied":inputs,"discarded":discarded,
                "combat":branch.combat,"checkpoint_bytes":audit_bytes,
                "matched_bytes":if repeat { audit_bytes } else { 0 },
                "tick_us":tick_us,"stage_us":branch.stage_us,"validated_us":validated_us,
                "restore_us":restore_us,"update_us":update_us,"capture_through_replay_us":first_pass_us,
                "predicted_x":predicted_x,"x":corrected_x}),
            );
            return Ok(());
        }
        self.progress.arm(corrected, draws)?;
        self.late.completed += 1;
        self.late.committed = Some(corrected);
        let mut births = [0; 4];
        let mut releases = [0; 4];
        let changed = |a: &Stage, b: &Stage, counts: &mut [usize; 4]| {
            for (addr, r) in &a.regions {
                if b.regions.contains_key(addr) {
                    continue;
                }
                match r.kind {
                    Kind::Enemy(..) => counts[0] += 1,
                    Kind::Core("world_1" | "world_2" | "world_3") => counts[1] += 1,
                    Kind::Core("ecl_context") => counts[2] += 1,
                    Kind::SpriteEffect(5, 0x108) => counts[3] += 1,
                    _ => {}
                }
            }
        };
        for (a, b) in branch.frames.iter().zip(branch.frames.iter().skip(1)) {
            changed(b, a, &mut births);
            changed(a, b, &mut releases);
        }
        let original_births: Vec<_> = self.births.iter().skip(1).map(Vec::len).collect();
        let new_births: Vec<_> = branch.births.iter().map(Vec::len).collect();
        let original_enemies: Vec<_> = self.history.frames.iter().map(|s| s.enemies).collect();
        let corrected_enemies: Vec<_> = branch.frames.iter().map(|s| s.enemies).collect();
        let rng_changes: Vec<_> = branch.traces.iter().map(|t| t.rng.len()).collect();
        report(
            json!({"event":"late_committed","discarded":discarded,"predicted_allocations":original_births,
            "corrected_allocations":new_births,"rng_changes":rng_changes,
            "combat":branch.combat,"predicted_enemies":original_enemies,"corrected_enemies":corrected_enemies,"frame":corrected.frame,"depth":inputs.len(),
            "restored_bytes":branch.restored_bytes,"capture_through_replay_us":first_pass_us,
            "inputs":corrected.inputs,"x":corrected_x,"restore_us":restore_us,"update_us":update_us,
            "effect_births":births[3],"effect_releases":releases[3],
            "world_births":births[1],"world_releases":releases[1],"ecl_births":births[2],"ecl_releases":releases[2],
            "matched_bytes":audit_bytes,"spawns":births[0],"removals":releases[0]}),
        );
        // All inputs through the corrected frame are confirmed. Do not let
        // a subsequent correction select an obsolete prediction checkpoint.
        self.history.clear();
        self.history.scratch = buffer;
        self.births.clear();
        crate::native::discard_retired(registry);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(frame: u32) -> Round {
        Round {
            frame,
            address: 1,
            flags: layout::ROUND_ACTIVE,
            inputs: [1, 0],
        }
    }

    #[test]
    fn delivery_requires_consecutive_history_and_real_draws() {
        for depth in 4..=7 {
            let mut delivery = Delivery::default();
            assert_eq!(delivery.due(round(419), 1, depth, false, 0), Ok(false));
            assert!(delivery.pending.is_none());
            for i in 0..depth {
                assert_eq!(
                    delivery.due(round(420 + i as u32), i + 1, depth, true, 12),
                    Ok(false)
                );
            }
            let now = round(420 + depth as u32);
            assert!(delivery.due(now, depth + 1, depth, true, 12).is_err());
            assert!(delivery.due(now, depth, depth, true, 13).is_err());
            assert!(
                delivery
                    .due(Round { address: 2, ..now }, depth + 1, depth, true, 13)
                    .is_err()
            );
            assert!(
                delivery
                    .due(
                        Round {
                            inputs: [1, 1],
                            ..now
                        },
                        depth + 1,
                        depth,
                        true,
                        13
                    )
                    .is_err()
            );
            assert_eq!(delivery.due(now, depth + 1, depth, true, 13), Ok(true));
            assert_eq!(delivery.pending.unwrap().remote, 0x41);
            delivery.cancel("test");
            assert!(delivery.pending.is_none());
        }
    }

    #[test]
    fn next_dispatch_must_inherit_the_actual_corrected_word() {
        let committed = Round {
            inputs: [1, 0x81],
            ..round(425)
        };
        let mut memory = Stage::empty(round(426));
        for offset in [layout::P1_ROOT, layout::P2_ROOT] {
            memory
                .insert(None, offset, Kind::Core("root"), &0x10000u32.to_le_bytes())
                .unwrap();
        }
        memory
            .insert(None, 0x10698, Kind::Core("x"), &400u32.to_le_bytes())
            .unwrap();
        let verify = |stage: &Stage, now| {
            let mut delivery = Delivery {
                committed: Some(committed),
                ..Default::default()
            };
            delivery.check_live(stage, 0, Some(now))
        };
        assert!(verify(&memory, round(426)).is_err());
        memory
            .insert(
                None,
                layout::P2_PREVIOUS,
                Kind::Core("old"),
                &0x81u32.to_le_bytes(),
            )
            .unwrap();
        assert!(verify(&memory, round(427)).is_err());
        assert_eq!(verify(&memory, round(426)), Ok(()));
    }
}
