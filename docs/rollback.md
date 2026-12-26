# Diagnosing TH19 rollback

Start with the two original [private trial](private-trial.md) ZIPs. The first
confirmed difference and the event that stopped the game can have separate
causes. Record both, including the round.

## Offline triage

Run `python -B scripts/triage-versus.py HOST.zip GUEST.zip` (omit the guest
argument for a combined ZIP). Add `--json` for selections, seeds, depth
histograms, correction costs, nearby worlds and per-seat stop evidence.
Exit zero requires successful verification. A matching prefix excludes the
first bad world or delayed input; it does not establish a completed match.
Missing session metadata is unknown, not evidence of matching binaries.
Categories describe observations, not proof of root cause. In particular,
different initial RNG values do not identify the consumer.

Timing fields are independent sums divided by the number of applied ticks
in corrections logging that field. Do not add overlapping timers. Compare
only like workloads. Pacing uses positive poll intervals after the first poll.

## Native replay batches

```powershell
python -B scripts/replay-batch.py HOST.zip GUEST.zip --game target/phase1-clean-13922 --profiles arena arena128 --uncapped
```

Use a clean standalone v1.10c installation. Pass a combined ZIP twice.
The default runs `native` then `arena` (512 slots). `arena128` exercises
fallback. For source `384e6f4c86f094bc`, use `--profiles pressure-damage
pressure pressure128` for the damage arena alone and with each enemy capacity;
the runner adds `pressure-native` as the stressed control. Use `--repeat N`
for a repeated sweep or `--dry-run` to inspect the plan without launching.

One build serves the sequential runs. Each candidate must pass paired triage
and match its first control's finalized host worlds and round outcomes. Check
`target/replay-batch-*/report.json` for flags, archives and failure details.
A failing control invalidates comparisons. Pressure agreement alone does not
prove that a particular rewind path ran; check the damage trace separately.

`--uncapped` is opt-in for both batch and single `replay-trial.py` runs.
The developer adapter reuses the previous real timer sample as the next
frame deadline in the B5FE0 loop during recorded combat only. Menus, loading,
victory and bot-only rematches retain normal pacing. Other display loops
are unsupported: require `replay_uncapped` on both seats in recorded rounds.
The 75 ms simulated packet delay and prediction limits remain active. Faster
polls can change correction depth. Use paced runs for performance comparisons.

## Replay enemy storage offline

```powershell
python -B scripts/replay-enemy-arena.py PAIRED.zip --role host --capacities 128 384 489 512 --window 1 13910 13922
```

Use a completed instrumented `PRISM_STORAGE_TRACE=1` recording. The playable
trial does not log this tape. No game or network is needed. Separate processes
can analyze different seats or recordings concurrently. The script checks
observed enemy lifetimes with the coverage reader and reproduces the recorded
free list, including every fallback and generation rebind, before changing
capacity. Zero models native-only storage. `peak_unavailable` includes slots
withheld until reset. Detached generations remain in occupied or native counts.

The optional window shows ownership at logged polls (round, first and last
zero-based local index inclusive). Birth, release and rebind counts are
cumulative. Submitted masks are local, not the confirmed delayed input pair.
This holds event order fixed: it does not execute ECL, regenerate allocations
from changed inputs, restore object bytes or predict timing. Verify actual
changes with paired native replay before relying on them.

## Compare a match

From the repository root in PowerShell, substitute the shared ID and log folder.

```powershell
$id = '341ebd1121742dff'
python scripts/verify-versus.py "games/$id-logs-host.zip" "games/$id-logs-guest.zip" --pacing
```

1. Check the build IDs in both session files and the match IDs in the ZIPs.
   Host comes first. For a two-window test with both logs in one ZIP, pass
   that ZIP twice. If no ID was assigned, compare `attempt-*-session.txt`
   on both PCs. There is no gameplay replay yet.
2. Read the first error **above** the final verdict. The verifier checks
   menu history, picks, equipped classes, rules, seed and initial state
   before comparing each round. A setup difference makes later gameplay
   comparisons unreliable.
3. Find the first differing update in that round. Compare the previous
   matching state, the inputs applied on the differing update and the next
   few states. The verifier checks delayed P1/P2 inputs against each
   seat's submissions. If those differ, investigate input delivery or
   delay before studying enemies.
4. Read the end of each `*-match-*.jsonl.gz` inside the ZIP. Look just
   before `network_error` and `replay_end`. A launcher reporting EOF or a
   connection reset may simply have lost its local game after a safety
   check stopped it. A truncated log without a terminal event leaves the
   cause open.

To see the last diagnostic events without unpacking either archive, run
this from the repository root. Change `guest` to `host` for the other seat.

```powershell
@'
import json, runpy, sys
from collections import deque
from pathlib import Path
open_log = runpy.run_path("scripts/verify-versus.py")["open_log"]
with open_log(Path(sys.argv[1]), sys.argv[2]) as stream:
    rows = (json.loads(line) for line in stream if line.endswith("\n"))
    skip = {"network_tick", "network_corrected", "bridge_progress", "victory_input"}
    for row in deque((r for r in rows if r["event"] not in skip), maxlen=8):
        print(json.dumps(row)[:600])
'@ | python - "games/$id-logs-guest.zip" guest
```

**Align by round and confirmed update.** Each `network_start` establishes
a new baseline. The first confirmed update is baseline `frame + 1`.
Flatten `worlds` in emission order, including the knockout record.
A poll can confirm zero or several updates. Poll indices, wall time and
line numbers can differ across peers. C3/C4 cut-ins, including automatic
chain attacks, can hold the native clock while input updates continue.
A native frame in an error may therefore differ from the verifier's frame.

The compact archive keeps inputs, player summaries and a fingerprint of
the recorded world. Use the session's first DESYNC message to identify
the system. For a repeat, set `$env:PRISM_FULL_LOG='1'` on **both** PCs
before starting Prism. Mixed detail levels produce different record shapes.
Full logs expose component digests, not every byte of a checkpoint.
`PRISM_STRICT=1` on either player stops at the first confirmed mismatch.
Unset these variables to restore defaults.

`--export new-file.json` writes a matching input prefix with seed, rules
and delay. A partial match can produce a file and still return failure.
The smaller `*-inputs-*.jsonl.gz` lacks world checks. Neither file plays
directly in TH19.

## Read the evidence

| First signal | What to check |
| --- | --- |
| Channel or manifest timeout | Compare both setup stages. A peer may still be opening WebRTC while the other waits for a manifest. A timeout alone says nothing about installation compatibility. |
| `selection_mismatch`, `card_mismatch` or `invalid_card` | Compare final ready picks, loaded player IDs and actual equipped classes. An index can agree while the object differs. Card numbers in the HUD start at 1 and log IDs at 0. |
| `attacks` alone, repeatedly recovering | Compare `trial_display` dimensions. Some attacks store scaled screen coordinates. Reproduce at equal and unequal resolutions and verify the native writes before excluding any field. Recovery alone cannot prove a cosmetic difference. |
| `enemy scripts`, `enemies` or `waves` after a clear | Compare the same seat across peers. Both seats share the wave sequence but can advance at different rates. Check the primary clock and cursor, flags on survivors and the first differing death or reward. See [ECL traces](ecl.md). |
| `unsupported_attack`, `unsupported_bomb`, `unsupported_laser` | Save the side, class RVA, allocation size and triggering move when available. Verify ownership, child allocations and destruction before accepting a new layout. |
| `task_result` at priority 19, code 3 | Inspect `round_control` in a trial replay. Prism accepts a cut-in with a device, flag `0x40000` and 1–39 ticks remaining. Other paths to `0x116ab0` include flag `0x10` at `0x116987`, mask `0x60` at `0x116a2b` and the `0x10000` transition with `1 < elapsed < limit` at `0x116a92`. Code 3 alone cannot identify the branch. |
| `task_change` at priority 24, callback `0xba250` | A native screen shake entered the scheduler. Trace the call to `0xb9f00`. Bomb shakes can start well after the bomb object appears. Verify the arguments against [shake.rs](../crates/th19/src/stage/replay/shake.rs). |
| Allocation error during a curved laser clear | Check all three arrays. A split can reduce the point count at `+0x8a8` without shrinking the buffers. Interval capacity at `+0x86c` determines their sizes. The temporary split mask lives only within the clear routine. |
| `unaccounted` | Reconcile the sequence change from `before` to `after` against `births`, `expected` and `last`. `missing` lists surviving unexplained allocations. An empty list can still mean an object was created and freed in one update. |
| `release_mismatch` | Compare removed objects with intercepted frees. A missing free or still-linked object makes reuse unsafe. |
| Failure after KO | Check `confirmed_knockout`, score, winner movement and `round_reset`. If both games logged `match_complete` and successful `replay_end`, investigate final peer agreement separately. |

For example, two laser/segment pairs created and one pair destroyed
produce **six** allocator events but only **two** surviving births. Check
the order and identities of all six. `transient_pairs` means Prism
accounted for short-lived allocations. The `pairs` count covers laser
segments with their owners and ECL contexts with their nodes. The
`curves` count covers curved lasers created and destroyed in one update.
Each curve accounts for eight events, including its three arrays.

Priority 27 keeps 128 inline slots. Additional active nodes use separate
200-byte allocations. Check the active list at manager +0x6414 and the
node at allocation +4 when diagnosing a missing overflow allocation.
For Yuuma C2, callback 0 can use 256 records of 56 bytes. The sprite
length and registered array size must both be 14,336 bytes for this layout.

## Committing late inputs to a live match

Prism predicts missing inputs and keeps recent native checkpoints. When
an input changes, it restores the checkpoint before that update, runs
TH19's update tasks again without intermediate draws and adopts the
corrected history. A later packet can rewind that same interval again.
A remote player can visibly jump on the next draw.

During resimulation, Windows keeps a cumulative set of written pages
for the projectile and sprite pools. Each checkpoint compares that set
against its immediate predecessor. A page can change and then revert
before the last tick. Reset the watch at the end of the correction and
rebase it after every restore. A shared page list keeps all its pages
alive, even when an individual page has only one reference.

For timing comparisons, group `network_corrected` events by the length
of `applied`. Divide `stage_us` and `tick_us` by that length for checkpoint
and simulation cost per replayed tick. `validated_us` is cumulative from
capture start. Adding it to those timings double counts the replay.
Check `network_tick.interval_us` separately for player-visible stalls.

The game can unlink an object while an older checkpoint still needs its
storage. Prism defers verified releases until those checkpoints expire.
Objects unique to a discarded prediction must stay separate from the
corrected lists. This is why a new object type can stop rollback even
when both players see identical gameplay. Matching hashes only cover the
fields Prism compares.

## Two independent games

For the packaged trial, run `prism-versus.exe --room-test "SECOND_GAME_FOLDER"`
with two clean installs. This exercises real room setup and simulated
input latency. Use `--match-test` for automated round transitions on one
installation. These tests launch and close TH19.

For an independent on-time comparison, close Steam TH19 and run the
offline lab from the repository root with the pinned loader.

```powershell
$loader = 'target/juno-ref/target/i686-pc-windows-msvc/release/d3d9.dll'
./scripts/run-lab.ps1 -Loader $loader -Mode pair -SinglePass -WithReference
```

Two peers can share the same bug. The reference runs the inputs without
late corrections. Preserve the seed, picks, rules and starting frame when
reproducing a failure. The trial starts at native frame 90 and older
offline tapes at 420. A CPU roster survey identifies layouts only.

To rerun both sides of a trial, use a standalone v1.10c folder in
windowed mode and the same pinned loader as the packaging script.

```powershell
python scripts/replay-trial.py HOST.zip GUEST.zip --game 'udoalg v1.10c'
```

Omit `--game` to inspect the pair without launching. The developer
adapter uses zero additional delay, replays the recorded winner movement
and adds two neutral seconds after an interrupted input stream. The
last few submissions can be present on both PCs without having been
confirmed. The script labels this extension separately. The local ZIP
contains both roles. Comparing those roles checks agreement between the
reruns. Compare the original prefix separately to detect shared errors.

For an archived match, use each round's `network_start.seed` and the
confirmed `worlds[].inputs` in frame order. These pairs already include
delay. Feed them at zero additional delay, keep the victory masks and
stop at the last shared confirmation. Reusing `submitted` with different
delay, generating fresh round seeds or switching to bots can produce a
different match even when both rerun peers agree.

Run `python scripts/compare-recording.py SOURCE.zip RERUN.zip` to compare
the host's recorded inputs and hashes against a rerun. Use `--role guest`
for guest logs. Use the shorter recording when the original crashed
between confirmations. The script reports extra neutral updates that
drain the network queue separately from the recorded prefix.
Trial protocol 10 adds `worlds[].ecl`. Live comparisons include it in
the full digest. Compact logs keep it separate so a pre-v10 source can
still be compared on the original fields. A new source requires the
script check on the rerun too.

For stock timeouts, look for `confirmed_timeout` at the end of the
finalized worlds, not just `network_complete`. The last world must show
native frame 18000, an expired clock, both players alive and one native
win awarded to the indicated side. Draws are unsupported. Check the 60
victory inputs and the next round or `match_complete` separately.

Protocol 11 checks both enemy ID counters live. At a confirmed result,
the native dispatcher can be several predictions ahead. Enemy spawns
during the victory sequence can advance the counters differently on
each PC. Compare `round_seed.prior_enemy_ids` with `round_seed.enemy_ids`.
Only the latter come from the confirmed result. Prism restores them after
teardown and before either new enemy manager allocates IDs. Older
recordings may therefore differ in their next round's actor hashes.
Check the IDs, the script digest and positions before blaming the RNG.

If only the second RNG pair differs on the initial comparison, check the
[setup worker trace](native-rollback.md#the-wave-order-loop) against the
wave table digest. Local trial replays log `round_trace` during rematches.
Group these events by handoff and dispatcher update, since multiple
updates can run while the native frame stays at zero.
Run `scripts/verify-versus.py` with `--pacing` to see the second RNG
at each change through frame 90. For a combined local archive, pass
the same zip as both host and guest. Offsets count forward from the
handoff seed assuming uninterrupted draws. The inferred copy subtracts
256 wave-order draws from the final local offset. A question mark
means the pair disagrees or the model found no match within 1024 steps.
This diagnostic leaves the normal state comparison unchanged.
When the report shows `ANM slot 2 17+84 -> 16`, compare the number of
calls on both peers. The [loading animation](native-rollback.md#the-loading-animation)
uses ten draws per launch. The local replay probe logs `anm_child_rng`
for opcode 501 on dispatcher ticks 0–15 when either generator changes.

## Laser and scope collisions

For trial matches, [scope.rs](../crates/th19/src/native/lab/scope.rs)
observes the edges TH19 sends to the segment test at `0xd203a`. The
polygon may alternate two radii, and a hit may end the loop early.
Reuse a complete list only for bit-identical geometry and FP control
settings. Each new segment still goes through TH19's intersection test.
The cache contains no object pointers or collision answers and can be
discarded at any point, including across a rewind.

For a local audit, build the i686 adapter with `--features scope-audit`
in place of `offline-lab` and use it as `th19_prism.dll` in a separate
test directory. Set `PRISM_FULL_LOG=1` for the launcher. The audit
compares synthetic cases against the unmodified routine at startup and
rechecks every cache hit during play. `scope_verified` logs powers of two,
so the final count is a lower bound. `scope_mismatch` stops the test.
The extra native calls make this build unsuitable for timing gameplay.

For stutter, compare `--pacing` intervals after 4+ frame rewinds against
intervals without rewinds. A 60 Hz update has about 16.67 ms. The measured
interval belongs to the preceding poll and includes waiting. It cannot
by itself isolate rendering cost or prove a network stall.

## Standalone restore probe

`prism-check stage` rewinds private copies. The separate
`prism-check stage-probe GAME_FOLDER Stock PRISM_TH19.dll STAGE_PARENT`
uses a staged standalone v1.10c installation with thcrap and temporarily
changes live memory. Use a disposable offline match. Verification failure
can terminate the game. Restoring the original bytes alone does not
establish deterministic resimulation. The standalone launch path remains
unverified.
