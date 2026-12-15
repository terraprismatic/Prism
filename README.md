# Prism for Touhou 19

Prism is a Windows development preview of a rollback netplay tool for Touhou 19. This build identifies installations, compares thcrap profiles, and connects two players for a compatibility check. Playable matches are pending deterministic save, restore, and frame stepping in the actual game.

## Try the compatibility checker

1. Open `prism-netplay.exe` and choose the folder containing `th19.exe`.
2. Select **Stock** or an installed thcrap profile. Prism hashes the executable, data archives, patch engine, and ordered patch files. It shows **Th19Balance** and **Th19BalanceTest** separately.
3. Run `prism-room-server.exe` for a local check with two launchers. Use the same `ws://127.0.0.1:7341/v1/signal` address in both. Click **Host room** in one launcher and copy its code into the other launcher. For remote players, use the same `wss://` signaling endpoint on both machines.

You can also export two manifests and open either one in the other launcher. Exported manifests contain fingerprints and patch IDs. Local install paths are excluded.

## Build and test

Use Rust 1.91 or newer and the Visual Studio C++ build tools with x64 and x86 support.

```powershell
rustup target add i686-pc-windows-msvc
cargo test --workspace --all-targets
cargo run
```

`scripts/package.ps1` builds the Windows launcher, compatibility CLI, signaling server, and 32-bit thcrap probe and writes `dist/Prism-preview-win64.zip`. You supply your Touhou 19 and thcrap files.

### Command-line checks

```powershell
prism-check profiles 'C:\Games\Touhou19'
prism-check inspect 'C:\Games\Touhou19' 'lang_en-Th19Balance'
prism-check compare .\local.json .\peer.json
```

### Rollback diagnostics

Start Steam or standalone v1.10c normally and enter a local human vs human Versus round. In PowerShell, run the following for a 15-second sample.

```powershell
prism-check observe (Get-Process th19).Id 15
```

The observer opens a read-only handle, checks the executable hash and live instructions, then samples the two players, inputs, match globals, round, task data and four RNG words. It keeps eight adjacent changes and periodically verifies both endpoints by undoing and reapplying those changes in private memory. A frame gap, pause or incompatible layout breaks the history. A successful audit covers only the sampled regions. External sampling can catch an update in progress, and these regions omit dynamic entities, allocation lifetimes and presentation state. No game memory is restored.

Move both players and hold/release buttons during observation. After sampling, two local GGRS peers replay the input and ordinary player movement with a three-tick packet delay and zero local input delay. An optional last argument sets the simulated one-way packet delay from 1 through 8 ticks. For example, `prism-check observe (Get-Process th19).Id 15 8` exercises the prediction limit. Each segment starts with a captured checkpoint. The peers then advance from held-button masks alone. The final JSON includes `ggrs_replay`.

* `confirmed_frames` counts input frames checked on both peers, including the device and gameplay timers. `movement_frames` counts frames checked for position, velocity, direction, focus, speed and the 33-position trail.
* `peer_rewinds` counts corrections across both peers. A trace with no corrections does not exercise rollback. The two mismatch counters count confirmed frames where either peer disagrees with the game.
* `excluded_samples` includes starting checkpoints and unsupported inputs. Pauses, gaps and movement coverage changes split the trace. When either player leaves ordinary movement, including during a hit or respawn, the observer counts `input_only_frames` and starts from a fresh checkpoint when movement resumes. Other scripted changes can cause mismatches. A zero frame count means the corresponding check did not run.

This is a partial replay. It cannot yet resimulate enemies, projectiles, attacks, collisions, RNG progression or round transitions. A successful movement test does not enable online matches.

For a separate stage restoration test, run `prism-check stage (Get-Process th19).Id 10` during local human Versus. This reads roughly 20 MB per frame. It builds a private copy of the stage, rewinds selected eight-frame windows and verifies each recorded state as it catches up. It also recomputes inputs and ordinary movement starting from the rewound bytes. The test fails if no complete window was available or a comparison diverges. See [rollback verification](docs/rollback.md) for coverage and limitations.

For standalone v1.10c, `prism-check rollback-layout GAME_FOLDER` checks the on-disk calls. Use `prism-check probe GAME_FOLDER PROFILE PRISM_TH19.dll STAGE_PARENT` with a thcrap profile to prepare a separate directory and launch it. The module records input polls, update and draw boundaries, selected allocation calls and up to 120 Versus update samples in `prism-probe.jsonl`. Close the staged game before removing its directory.

The experimental `stage-probe` command is for offline development on stock **standalone** v1.10c. It temporarily changes selected player and enemy data inside the staged game. It can terminate that game if it cannot verify restoration. It has been tested with private buffers only. See the [probe details](docs/rollback.md#standalone-restore-probe) before use.

## Host a signaling endpoint

Run `prism-room-server` behind a TLS reverse proxy and give both players the `wss://YOUR_HOST/v1/signal` URL. The server binds to `127.0.0.1:7341` by default. Set `PRISM_BIND` to select a different address.

Set `PRISM_STUN_URL` to a reachable STUN server. For relay fallback, configure coturn using [deploy/turnserver.conf.example](deploy/turnserver.conf.example), then set `PRISM_TURN_URLS` and `PRISM_TURN_SECRET` in the signaling server's environment. Use the same secret as coturn. Expose TURN's listening port and relay range on the TURN host. The room server issues short-lived credentials to each participant. A room code expires after 15 minutes.

For Caddy, use `reverse_proxy 127.0.0.1:7341` inside a site block for your signaling hostname. The service exposes `/healthz` for a liveness check.

## Implementation references

Prism uses GGRS for prediction and rollback. The executable catalog comes from thcrap’s version database. HiganRTool and Junowen document the behaviors of the Touhou 9 and Touhou 19 tools that informed Prism's design. [GGRS](https://github.com/gschup/ggrs) [thcrap version database](https://raw.githubusercontent.com/thpatch/thcrap-tsa/master/base_tsa/versions.js) [HiganRTool](https://github.com/Mako-th/HiganRTool) [Junowen](https://github.com/progre/junowen)
