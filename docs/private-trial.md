# Prism Versus | Private v1.10c trial

One experimental round of Touhou 19 v1.10c for two trusted players.
The host plays Reimu on the left. The guest plays Marisa on the right.
Both players use their own normal P1 controls. Lunatic, 300 seconds,
two lives per player, all cards and manual barriers are fixed for this trial.

## Before connecting

1. Both players need the same stock v1.10c edition, either standalone
   on both PCs or Steam on both PCs. Prism checks the exact executable
   and game archives. Modified and unpacked builds are unsupported.
2. Run TH19 once and configure your P1 controls.
   Close TH19. Steam players should also sign in to Steam.
   Leave the game directory free of d3d9.dll and the modules folder.
   Use a clean install if you have Junowen or another loader installed.
   Do not run through thcrap. The balance patch is unsupported here.
3. Extract the SAME trial zip into a writable folder outside the game
   folder on each PC. Run prism-versus.exe. When prompted, press Enter
   for the default Steam installation or type B and press Enter to
   select the folder containing th19.exe. Without a default installation,
   Prism opens the folder picker automatically. Check the detected edition.
4. Check the displayed mode. Press D to change it in TH19's custom.exe.
   Uncheck "Ask each startup time", set Frame skip to 0 for 60 FPS and
   choose Save and Close. Prism reads the saved settings again.
   These settings also apply to games you start outside Prism.
5. Keep the console open until Prism finishes cleanup. A normal test
   temporarily installs th19loader and the Prism module. Prism checks
   the executable and game data before play. It never edits th19.exe.

## Display choices

Each player chooses independently. You can use different resolutions
and one player can use fullscreen while the other plays in a window.

- Windowed supports 640x480, 960x720, 1280x960, 1920x1440 and 2560x1920.
- Fullscreen offers 640x480, 960x720 and 1280x960 on compatible displays.
- Borderless offers DOT by DOT and maximized. Try borderless if exclusive
  fullscreen switches monitors or the monitor rejects a resolution.

Test your preferred mode in TH19 before connecting. Avoid Alt+Enter and
switching windows during a round. A display reset can interrupt play.

## Connect privately

1. One player enters H and presses Enter again for Auto delay. The host
   can instead enter 0 through 9. The other player enters J.
2. Host sends the newly created Prism-offer-....txt to the guest.
   Guest saves it, presses Enter in Prism and chooses the received file.
3. Guest sends the newly created Prism-answer-....txt back promptly.
   Host saves it, presses Enter in Prism and chooses that answer.
   Use a private channel. These files contain connection credentials and
   network addresses. Never post them or include them with game logs.
   Delete both files after the attempt. Use new files for each retry.
4. Prism starts TH19 automatically once both players agree. Leave all
   buttons released and let the menus navigate by themselves. Keep the
   game focused. Wait for GO! at the bottom left of the game after the
   neutral intro. P1 means Reimu and P2 means Marisa. DELAY is your
   agreed input delay in frames. ROLLBACK shows your peak rewind depth
   in frames, updated every 60 game updates.
   The extra device poll adds about one frame even at delay zero.
   Do not pause, change focus, skip menus or try to start another round.
5. The game closes after a confirmed knockout or the trial limit of
   18,000 input updates plus a short confirmation period. Cut-ins count
   toward that limit. A transition, crash, disconnect, unsupported object
   or desync can also end the test early. Only a final verified count and
   a successful game log indicate a completed trial. Relaunch for a rematch.

## If something goes wrong

- The launcher shows network round trip, input delay, peak rewind and
  confirmed updates. Save the newest logs subfolder on BOTH computers,
  even if the game closes early. It includes session.txt and a JSONL
  game trace with inputs, RNG, selected gameplay fields and timings.
  Share only that subfolder. It can help reproduce a desync.
- Direct mode uses Google STUN by default and requires no Prism server.
  Some routers block direct connections. If it fails, start a fresh
  invite. A separately hosted Prism room server with TURN can provide
  a relay. Set PRISM_SIGNAL_URL to its wss endpoint on both PCs, then
  enter the same private room code. No relay is bundled.
- PRISM_STEAM can point to the Steam folder. PRISM_TH19 can point to
  the game folder. PRISM_STUN_URL can override the default STUN URL.
- If the launcher itself is interrupted, close TH19 before restarting.
  Check the selected game folder. Move the trial's d3d9.dll and modules
  folder to a backup folder if left behind. Verify the DLLs match the
  extracted th19loader.dll and th19_prism.dll before moving anything.
  Keep unrelated files intact. The JSONL logs may still be in modules.
- For a short two-window test without a friend, run
  prism-versus.exe --local-test
  Use windowed or borderless mode so both games can render on one PC.
  Set PRISM_TH19 to your standalone folder if Steam is also installed.
  This uses automated inputs and 75 ms extra one-way input latency.

## Included loader

The unmodified th19loader by Progre is distributed with its GPL license
and corresponding Junowen source archive at revision
db097d8898623283d48a820acc121303cd60f8dc.
From that source directory use cargo build --locked --release -p th19loader
with the i686-pc-windows-msvc target installed. The archive is included
for source access. You do not need to unpack it to play.
