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
