# Prism for Touhou 19

Prism is a Windows development preview. The standard launcher connects two players, negotiates Versus rules and runs an input and movement test over WebRTC.

**[Private v1.10c trial](docs/private-trial.md)** — The separate `prism-versus.exe` test build connects two native v1.10c games over WebRTC for a first-to-two match. Stock Steam and standalone v1.10c can play each other. Prism navigates to character select. Both players choose in TH19 using their P1 controls. Tap the arrows to choose any of the 19 characters, hold focus and tap left or right to choose any starting card, and press shot to confirm. Prism checks the installations, adapter builds, character and equipped card classes, agrees on the delay and each round's seed, and compares confirmed gameplay hashes. All 39 starting slots are selectable. Character and card combinations remain experimental. See [replay diagnosis](docs/rollback.md) and [ECL research](docs/ecl.md).

Click **Host room** and **Copy code**, then send the code privately. Your friend pastes it and clicks **Join room**. Wait for **GO!** in the game. Use **Display** to change resolution or fullscreen. Each player can use a different display mode. The game shows the start cue, input delay and peak rollback depth at the bottom left.

The [offline development module](docs/rollback.md#two-independent-games) can run two Steam v1.10c games side by side, synchronize their round seed, simulate delayed inputs and compare confirmed gameplay after native rollback. A third, independent game can replay the same inputs on time to check the result. The tests use scripted controls, close the games afterward and stay out of the preview package.

## Try a room

1. Use the launcher and room server from the same release. This preview uses protocol 3. Both peers exchange a neutral startup frame before applying input delay. Older peers are incompatible. Run `prism-room-server.exe` for a local test with two launchers on `ws://127.0.0.1:7341/v1/signal`. Remote players need the same hosted `wss://` endpoint.
2. Open `prism-netplay.exe`, choose the folder containing `th19.exe`, select Stock or a thcrap profile and enter your player name. Prism checks the executable, archives, patch engine, settings and ordered patch contents. Th19Balance and Th19BalanceTest are distinct.
3. Expand **Host rules** to edit difficulty, time limit, wins required, ability cards, lives and barrier settings. Both sides confirm the host's settings and the requirement for all 19 characters over the peer link. Guests can export the agreed rules. This agreement describes the intended match. Use the separate running-game check below to compare the actual settings.

| Option | How to connect |
| --- | --- |
| Private room | One player hosts, the other joins using the same name or code. Names ignore ASCII case and surrounding spaces. Leave the field blank when hosting for a random code. Short names are guessable. |
| Public rooms | Host publicly or choose a waiting opponent. The list refreshes every three seconds and shows name, build, patch, and rules. Incompatible rows are disabled. Filled, expired and cancelled rooms disappear. |
| Quick match | Picks a random compatible public listing with identical rules, or hosts publicly if none match. Simultaneous searches can both become hosts. |

The signaling server sees room codes. Public listings also share the host name, rules, executable fingerprint, balance label and a digest of the installation manifest. The players recheck full manifests over WebRTC. Installation paths stay local. Ping is measured after connecting. There are no spectators in this build.

## Connection test and delay

Compatible peers automatically exchange generated inputs. The launcher shows peer RTT, maximum rollback depth over the last second, local delay, simulation updates per second and waits. The display measures the connection test. It cannot measure native rendering FPS. The game is optional for this test.

**Auto** uses the fourth fastest of five setup round trips. It estimates one-way travel in 60 Hz frames, rounds up, subtracts four frames for prediction and clamps the result to 0-9. This keeps four more prediction frames in reserve for jitter. Set delay manually before connecting or during the test. GGRS fills repeated inputs when increasing delay and can drop inputs when lowering it. Returning to Auto restores the original recommendation.

## Checking a running game

Start a local human vs human v1.10c round in the selected installation. Pausing is fine. Click **Check and share local Versus status** on each launcher. Only the result is sent. The peer report is self-reported, and both checks are snapshots. Repeat after changes. These checks read the executable, layout, active rules and roster. They cannot attest to the actual loaded patch stack. Use the CLI to select a specific PID when multiple instances are running.

```powershell
prism-check versus (Get-Process th19).Id .\prism-rules.json
prism-check benchmark
```

Export the JSON from **Host rules** or a compatible connection. The first command reports the active rules and exits unsuccessfully for a mismatch, locked characters or an unsupported round. The benchmark checks 4-7 frame corrections on two local GGRS peers. See [rollback verification](docs/rollback.md) for scope.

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

To inspect an unverified matchup on clean Steam v1.10c, run
`./scripts/run-lab.ps1 -Loader PATH -Mode cpu -RosterSurvey -RosterCharacters 6,2`.
The offline CPU duel reports the native character fields, attack controllers,
and observed attack, bomb and laser allocations. Use `-RosterUpdates` to
bound the run. A survey checks object layouts and leaves rollback verification
to the paired trials.

The experimental `stage-probe` command is for offline development on stock **standalone** v1.10c. It temporarily changes selected player and enemy data inside the staged game. It can terminate that game if it cannot verify restoration. It has been tested with private buffers only. See the [probe details](docs/rollback.md#standalone-restore-probe) before use.

On **Steam v1.10c**, the separate [offline rollback lab](docs/rollback.md#committing-late-inputs-to-a-live-match) can apply simulated late movement and fire to a running local match and check that the game continues from the correction. The standard preview package excludes this experimental module.

Build the [private trial](docs/private-trial.md) with `./scripts/package-versus.ps1 -LoaderSource path/to/junowen` using the pinned checkout and compiled loader described in the guide. The script checks the exact loader digest and includes the loader source and license. Each trial ZIP in `dist` includes its short Git revision in the filename. Builds with local changes add a `-dirty` suffix. Rebuilding the same revision and suffix replaces that ZIP. `BUILD.txt` records the full revision. After a trial, compare logs with `python scripts/verify-versus.py 1234567890abcdef-logs-host.zip 1234567890abcdef-logs-guest.zip --export controls.json`. Replace the sample ID with the shared match ID from the two filenames. The export contains the seed, rules, delay and verified input prefix. Interrupted runs return a failure status even if that prefix matches.

## Verify a private room

The trial exchanges encrypted WebRTC descriptions through a [Magic Wormhole mailbox](https://magic-wormhole.readthedocs.io/en/latest/server-protocol.html) over WSS. The room code contains a fresh random key. The service sees connection metadata. Game packets travel between players. Both players can still set `PRISM_SIGNAL_URL` to use a separate Prism room server with TURN.

With Steam selected as the default and the game closed in windowed mode, run `prism-versus.exe --room-test "PATH_TO_STANDALONE_FOLDER"` to test stock cross-play. It pairs through the live service, launches both installations and simulates 75 ms of additional input latency each way for a short bot round. A successful result checks local gameplay and real room setup. It cannot establish connectivity across two home routers.

Use `--controls-test` with the same path to exercise the two human seats. Hold a direction through GO, then focus the other game to test its P1 bindings. The verifier reports the first movement on each side. The private trial now starts at round frame 90. Offline lab recordings still start at 420. Check the exported `frame` before replaying inputs.

## Host a signaling endpoint

Run `prism-room-server` behind a TLS reverse proxy and give both players the `wss://YOUR_HOST/v1/signal` URL. The server binds to `127.0.0.1:7341` by default. Set `PRISM_BIND` to select a different address.

Set `PRISM_STUN_URL` to a reachable STUN server. For relay fallback, configure coturn using [deploy/turnserver.conf.example](deploy/turnserver.conf.example), then set `PRISM_TURN_URLS` and `PRISM_TURN_SECRET` in the signaling server's environment. Use the same secret as coturn. Expose TURN's listening port and relay range on the TURN host. The room server issues short-lived credentials to each participant. A room code expires after 15 minutes.

For Caddy, use `reverse_proxy 127.0.0.1:7341` inside a site block for your signaling hostname. The service exposes `/healthz` for a liveness check.

## Implementation references

Prism uses GGRS for prediction and rollback. The executable catalog comes from thcrap’s version database. HiganRTool and Junowen document the behaviors of the Touhou 9 and Touhou 19 tools that informed Prism's design. [GGRS](https://github.com/gschup/ggrs) [thcrap version database](https://raw.githubusercontent.com/thpatch/thcrap-tsa/master/base_tsa/versions.js) [HiganRTool](https://github.com/Mako-th/HiganRTool) [Junowen](https://github.com/progre/junowen)
