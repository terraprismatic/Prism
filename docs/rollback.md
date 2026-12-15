# Touhou 19 rollback verification

## What the Steam test proves

Prism reads a local human Versus match on v1.10c. It validates the executable and mapped calls, captures consecutive states and tests two distinct properties.

1. The checkpoint audit checks that changes to selected regions can be reversed for eight frames and reapplied. Both endpoints are compared with independent copies. Reapplying recorded changes says nothing about what a different input would have done.
2. The GGRS test takes one starting sample per uninterrupted segment. Each peer receives one local held-button mask per tick. Remote inputs arrive later, so a wrong prediction triggers restore and resimulation. The verification code compares the latest result for every confirmed frame against the game. Later captures serve only as comparison data and sources of the held-button masks.

The model uses both input clocks. The device poll updates edges and repeats. The priority 21 task derives separate gameplay edges and timers from the low 16 bits. The priority 28 player update uses fixed-point coordinates, per-character speed values, screen clamps and the last 33 movement positions. A player leaving ordinary movement starts an input-only segment. Returning to ordinary movement requires a new starting sample.

## Reproduce the checks

Run the following in PowerShell during a local two-human Versus round. Hold directions diagonally, change direction, focus, fire and release buttons on both sides. Keep each hold longer than 26 frames to exercise both repeat clocks.

```powershell
prism-check observe (Get-Process th19).Id 12 3
prism-check observe (Get-Process th19).Id 10 8
```

Two development runs on stock Steam v1.10c produced these results. Packet delay is simulated in ticks. The rewind count sums corrections on both peers.

| Delay | Captures | Confirmed | Movement checked | Input only | Rewinds | Deepest rewind | Input / movement mismatches |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 3 | 721 | 720 | 720 | 0 | 24 | 3 | 0 / 0 |
| 8 | 601 | 598 | 558 | 40 | 36 | 8 | 0 / 0 |

The second run used three starting samples. An earlier run that advanced ordinary movement across a hit diverged for 474 of 600 frames. The input-only interval makes that coverage gap explicit. Both successful runs had zero skipped frame numbers and zero checkpoint audit failures. Results depend on the actions and timing of each run.

`cargo test --test rooms` exercises the same partial simulation with generated inputs on a local WebRTC connection, including a deliberate stall on one peer. It also checks that a stock vs Balance mismatch blocks the input socket.

## Stage memory

`prism-check stage (Get-Process th19).Id 10` exercises a larger set of regions in a private address space. The active frame and eight prior frames share unchanged 4 KiB pages. The observer checks each side's manager against its registered update task and owner. It captures ten allocations per side including both complete players, the two 2,000-slot bullet pools, the 316-slot pools, enemy managers and individual linked enemies. Enemy IDs distinguish reuse of the same address. Invalid lists, overlapping regions and mismatched frame boundaries reject a capture.

The command retains the first complete window, a window selected for object activity and a stable window when available. For each, it materializes the newest frame in independent writable buffers, restores the oldest frame and verifies the bytes and allocation identities. It then applies all eight recorded transitions, checking every result. The restore time covers the page copies and lifetime changes in private memory. It excludes verification, capture and running the game.

The `catch_up` fields describe an independent simulation seeded from the restored bytes. It runs up to eight updates without rendering, using just the subsequent held-button words for both players. Movement checking stops for the rest of that window if a player enters an unsupported state. The rest of the stage advances from recorded pages. The `private_trial_bytes` field counts bytes temporarily restored by the same routine used by the standalone probe, operating on private copies. A null value means the population changed or the trial could not run.

On stock Steam v1.10c a ten-second development run captured 591 frames, with 575 complete windows and eight rejected attempts. Restoring from frame 1852 to 1844 recreated four enemies that disappeared during the corresponding forward updates. This checks captured memory and object lifetimes. It does not establish how the stage would evolve under corrected inputs.

[HiganRTool's technical notes](https://github.com/Mako-th/HiganRTool/blob/v1.3.0/TECHNICAL.en.md) describe spectator catch-up using queued inputs and multiple updates per draw. Its rollback path also restores allocation state. Prism's private stage copies do not yet own the native allocator or reproduce its allocation sequence.

## Standalone restore probe

`prism-check stage-probe GAME_FOLDER Stock PRISM_TH19.dll STAGE_PARENT` opts into a single local restore experiment. This requires a recognized standalone v1.10c installation with thcrap. Use an offline, disposable test match. The regular `probe` command leaves this experiment disabled. Neither observer command writes to Steam.

At the beginning of an update the DLL looks back eight frames. It requires both players, both enemy managers and a stable set of enemies. Their game allocations must have been observed with matching sizes and must predate the window. The probe checks changed pages against the current snapshot, temporarily installs earlier bytes, reads them back, restores the present and checks again before the game continues. It never advances gameplay with a partial restore installed. A failed present-state check aborts the staged game. Untracked or changing allocations skip the experiment. Look for `native_stage_round_trip` or `native_stage_skipped` in the probe log.

Only private-buffer tests have exercised this transaction so far, including tests on x86 and with stage data sampled from Steam. The allocation hooks cover specific game call sites. Exclusive ownership during the update and the standalone runtime behavior still need confirmation in a running standalone game.

## Remaining native work

The read-only observer can sample in the middle of an update. Its captures contain process-local pointers and cannot be used as portable saves. The standalone thcrap probe measures changes around the native update call. Its allocation counters cover only the instrumented call sites on the update thread.

For a full game restore, identify the state owned by both sides' update tasks, including dynamic objects, RNG streams and references that survive allocation or free. Verify native stepping from a fixed boundary with recorded input and no duplicate presentation or external effects. Compare independent forward and resimulated runs through hits, respawns and round changes. Verify the initial state and checksums on two separate game processes before enabling online play. Balance profiles need separate in-game tests.

## Rules and roster

In human Versus on v1.10c, the active three-word settings block starts at RVA `0x22bb10`. The separate persisted menu settings start at `0x22be04`. Difficulty is read at `0x22b250`. The decoder rejects out-of-range values and unknown bits. The field meanings were cross-checked against [Junowen's settings definitions](https://github.com/progre/junowen/blob/db097d8898623283d48a820acc121303cd60f8dc/junowen-lib/src/th19/structs/settings.rs), the [TH19 rules screen](https://www.thpatch.net/wiki/Th19/Images/en), and a local Steam match.

* Difficulty indices run from 0 (Easy) through 3 (Lunatic). Time choices in minutes are 0 (off), 3, 5, 7, 10, 15 and 20. Matches require 1-3 wins.
* Card choices are 0 (off), 1 (random), 2 (own) and 3 (all). Each side has 1-5 lives and barrier 0 (off), 1 (manual), 2 (long) or 3 (short).
* The full roster requires 19 flags. The observer reads the Versus flags separately from Story. Both launchers agree on the required roster before the connection test. A running game check is opt-in and never changes the Steam process.

To exercise automatic setup offline on a supported **stock standalone v1.10c** installation with thcrap, export rules from the launcher and run the following.

```powershell
prism-check rules-probe GAME_FOLDER PRISM_TH19.dll STAGE_PARENT .\prism-rules.json
```

Enter local Human vs Human. This experimental mode stages seven session-only overrides for Versus character selection, including random selection. It leaves achievement counting and the stored unlock flags alone. At the character-select setup boundary, the probe checks the overrides and applies the four active rule words. Look for `versus_setup` and `active_versus_rules` in the staged `prism-probe.jsonl`. A missing report or false verification means the setup has not been established. Normal probes leave the overrides disabled.

The instruction sites have been checked against the standalone executable. The session override still needs a launch test on a locked save. The game can perform its normal saves under the current Windows account, even from a staged directory. This probe is independent of the live connection test and does not support Balance or Steam.

## Frame budget

`prism-check benchmark` generates alternating inputs and uses a separate two-peer trace for each packet delay from four to seven ticks. Each trace checks 1,200 confirmed frames against a forward run. The per-peer timings measure the whole correction tick, including GGRS and replay of the input and movement model. They report waits, peak rewind depth, 99th percentile and worst time in microseconds, and corrections exceeding 1/60 second.

For a paced WebRTC test use `cargo test --test rooms paced_rollback -- --ignored --nocapture`. This runs both peers on the same clock and inserts extra receive latency after the WebRTC hop. It counts actual advances, corrections at or above the target depth and waits across 240 measured ticks per depth. Neither measurement includes native enemy updates, rendering, audio, the large stage observer or an external internet route. Full game FPS remains unverified.

With coarse timer scheduling on the development machine, the seven-frame test initially dropped to 55.94 updates per second with 16 waits per peer. The launcher and benchmark now pair a [Windows timer resolution request](https://learn.microsoft.com/en-us/windows/win32/api/timeapi/nf-timeapi-timebeginperiod) with release at the end of the test. In a subsequent local run both peers corrected all 240 measured ticks at each depth with zero waits and averaged 59.99-60.00 updates per second. These short local runs do not establish WAN or native rendering performance.
