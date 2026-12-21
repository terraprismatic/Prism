# Prism Versus | Play a friend

1. Both players close TH19, extract the same zip and open prism-versus.exe.
   Match the build ID in the ZIP name or the first line of BUILD.txt.
   Use clean v1.10c. Steam and standalone can play each other.
   If needed, choose Game folder once.
2. Host clicks Host room, then Copy code. Send the code privately.
3. Guest pastes the code and clicks Join room. Both games start
   automatically. Focus TH19 and wait for character select.
   If the direct connection stalls, leave both launchers open. Prism
   retries twice with the same code before asking you to reconnect.
4. Use your usual P1 controls in TH19. The host controls P1 and the
   guest controls P2. Tap the arrow keys to move around the character grid.
   Hold focus and tap left or right to change cards, or tap focus on its
   own to step through them. Shift also works as focus on this screen.
   Press shot to confirm. You can
   undo with bomb until both players confirm. You have about three minutes.
5. Prism checks both choices and starts the round. You can hold a
   direction during WAIT. Play begins at GO!

Prism unlocks the roster for the session and uses the All ability cards
rule. All 19 characters are selectable. Reimu and Marisa have the most
rollback testing. Other characters are experimental and an unfamiliar
attack or bomb may stop the match. All starting cards are selectable. New combinations are experimental. Card 1 is the original trial default. Each
player controls only their own selection. The picks stay fixed for the
match. First to win two rounds on Lunatic, 300 seconds and two lives per round.
Your saved rules stay unchanged. TH19 closes after the test. For a rematch, make a new room.

## Desync warnings

Friend matches keep running when confirmed game states differ. DESYNC shows
the first affected update in the round. The warning stays visible even if
the states agree again. Check the session log for changes in the affected systems and recoveries. Later differences can be consequences of the first.
A match with a warning is unverified, even when both games finish.

Prism still stops for inconsistent controls, a different knockout or score,
unsafe rollback, or a lost connection. Automated tests use strict mode.
For a strict friend test, either player can set PRISM_STRICT=1 before
launching Prism. This stops both games at the first mismatch.

## Sharing logs

After the match, click Open logs to select your ZIP in Explorer. Share
1234567890abcdef-logs-host.zip and 1234567890abcdef-logs-guest.zip. The ZIPs
contain the compressed match log, input replay, and session log. The
session log includes the build ID and launcher messages. If setup fails
before the match ID is agreed, look for attempt-ID-session.txt.

Use `--pacing` with `scripts/verify-versus.py` to report update timing per
round and compare long intervals with and without a preceding rewind.

The smaller ID-inputs-ROLE.jsonl.gz file records each round's starting data and
confirmed input pairs in P1, P2 order. This is a replay data file for
analysis. It cannot verify world states or play directly in TH19.
The diagnostic log also includes timings, corrections, player positions
and a fingerprint per update. For detailed component hashes, set
PRISM_FULL_LOG=1 on both PCs before launching. Use the same log detail
on both sides when comparing files.

## More details

- Keep TH19 focused and let Prism navigate. The in-game display shows
  your side, input delay and peak rollback depth over 60 updates.
  The 1 and 2 indicators show the inputs used by the simulation,
  including predictions. U/D/L/R mean direction, S shot, C charge,
  B bomb and F focus. A dash means neutral.
  Auto delay is the default. The host can pick 0 to 9 frames.
  Auto estimates one-way travel from the host's setup ping and budgets
  four frames for rollback. Zero delay is expected up to about 133 ms
  round trip. The header in both logs records the host's ping in
  microseconds, the selected delay and whether Auto was used.
- Display opens the game's settings. Turn off "Ask each startup time"
  and use frame skip 0. Both players can choose different display modes.
- Steam users should be signed in. Extract Prism outside the game folder.
  Use a clean game without Junowen, thcrap or the balance patch.
  Prism temporarily installs the loader and adapter and removes them
  after TH19 closes. Leave Prism running through cleanup.
- After a knockout, both games verify the score. The winner can move
  and focus for another second during the finish, including on match point.
  Leave TH19 focused through the transition to the next round. The trial
  supports knockout wins. A simultaneous knockout, timeout, disconnect
  or unverified game state may stop the match early. Look for a verified
  count in Prism. A watchdog limits each round to 36,000 updates,
  including cut-ins.
- The code expires in 15 minutes. Share it only with your opponent.
  Prism uses the public Magic Wormhole mailbox service for encrypted
  connection setup, Google STUN for address discovery and direct WebRTC
  for gameplay. Your opponent can see your network addresses.
  No invitation files are needed. Some routers block direct connections.
- A separately hosted Prism room server with TURN can provide a relay.
  Set PRISM_SIGNAL_URL to its wss endpoint on both PCs to use it.
  PRISM_TH19, PRISM_STEAM and PRISM_STUN_URL override local defaults.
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
  For a longer test, use prism-versus.exe --match-test. The automated
  players take turns leaving one side idle to exercise round changes.
- With two separate installs, use
  prism-versus.exe --controls-test "path to second game folder"
  to test real P1 controls with the same simulated latency. Both windows
  launch on this PC. Focus each game in turn and confirm its pick.
  Focus the game you want to control and move at GO!
  This test runs for five seconds of input and uses the room service.

## Included loader

The unmodified th19loader by Progre is distributed with its GPL license
and corresponding Junowen source archive at revision
db097d8898623283d48a820acc121303cd60f8dc.
From that source directory use cargo build --locked --release -p th19loader
with the i686-pc-windows-msvc target installed. The archive is included
for source access. You do not need to unpack it to play.
