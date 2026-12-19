# Touhou 19 rollback verification

## What the read-only Steam test proves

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

The transaction passed in a separate Steam development module on stock v1.10c. It rewound six live allocations from frame 9 to frame 1 and verified the present again. The standalone thcrap path still needs a launch test.

## Native offline replay lab

The optional 32-bit module runs inside a disposable local Human vs Human match. It accepts the stock Steam v1.10c digest and checks the original call instructions for each presentation loop. The normal preview excludes the loader entry points and replay code. Keep this experiment separate from online sessions and other mods.

```powershell
cargo test --locked -p prism-th19 --target i686-pc-windows-msvc --features offline-lab
cargo build --locked --release -p prism-th19 --target i686-pc-windows-msvc --features offline-lab
```

For a local development test use [th19loader at db097d8](https://github.com/progre/junowen/tree/db097d8898623283d48a820acc121303cd60f8dc/th19loader) in a clean installation. Keep existing mod files intact. With the game closed place the loader's `d3d9.dll` next to `th19.exe`, the lab build of `prism_th19.dll` at `modules/th19_prism.dll`, and one of these ASCII lines in `modules/prism-lab.txt`. Launch through Steam in a small window, choose local Human vs Human, and play. The game can still write its normal preferences and progress. After closing it, archive `modules/prism-lab.jsonl` and remove only those development files.

| Marker | Selection |
| --- | --- |
| `offline-versus` | Limited undo and put-back transaction above. This mode keeps playing. |
| `offline-replay` | Stable allocations and at least one enemy on each side |
| `offline-spawns` | At least one verified enemy birth |
| `offline-fire` | Fire held for at least one replayed tick |
| `offline-projectiles` | A live projectile in either bullet pool at the rewind point |
| `offline-depths` | Require fire in the first four ticks and repeat the window at depths 4, 5, 6, 7 and 8 |
| `offline-dual` | Both players idle with enemies present and no births. Predict fire and opposite horizontal moves on both sides, then correct to idle at depths 4 through 8. |
| `offline-remote` | Move P1 horizontally and release. Keep P2's live inputs, predict P1 by repeating its last confirmed word and require only P1's X to diverge. |
| `offline-retire` | Require enemy removals in the first four ticks. Keep P1 inputs and predict P2 moving left. |
| `offline-mixed` | Require both a spawn and a removal in the same eight ticks. Keep P1 inputs and predict P2 moving left. |
| `offline-loop` | In one local round, correct 12 predictions at depths 4, 5, 6 and 7 in sequence. Leave P2 idle. |
| `offline-late` | Apply 12 simulated late P2 inputs to the running match. Start each prediction at least ten live frames after the last correction. |
| `offline-stream` | Apply 36 corrections. Queue the next input as soon as three live updates and a draw confirm the previous correction. |
| `offline-host` | Play the host view of a local GGRS pair under simulated latency. Both players are scripted. |
| `offline-guest` | Play the guest view in a separate local match with the same input schedule. |
| `offline-host-single` or `offline-guest-single` | Measure native correction cost and game cadence without the diagnostic repeat. |
| `offline-waves` | Run the same loop with at least one original enemy spawn in every correction. Fire as P1 to increase activity. |
| `offline-pressure` | Require births in all 12 windows. Predict left and fire for idle P2 and allocate enemies independently. Fire as P1. |
| `offline-order` | Observe 1,200 consecutive updates without rewinding. Hold P1 fire and leave P2 idle, or leave both idle for a control. |
| `offline-sequence` | Rewind across a wave advance by just one side in the first four ticks. Hold P1 fire and leave P2 idle. |
| `offline-hit` | Require a player to go from ordinary movement to hit state in the first four ticks. |
| `offline-life` | Require a player to lose one life in the first four ticks. |
| `offline-angles` | Detect a visible child sprite whose local angle needs wrapping before the live draw. Require no enemy births and repeat at depths 4 through 8. |
| `offline-rng` | Require the secondary random stream to advance in the first four ticks and repeat at depths 4 through 8 |

**Replay tests close the game automatically.** The loop, waves, pressure and late tests resume play between corrections and close after 12 verified corrections. Stream closes after 36. The host and guest labs close after 318 consecutive live updates. Other replay tests exit after one attempt. A failure after a rewind always terminates the test. Audio and presentation effects outside the checkpoint may be duplicated. The lab retries unsuitable windows until it has searched 1,800 eligible updates (3,600 for `offline-life`). At 60 FPS this takes about 37 seconds from round start, or 67 seconds for life loss, including the initial 420 frames. After the first loop correction, leaving active play ends the trial.

For tests that replay recorded inputs, look for `replay_begin`, two different sets of X coordinates in `prediction`, one `replayed` entry per corrected tick with empty `differences`, `corrected`, then a successful `replay_end`. The hit and life tests also log live state changes as `combat_observed` even during rejected windows. Those observations alone cannot establish a successful replay.

The optional PowerShell helper `./scripts/lab-menu.ps1` reports the current menu of a single version-checked game with a fresh lab log. Add `-Navigate` at the title screen to choose Human vs Human on Lunatic. Keep the game in the foreground. This assumes the lab keyboard layout where Z and Down confirm the two default characters. The helper stops on an unfamiliar menu or focus loss. Continue manually if your bindings differ.

Run `./scripts/verify-replay.ps1 -Log path/to/prism-lab.jsonl` on a single session to check continuity, prediction divergence, corrected coordinates, per-task RNG changes, tick results and final completion. The script rejects incomplete logs and differences in RNG progress or angle wrap counts between passes of the same frame. For one-sided tests it also reports the horizontal correction in game pixels.

For the passive `offline-order` test use `./scripts/verify-order.ps1 -Log path/to/prism-lab.jsonl`. Sampling starts once the wave table is populated at or after frame 60. The game exits after 1,200 samples. The script pairs selections by position in the sequence, so repeated wave IDs are separate events. Positive lead values mean P1 advanced earlier. A blank frame means that side had yet to reach the wave when recording stopped.

### Network simulation in a local round

Use the following test to check packet delivery without launching the game or connecting to another computer.

```powershell
cargo test --locked -p prism-th19 --features offline-lab netlab -- --nocapture
```

Two local peers use the launcher's GGRS driver and room packet codec. The handshake completes locally. The test then sets a base RTT of 66, 133, 166, 200, 233, 266, 333 or 433 ms. It rounds one-way travel up to whole 60 Hz ticks, adds 0 to 3 ticks of jitter, and drops one tick of traffic in each direction every 40 ticks. The two directions use different phases. GGRS gets only the packets that make it through. Every confirmed input is compared against the original script shifted by the automatic delay. The checksums cover input history. A prediction stall fails this particular workload. The separate blackout test in `tests/rollback.rs` checks that the driver waits at eight outstanding frames and recovers when traffic resumes.

Protocol 3 exchanges a neutral frame before either player enters gameplay. GGRS can then use that frame as the reference for compressed input batches, even before the first delayed input is acknowledged. Its packet history also covers the maximum delay. A separate limit keeps gameplay speculation at eight frames. Game tick zero and the chosen input delay retain their usual meaning.

Run the same experiment inside a clean Steam v1.10c installation with the loader described above. Each command launches one game and archives the files when it exits. No public room, remote player or network service is involved.

The lab uses the display mode saved by TH19's `custom.exe`. Disable **Ask each startup time** so the menu driver can start, and use frame skip 0 for pacing tests. A single game can use fullscreen. For two games on one PC, use windowed or borderless mode. A 640x480 window is convenient for side-by-side tests.

```powershell
./scripts/run-lab.ps1 -Loader C:\path\to\d3d9.dll -Mode host -Navigate
./scripts/run-lab.ps1 -Loader C:\path\to\d3d9.dll -Mode guest -Navigate
./scripts/verify-network.ps1 -Log path/to/prism-lab.jsonl -Mode host
./scripts/run-lab.ps1 -Loader C:\path\to\d3d9.dll -Mode host -Navigate -SinglePass
./scripts/run-lab.ps1 -Loader C:\path\to\d3d9.dll -Mode guest -Navigate -SinglePass
./scripts/verify-network.ps1 -Log path/to/single-pass/prism-lab.jsonl -Mode guest -SinglePass
```

For these modes, `-Navigate` selects the `-auto` marker and pulses the game's own menu inputs on recognized screens. It chooses local Human vs Human, Lunatic and the default characters. Omit it to navigate manually. Leave both players idle. The test starts at round frame 420 and scripts both players for 300 ticks followed by 18 neutral ticks. The base RTT is 166 ms, giving one frame of input delay and five to eight ticks of packet travel each way. This is a virtual clock. Actual diagnostic time is longer.

The selected seat supplies both players' predicted inputs to the live device poll. An arriving correction rewinds to the first wrong prediction and reruns the native tasks with the updated input pair for each tick. The lab replaces every checkpoint in that interval, including any still-unconfirmed frames. A subsequent correction can rewind into that replacement history. The second pass checks each corrected stage against the first, including input clocks, enemy and effect lifetimes, combat state and RNG. The next live dispatch must advance from the adopted input state. A gap, failed capture or lost round ends the test. The verifier reconstructs the edited timeline, checks that confirmed inputs never change and independently validates the button sequence.

### Observe native CPU pressure

Run `./scripts/run-lab.ps1 -Loader target/lab-30/d3d9.dll -Mode cpu` with Steam v1.10c closed. The menu driver selects Seiran versus Sanae in CPU vs CPU on Lunatic with five minutes and two lives. After selection both players use TH19's AI. The lab ends at the first knockout or the 18,000 native frame limit. The launcher runs `scripts/verify-cpu.ps1` on the archived JSONL.

One round ended at native frame 12,895 with 13,831 recorded updates, 24 holds and 936 held updates. During holds the gameplay button words stayed constant while device buttons could change. The verifier checks that distinction and consecutive update numbers. Peak combined counts were 1,711 bullets, 146 enemies and 103 lasers at separate points. This observation log includes both input streams, RNG, positions and populations. It does not certify deterministic input playback, rollback support for these characters or performance during resimulation.

To check CPU determinism, pass the archived recording as `-Mode cpu -CpuLog path/to/prism-lab.jsonl -CpuControl`. This restores the seed at selection and lets the native CPUs play up to 1,200 updates. It logs the first mismatch and counts all mismatching updates. Omit `-CpuControl` to play the recorded button pairs through Human vs Human instead. That diagnostic stops at the first difference in the recorded fields. Both modes use the game?s own simulation. Neither mode performs rollback or copies world state from a file.

Run `scripts/compare-cpu.ps1 -Loader target/lab-30/d3d9.dll -CpuLog PATH` for three sequential 1,200-update tests. The first restores the seed with native CPUs. The next two use `-CpuCompare` to drive Human vs Human from the device buttons and collect differences beyond the first mismatch. Python 3.10+ checks the saved logs. The verifier requires both Human vs Human runs to agree on every captured field, including individual shot and actor records. It reports CPU differences separately. In the first Seiran/Sanae test, the two Human vs Human runs agreed for 1,200 updates. Their first enemy position difference from CPU mode occurred at update 86 and their first bullet count difference at 358.

Use `-Mode cpu -CpuLog PATH -CpuRounds` for a knockout-based first-to-two playback test. The original device stream restarts at each new round (and loops if exhausted). TH19 owns the result sequence, next stage and RNG. Prism stops injecting during the transition and requires frame 1 and both lives restored before resuming. The lab counts knockouts locally. A draw or timeout is unsupported. The passive comparison mode does not rewind the game.

Run `python scripts/verify-rounds.py FIRST_LOG SECOND_LOG` with the two archived playback JSONL paths. The verifier checks the inputs against each adjacent cpu-source.jsonl, clocks, populations, round boundaries and score, then compares both runs. The first test matched 10,530 updates across rounds lasting 3,137, 2,012 and 5,381 updates. No attack freeze occurred in this workload.

### Record and replay an automated duel

On clean Steam v1.10c, close the game and select windowed or borderless mode before testing. Leave both players idle. The first command records an on-time reference. The second reads the verified button pairs, starts two games and compares their confirmed worlds against each other and the recording.

```powershell
$loader = 'target/lab-30/d3d9.dll'
$run = ./scripts/run-lab.ps1 -Loader $loader -Mode reference -Navigate -DuelTicks 3600 -RoundSeed '1912017045,1912017045,2065653140,2065653140'
./scripts/run-lab.ps1 -Loader $loader -Mode pair -SinglePass -DuelLog $run[-1].Log
```

Use the verified loader location on your machine. Omit `-SinglePass` to repeat corrections for byte comparisons. The two test players operate in Human vs Human, aim at enemy positions, dodge projected bullet paths, stagger shot releases and attempt a bomb on hit. Only the reference uses reactive controllers. Each peer feeds its own recorded seat to GGRS and checks both seats after confirmation. The initial handshake covers the recording. The lab sets the active timer to 300 seconds and lives to two per side, preserves the other Versus options and verifies Lunatic. Keep the same settings for replay.

Add `-HumanP1` to the reference command to control Reimu against the P2 controller. Leave the automated menus alone and wait until Marisa moves. The lead-in is neutral until frame 420. The recorder samples P1 through the game device poll with one tick of delay. Keep the game focused and unpaused. The forward recorder can log additional or disabled tasks as `task_change` events while still verifying known owners and callbacks. Rollback remains strict and may reject those same transitions. A partial log is diagnostic only. To reproduce a problem, add `-P1Log path/to/prism-lab.jsonl` to a `-Mode reference -Navigate -HumanP1 -DuelTicks 3150` run and omit `-RoundSeed`. The recorder takes the seed and P1 button prefix from the log, then holds P1 neutral when the prefix ends. P2 still reacts to gameplay. Compare the original and new world histories before concluding that the same event occurred.

C3 and C4 cut-ins, including automatic chain attacks, can hold the round counter without any charge release. Human and bot duel recorders detect repeated counter values independently of buttons, attack type and duration. The recorder logs the native counter as `native_frame` and uses `frame` for consecutive dispatcher updates. It samples gameplay managers without capturing presentation or ECL heaps for restoration. `verify-network.ps1` reports `FreezeWindows` with the held native counter and inclusive first and last input updates. Contiguous holds are a single window even if several attacks overlap. These are clock observations and do not identify the triggering attack. In the recorded boss send at native frame 3200, updates 3201 through 3239 contained 36 distinct RNG states and 39 distinct pairs of attack hashes.

For an offline paired test, add `-ProbeFreeze -SinglePass` to `scripts/run-lab.ps1 -Mode pair -DuelLog <reference.jsonl>` with the usual loader. Use a complete reference with a neutral input tail. The lab stores each dispatch as a separate checkpoint. During a cut-in the priority 19 task can return 3 after decrementing the timer at round + 0x144. Prism accepts this only with flag 0x40000 and a remaining count of 1 through 39. Device edges advance while gameplay edges wait for priority 21. A correction can change when the hold starts. Each peer checksums the native counter in the corrected world, and the verifier measures holds from those confirmed worlds. Other control flow changes still stop the test.

A Steam v1.10c Reimu vs Marisa pair replayed 3,168 updates with simulated 166 ms round-trip latency, jitter and packet loss. Both processes matched the on-time recording for all 3,163 mutually confirmed updates, including the 39 held updates and gameplay after the boss send. Across 809 corrections, the host and guest averaged 59.74 and 59.83 draws per second. Their 95th percentile frame intervals were 20.08 and 19.22 ms. The test peaked at 115 bullets and 49 enemies, with no life loss. The separate 10,818-update forward reference includes seven holds and a lost life. Paired replay of that longer recording remains untested.

The boss effect requires an enemy child at +0x67fc and four array allocations. Only the verified 17?17 layout is accepted. Sprite storage also includes four observed script buffer sizes (2, 9, 17 and 32 records of 56 bytes each) and seven fixed effect layouts. Unexpected sizes, missing owners and unaccounted allocation events stop rollback.

On Steam v1.10c, the priority 30 manager points to a separate character field at offset `0x8c`. Reimu's bullet collision test reads its center and radius. Before restoring this allocation, overlapping corrections advanced the field timer by 17 extra ticks at frame 1048. The guest registered two extra grazes and diverged in RNG at 1049. Capturing both Reimu and Marisa fields eliminated that mismatch in two paired runs of the same human recording. In the repeat, both peers matched the reference from 421 through 3195 inclusive. At logical update 3201 the host held native frame 3200, which ended the probe before rollback through the cut-in could be tested.

The recording length counts 60 Hz updates starting at frame 420, followed by 18 neutral ticks. The accepted range is 300 to 18,000. A round ending before the tail drains fails the test. This cannot yet record across rounds.

A 3,600-input Reimu/Marisa run with the seed above and 166 ms simulated base RTT matched all 3,612 mutually confirmed updates against the reference across 1,197 corrections. Wave cursors differed between sides for 883 frames. Peak combined populations were 42 enemies, 50 bullets, four attacks and one laser. Neither player lost a life. Host and guest averaged 59.72 and 59.98 draws/s with 48 intervals above 20 ms each, including a 277 ms initial host interval. The 95th percentiles were 16.82 and 17.24 ms.

The i686 offline-lab test `dense_history_restores_both_full_pools_and_changing_actor_lists` separately fills both 2,000-slot pools and models 257 enemies. It checks hashes and private image restoration over nine snapshots. Live dispatch, rendering and time under that load remain unmeasured.

### Two independent games

Use a clean Steam v1.10c installation set to windowed or borderless mode. Close the game first. Use the verified loader described above. Leave both windows idle during the test.

```powershell
./scripts/run-lab.ps1 -Loader C:\path\to\d3d9.dll -Mode pair -WithReference
./scripts/run-lab.ps1 -Loader C:\path\to\d3d9.dll -Mode pair -SinglePass -Long -WithReference -RoundSeed '1912017045,1912017045,2065653140,2065653140'
```

Each game runs a separate GGRS seat with its own native checkpoints. The launcher starts the host through Steam. In pair mode only, the verified host releases its own startup mutex after confirming its identity and ownership. The guest then starts with the normal game mutex. The test changes no executable on disk. The launcher archives the temporary module, loader and logs under `target/lab-pair-*/` after both games exit.

* The host chooses all four RNG words at the final P2 confirmation before stage construction. Omit `-RoundSeed` for a new seed. The guest applies the host's words locally and checks the result. At frame 420 both processes compare the seed, rules, test settings and initial world before any prediction.
* Each seat only submits its own input. A session-specific loopback connection carries serialized packets. The virtual link introduces five to eight ticks of one-way travel, reordering and packet loss at 166 ms base RTT and one tick of automatic delay. The receiver can wait four ticks to read a batch without changing delivery time. This lets the windows pace their draws independently. The verifier cross-checks each delayed counter against the sender's log and checks the final drain.
* Each peer fingerprints only states reached after confirmed input pairs. Corrections can replace an overlapping suffix. The lab checks its confirmed prefix before dropping any checkpoint, reads the corrected suffix after adoption and compares hashes in order as both sides confirm. An unequal initial state, missing frame or different hash stops the test. Checkpoints and native addresses stay inside the process that captured them.
* The comparison covers input words, RNG, character and card IDs, movement, lives and player states, the shared enemy order, both wave cursors, ordered enemy and projectile fields, attack timers and lists, and supported laser segments. Each side can advance its own wave cursor at a different time. The same side must agree across the games. These fields cover selected gameplay state. Renderer data, sound and unobserved game state are outside this check.
* The default test repeats every correction and audits each checkpoint. `-SinglePass` measures pacing with one simulation pass. `-Long` extends the 300 scripted updates to 1,200. Both lengths finish with 18 neutral updates to confirm the last scripted inputs. `-WithReference` launches a third game after the pair exits. It applies the same seed and delayed controls without prediction or resimulation, then compares every finalized state from each peer.

To rerun the verifier, pass the archived paths. Omit `-SinglePass` for an audit and omit `-ReferenceLog` for a pair alone.

```powershell
./scripts/verify-sync.ps1 -HostLog path/to/prism-lab.jsonl -GuestLog path/to/prism-guest.jsonl -ReferenceLog path/to/reference/prism-lab.jsonl -RequirePair -SinglePass
```

To test the verifier itself, run `./scripts/test-sync.ps1 -HostLog path/to/prism-lab.jsonl -GuestLog path/to/prism-guest.jsonl -SinglePass`. This checks a clean pair and changes one field at a time in a temporary copy of the guest log. Omit `-SinglePass` for audit logs.

#### Live inputs from independent games

Use `-LivePair` for a Lunatic duel with two lives and a five-minute timer. Each process chooses its own input from its current predicted world. During rollback the game reuses the original submissions, including decisions made on an incorrect prediction. The verifier checks each finalized input against the corresponding sender's log. With `-WithReference` the launcher combines those logs after both games exit and sends the inputs to a fresh game at the agreed delay.

```powershell
./scripts/run-lab.ps1 -Loader C:\path\to\d3d9.dll -Mode pair -LivePair -DuelTicks 300 -SinglePass -WithReference -Delay 0 -RoundSeed '1881858429,1881858429,1744536991,1744536991'
```

Omit `-Delay` for automatic selection or set it to 0 through 9 frames. Both sides use reactive lab controllers by default. The experimental `-HumanP1` option reads the host's previous device poll for Reimu, so even zero configured delay includes that polling interval. Leave the menus alone and focus the host game for play. Choose a short `-DuelTicks` window that can finish before the round ends. The lab needs 18 more neutral ticks to finish confirmation.

The zero-delay example exercised Marisa's bomb after a hit. Prism checkpoints the supported priority 32 bomb controllers and runs the native shake callback on up to two saved effect records. Restoring the remaining shake time matters because the callback advances the secondary RNG. The on-time game keeps the normal priority 24 task scheduler.

Both games matched the on-time replay for 310 confirmed updates across 132 corrections, including 19 eight-frame rewinds. A second run with the full two-pass audit also matched. This short run peaked at 33 enemies and had no bullets. A separate ten-second run at automatic delay matched 612 confirmed updates against its on-time replay. A nine-frame delay run confirmed all 318 updates across both games with no rewinds.

#### Scripted pair results on Steam v1.10c

The `-Long` example ran on Lunatic with Reimu and Marisa. The host and guest each drew 1,218 frames in 20.30 seconds. Their initial state at round frame 420 and all 1,212 mutually confirmed updates through frame 1632 matched each other and the on-time game. The reference also matched the guest's extra finalized state. Both seats confirmed all scripted input before the neutral tail ended.

| Single-pass seat | Corrections at depths 4 / 5 / 6 / 7 | Updates replayed | Draws/s | Frame p95 | Longest frame | Frames over 20 ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Host | 60 / 91 / 30 / 60 | 1,295 | 60.00 | 17.06 ms | 25.47 ms | 9 |
| Guest | 27 / 22 / 24 / 14 | 460 | 60.00 | 16.68 ms | 23.23 ms | 3 |

P2 advanced at frames 701, 1022 and 1543. P1 advanced at 711, 1052 and 1563. Both games reproduced the same 60 frames of unequal wave cursors. The shared history included 1,045 frames with bullets, 258 with active attacks and 71 with lasers. P1 took a hit at 1610 and lost a life at 1619. The host rewound across those transitions at 1611 and 1620.

A separate two-pass audit of the same seed repeated all 328 corrections. The additional simulation and byte comparisons reduced throughput to 48.46 and 48.56 draws/s. The single-pass run still checked the confirmed world on both peers and against the on-time control.

The attack controllers update in reverse seat order. Prism follows each side's root to priority 29 and checks the controller type and owner. It saves each child in list order. Priority 36 owns separate laser objects and mutable segments. The lab checks both allocations and their intrusive links before saving them. These tests cover the scripted matchup and supported object classes. Unknown classes, same-tick creation and destruction, and round changes can still stop the lab. Full matches, other characters, balance patches and real internet latency need separate tests.

### Frame pacing and verification

The host and guest labs reserve another 6,144 free sprite slots before the first prediction in each round. The first write-watch baseline includes the full reserve. They allocate the four fixed projectile managers and the animation manager on dedicated Windows write-watch mappings. The usual release, both sized delete paths and the two projectile manager destructors used between rounds recognize these mappings. Each watch belongs to a specific checkpoint, since two branches can have different states for the same frame number. After a verified restore Prism resets the watches against the restored checkpoint.

The animation watch covers the span of saved sprite blocks. Prism copies new blocks in full and still reads the list heads, serial and effect records separately. Each saved 4 KiB page can overlap two physical pages. A write on either triggers a byte comparison, including for the short final page. Without an animation watch Prism compares every saved sprite page. Expired checkpoints contribute up to 16 MiB of private pages for reuse. Changed pages are read directly into exclusive storage. Rotation checks read the live links and visibility flags, then fetch angles only for eligible children. The logger appends each complete JSON record in one write on the normal path.

The following single-pass measurements use the two seeded commands above. Each cell gives host / guest results. The baseline is commit `dba6484`. Each row represents one run on this machine.

| Workload | Median correction (ms) | Frame p95 (ms) | Frames over 20 ms | Draws/s |
| --- | --- | --- | --- | --- |
| Zero delay, baseline | 16.33 / 16.04 | 21.40 / 20.20 | 23 / 17 | 59.63 / 59.81 |
| Zero delay, optimized | 11.37 / 10.25 | 16.67 / 17.05 | 0 / 2 | 60.00 / 60.00 |
| Scripted `-Long`, optimized | 10.32 / 10.55 | 16.72 / 16.68 | 2 / 0 | 60.00 / 60.00 |

Each optimized run included one slow initial interval during session setup. The other interval above 20 ms followed an eight-frame correction in the zero-delay run (20.26 ms) and a seven-frame correction in the scripted run (20.80 ms). The scripted pair matched a fresh on-time replay for 1,212 common updates, including 71 with lasers. It peaked at 42 enemies and 33 bullets. Dense late-round play and remote connections need separate measurements.

The default audit repeats the native simulation, compares every intermediate checkpoint independently of the dirty page lists and rereads the entire final state. Use this to check determinism after changes. For timing, `-SinglePass` skips the diagnostic repeat and its final comparison. It keeps the ownership, input, preflight, restore, schedule, draw and lifetime checks, full intermediate checkpoints and live handoff. It logs zero bytes matched by a second pass. The verifier requires the same switch to accept that log.

On the development machine, four separate stock Steam v1.10c Lunatic runs each completed 318 live updates and 318 draws with 311 inputs confirmed by both peers, including the whole scripted portion. The host corrected 14 / 23 / 8 / 16 times at depths 4 / 5 / 6 / 7, including 23 overlapping windows and 331 replayed updates. The guest corrected 7 / 6 / 7 / 3 times with 121 replayed updates.

| Single-pass run | Correction median | Correction max | Corrections over 16.67 ms | Frame p95 | Longest frame | Draws/s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Host | 9.56 ms | 14.00 ms | 0 / 61 | 16.67 ms | 17.21 ms | 60.00 |
| Guest | 10.42 ms | 18.29 ms | 2 / 23 | 16.67 ms | 19.67 ms | 60.00 |

Correction time covers the live checkpoint, packet processing, rewind, resimulation, replacement history and preparation for the next input poll. It ends before the tick log, normal game update and render. Frame intervals are measured between consecutive entries into the live checkpoint routine, including normal gameplay, drawing and pacing. The verifier checks the intervals against elapsed time. Draws/s counts calls to the game's draw dispatcher. This measurement cannot establish when a frame reaches the monitor.

Both full audits matched every replayed update. With the additional work they averaged 51.85 and 56.62 draws/s for host and guest. Median time from capture through the first simulation pass fell from 30.28 and 30.41 ms in the earlier tests to 8.71 and 9.27 ms in these audits. The first-pass measurement excludes the second pass and adoption. Game seeds and object populations vary between launches.

The timing table above uses one native game per run. For these single-game tests the other peer simulates input history only. To repeat a run independently, supply its reported `RoundSeed` to `-Mode guest -Navigate` or `-Mode reference -Navigate` using `-RoundSeed`. Only pair mode checks both games during play.

### Committing late inputs to a live match

Use a clean Steam v1.10c install. The helper builds the development module, checks the executable and loader hashes, launches the game through Steam, then archives its temporary files and log under `target/lab-<mode>-<timestamp>/`. It refuses to replace existing mods. Use the external loader described above.

```powershell
./scripts/run-lab.ps1 -Loader C:\path\to\d3d9.dll -Mode stream -Navigate -Fire
./scripts/verify-late.ps1 -Log path/to/prism-lab.jsonl -Stream -RequireNoCancellations -RequireFire
```

Keep the game in front during scripted input. If the title screen loses focus, run `./scripts/play-lab.ps1 -Fire` to resume menu navigation for the open lab. Omit both navigation switches for manual play. Leave P2 idle. Use `-Mode late` and omit `-Stream` in the verifier for the shorter test. A cancellation before rewind is logged and retried. The strict verifier rejects even one cancellation.

Prism schedules P2 movement and fire before the prediction starts. The dispatcher plays and displays neutral P2 for four to seven updates. On delivery Prism restores the earlier checkpoint, keeps P1's actual inputs, advances both players' input timers and runs the native tasks without drawing. P2 alternates between left and right on successive corrections. This is a synthetic input source in a single game process.

The corrected simulation requests fresh allocations from the game. Prism checks every tick against the enemy lists, the three priority 34 lists, secondary ECL scripts and active type 5 sprite effects. The latter use the game's separate array allocator. Link changes must agree with allocation and release events. A corrected survivor retains its storage even when it died during prediction. Verified corrected releases use the matching allocator. Discarded objects whose destructors never ran remain reserved until process exit, bounded by the storage of 64 enemies. Creation and destruction of one object within a single update remains unsupported.

A diagnostic second pass reuses the first correction's constructor slots. It verifies the intermediate rosters, player states, lives, per-task RNG changes, angle wrap counts and active type 5 effect addresses. P2 must move in the commanded direction when both paths stay in ordinary movement state. Hit and recovery states can override movement. At the end, all captured bytes must match, including renderer scratch. No original positions or draw data are copied over the correction. The next dispatch must inherit the corrected P2 word, then the game must complete three live updates and at least one draw. This demonstrates repeatability within one process. It does not establish equivalence with a second game that received those inputs on time.

`CorrectionUs` covers the first restore and replay loop. `ThroughReplayUs` starts at capture and includes the extra preflight, readback and input checks through that replay. Both exclude the diagnostic repeat, final comparison, cleanup, rendering and transport. `DifferentBirthTicks` counts ticks with different allocation counts. `DifferentEnemyTicks` compares the enemy counts on each side.

### Enemy wave progress

In v1.10c the selector at RVA `0xf110` uses shared tables at Versus globals offsets `0x1b4` and `0x5b4`, with a choice count at `0x9b4`. The cursor at offset `0x42ac` belongs to each side's priority 35 manager and wraps at 256. Offset `0x9d8` in the globals contains the most recent selection. Both cursors must be restored independently. The sequence test compares both next choices, cursors, enemy counts and the last selection on every corrected tick.

In one Steam Lunatic run with only P1 firing, the two sides selected wave 5 on frames 479 and 569, then wave 17 on frames 876 and 1226. In a separate idle control both advanced on frame 569. These matches used different sequences, so this shows independent timing without isolating the exact trigger. In another run P1 advanced alone on frame 615, leaving the next choices at 15 and 3. All 30 corrected ticks matched at depths four through eight after deliberately predicting P2 moving left.

### Native replay checks

For the recorded-input tests, starting at round frame 420, Prism verifies consecutive pre-update checkpoints, task order and ownership. It rewinds up to eight frames, runs a deliberately wrong prediction (by default P1 right and P2 left), then rewinds that altered state. It checks the restored bytes and runs the native update tasks again. Only the recorded held-button words and verified enemy allocation order enter the corrected updates. The game never polls physical input or draws during catch-up. The input model advances both sets of timers, and a second stage timer increment normally performed by a draw task is reproduced at normal game speed.

Each tick compares the captured simulation state with the original run. The check includes linked stage objects, both players, RNG, enemy and item state, projectile pools, animation IDs and update lists. `draw_words` counts differences in renderer scratch data such as vertex transforms, background draw counters and the temporary draw list. The strict comparison still includes animation update links, free-list links and simulated positions. All captured bytes, including renderer data, must match immediately after each rewind. The game has 65,536 animation slots. The checkpoint follows four active lists and the first 224 free nodes. The 96 additional nodes allow for allocation during prediction while keeping 128 nodes available for validation. It copies groups of 256 slots wherever those nodes occur, up to 32 groups. The first build saved only 1,024 slots at either end of the pool. A multi-round match produced 634 logged rejections because links had crossed that cutoff. If a new group appears during capture, Prism starts a new window. Missing groups during prediction, invalid links, duplicate membership, missing owners, untracked releases and unexpected allocation order all fail the trial.

The spawn test retains the original storage representation before the game constructs each enemy. During replay the original allocation must still be live, detached and match its serial and size. The game constructs it again in allocation order. The removal test lets the game destroy unlinked enemies while deferring the final storage release. The lab checks that each removed enemy has exactly one matching release and retains its address, length and allocation serial. It releases unused storage when the last eligible checkpoint expires or the forward window is abandoned.

The mixed, hit and life tests combine these paths. Storage remains reserved for enemies present in any checkpoint, including those missing from both endpoints. In these single-window tests the game must construct and release the same enemies on the same ticks in both branches. A birth and death completely between two consecutive snapshots, or a prediction changing which enemies survive, still invalidates the test.

### Resuming the local match

The loop tests keep P1 inputs and predict P2 moving left. Both passes run inside a single update boundary. The live game has already played the original inputs, giving the lab a reference for every corrected tick. Corrections end at least ten gameplay frames apart. The lab checks the task schedule, ownership and simulation state again before copying only changed rendering bytes from the reference. It then checks every captured byte and re-arms release tracking for the current enemy list. A correction counts only after three more live updates in the same round and at least one draw, recorded as `live_resumed`.

Repeated tests track the actual ordered list on each side after every predicted tick. Each constructor must account for one new node at the front. Surviving enemies must keep their generation, owner and relative order, and every missing node must have a matching release. A predicted release can now differ from the reference without changing which storage the original timeline retains. The corrected pass still has to reproduce every original birth and release on the correct tick.

The pressure test supplies no recorded enemy slots to the prediction. The game's own allocator provides fresh storage. `PredictionOnly` and `CorrectionOnly` count distinct allocations, even when both timelines spawn the same number of enemies. Extra allocations remain reserved until the bounded lab exits, with a maximum of 64 (about 1.64 MiB). An enemy created and released within a single tick still fails validation. Different release timings have unit coverage and need further live testing.

The lab also captures secondary ECL scripts, including the linked 16-byte nodes and their 0x1208-byte execution contexts. An untracked script can run ahead and spawn enemies on the wrong tick. Active sprite effects have separate allocations too. For example, a type 5 effect expires when the timer at offset 0xf8 in its 264-byte buffer reaches 20. The lab checks owners and allocation sizes. In the recorded-input tests, changes to the set of scripts or effects require a new capture window.

A delayed effect stores a temporary stack pointer at offset 4 of its 32-byte queue entry and copies the 16-byte payload inline. Both update paths use the copy. The comparison allows different pointer values only in this slot when both refer to the current thread's stack. Effect IDs, timers, parameters and the inline payload remain strict. On resume the original pointer bytes are restored along with renderer scratch data.

### Why a remote player can jump

[HiganRTool's rollback loop](https://github.com/Mako-th/HiganRTool/blob/v1.3.0/src/core/src/rollback.rs#L1516-L1598) reconstructs both players' inputs on each tick. Its [synchronization notes](https://github.com/Mako-th/HiganRTool/blob/v1.3.0/TECHNICAL.en.md#3-3-rollback-netcode) describe running correction after presentation. A direction held too long during prediction can therefore appear as a jump to the corrected position on the next draw. Prism replays player movement along with collisions, shot origins and enemy behavior. It never interpolates simulation coordinates.

A local remote-input test started at frame 518. P1 released right at frame 522. Each extra predicted tick overshot by 4.5 pixels, giving a 22.5-pixel difference at depth eight. All five depths corrected to the original P1 position with the same P2 X and all 30 corrected ticks matched. These are differences in simulation coordinates, not a measurement of onscreen interpolation. A separate run from frame 1616 failed on sprite scale at offset `+0x54`. That field remains under strict comparison.

### Results from local Steam tests

In one firing window from frame 456, every native correction below returned both players to their original X positions and passed the per-tick simulation comparisons. P1 held fire through frame 462 and released it on 463. The two players started with one enemy per side. Each row measures one correction on the same computer, without the original capture, per-tick verification, file I/O, drawing or network overhead.

| Replayed ticks | Compare and rewind (ms) | Native updates (ms) |
| ---: | ---: | ---: |
| 4 | 4.664 | 0.572 |
| 5 | 4.732 | 0.719 |
| 6 | 4.893 | 0.854 |
| 7 | 4.621 | 1.019 |
| 8 | 4.827 | 1.182 |

Earlier lab runs passed an eight-tick correction across two enemy spawns and another with one projectile, three initial enemies, one new enemy and P1 firing. These are short samples. Invalid allocator histories, missing animation slots and prediction-induced allocation changes occurred during testing. The replay lab closes the session on the first unsafe change after rewind. A passing window does not certify a full round or sustained 60 FPS.

An RNG run starting at frame 1887 with ten enemies passed all five depths. Task 42 advanced the second stream on frame 1891 with the same result in every pass. Task 22 updates background sprites and eight overlays. In addition to the mutable stage file and animation array, individual sprites can own buffers containing timers and particle positions. Prism verifies the callback type, exact size and live allocation before saving a buffer. Changed ownership stops replay.

A dual-input test starting at frame 422 exposed a task 22 desync. The four-frame correction passed, then the five-frame repeat consumed random values on frame 423 instead of 424. After including the effect buffers, a fresh run with 21 enemies per side and eleven 2,596-byte effect buffers passed all 30 corrected ticks across depths 4 through 8. Task 22 advanced the second stream on frames 422, 424, 426 and 428. Each repeated frame had identical RNG updates. Another window with four enemies per side and no extra effects also passed all five depths. The original failing match was not recorded in full, so these are independent runs.

The dual-input test also repeated a window from frame 541 with four enemies on each side. Reading each active group once per tick reduced native update time for eight ticks from 6.747 ms to 2.645 ms in these two runs. With grouped reads, rewind plus update took 5.895, 5.975, 6.712, 7.183 and 7.146 ms at depths four through eight. These measurements exclude source capture, state verification, rendering and transport. Neither run measured a full frame budget.

Two more runs failed on frames 691 and 1142. The renderer wraps local angles for some child sprites during drawing. Skipping that work left different rotation words at sprite offset `+0x44` on the first corrected tick. Replay now runs the same bounded sequence of single-precision additions or subtractions for eligible children. Tests reproduce the exact bits of all ten distinct saved angle pairs. The simulation comparison still checks all three local angles. `offline-angles` records only the source frame where wrapping was detected. It never supplies recorded angles to a corrected update. A dedicated rotation test timed out, but the enemy removal trial subsequently exercised 80 angle wraps per tick. That run started at frame 484 with 27 enemies per side. Two enemies were removed at frame 488. All 30 corrected ticks across depths four through eight matched, including the two releases on each pass. This covers removal from the list without establishing the cause of death.

A mixed test with P1 firing and nine bullets on P2's side started at frame 664. The game removed an enemy on frame 666 and constructed another on frame 670. The first two depths covered the removal. Depths six through eight covered both events. All 30 corrected ticks matched. Another mixed trial from frame 935 failed because replay changed the allocation sequence. The lab now logs the task priority, allocator operation, size and serial for such a failure.

A hit test started at frame 1409 with P1 firing and six bullets on P2's side. Predicting P1 right and P2 left kept both players in state 1. Correcting the input caused P2 to enter hit state 4 on frame 1413 in all five passes. The original and corrected life counters stayed at two through frame 1417. All 30 corrected ticks matched. Rewind plus updates took 6.77 to 9.66 ms at depths four through seven, excluding capture, verification, networking and presentation.

In a separate life-loss run, P2 entered hit state on frame 2602. The four-frame replay from 2607 reproduced the deduction from one life to zero on frame 2611, but the comparison failed on bit 16 at background data offset `0x560`. The draw loop clears and sets the visibility flag of a placed background instance at RVAs `0xebc25` and `0xebe09`. Prism now checks the bounds, stride, object IDs and terminator of the placement table before counting a difference in that single bit under `visibility_bits` and `draw_words`. All visibility bits must still match immediately after restoring. Object enable flags remain strict throughout simulation. The old log remains a failed test.

A subsequent Steam run replayed the loss of P2's last reserve life on frame 1964 after a hit on frame 1955. The snapshot at frame 1960 already contained a hit. Both branches deducted the life. All 30 corrected ticks matched across depths four through eight, including one spawn and one removal in the source window. The earlier hit test separately demonstrated a prediction changing the collision outcome.

Two `offline-waves` runs completed 12 corrections each, with 66 matching ticks and 36 verified live draws per run. The first covered 15 spawns. The second covered 12 spawns and four removals. Both exercised placement visibility differences, with eight instances counted across all corrected ticks. Rewind plus corrected native updates ranged from 6.411 to 10.699 ms. This excludes capture, prediction, comparisons, rendering, logging, transport and the checks before resuming. The diagnostic loop deliberately performs extra work and does not establish playable frame rates.

Earlier trials stopped on unexpected enemy allocations during prediction and corrected replay, and on a missing predicted spawn. The two successful wave runs had identical spawn sequences on both branches. Neither of those runs changed the shared script values.

A Steam Lunatic `offline-pressure` run passed 12 corrections at depths four through seven. The game allocated 16 separate enemies on the predicted path and recreated 16 on the corrected one. All 66 corrected ticks matched, followed by 36 verified live draws across the windows. Eleven windows included secondary ECL contexts and two included type 5 effects. Both paths removed the same two enemies. Rewind plus corrected updates ranged from 6.517 to 9.775 ms, excluding capture, checks, prediction and rendering.

In a Steam Lunatic stream run with P1 firing, all 36 corrections completed without a cancellation. There were 198 corrected updates and 108 subsequent live draws. On nine ticks the two paths had different enemy counts. At frame 568 the correction put P2 into state 5 while prediction left P2 in state 1. Both paths retained two lives. The repeat matched through the state change and six windows involving a nonstandard P2 state. The first pass copied about 2 MB per correction from checkpoints of about 22 MB. Restore and replay took 1.74-4.61 ms, and capture through replay took 11.64-15.33 ms on this machine. These timings exclude the rest of the frame. Earlier stream tests also exercised different arrival times for new stage objects and the creation and release of parallel ECL scripts.

## Remaining native work

The read-only observer can sample in the middle of an update. Its captures contain process-local pointers and cannot be used as portable saves. The standalone thcrap probe measures changes around the native update call. Its allocation counters cover only the instrumented call sites on the update thread.

The network lab can rewind a detached constructor slot in a later correction only after excluding the entire retained history and pending releases. It requires the original pre-constructor bytes, unchanged serial, size and allocator family. It assigns the new construction a fresh serial. The same storage limit still applies. Other sprite effects, audio and presentation need further work. The host and guest tests retain corrected history across overlapping windows. The older pulse tests clear history after a whole window is confirmed. The network lab still needs faster checkpoint capture during catch-up. Compare independent forward and resimulated runs through hits, respawns and round changes. Test two separate computers and sustained rounds before enabling online play. Balance profiles need separate in-game tests.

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
