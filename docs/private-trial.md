# Prism Versus | Play a friend

Both players need the same Prism ZIP and clean TH19 v1.10c. Steam and
standalone can play together. Junowen, thcrap and the balance patch are
unsupported in this trial. Check the build ID in BUILD.txt if unsure.

1. Close TH19. Extract Prism outside the game folder and open
   prism-versus.exe. Sign in to Steam if applicable. Choose Game folder
   if needed. In Display, set frame skip to 0 and turn off the startup
   prompt. Different resolutions are allowed.
2. Host selects Host room and Copy code. Send the code privately.
   Guest pastes it and selects Join room. The host can leave delay on
   Auto or choose 0 to 9 frames. If the direct connection stalls, leave
   both launchers open for up to two retries with the same code.
3. Focus TH19 and let Prism navigate. Both players use their own P1
   controls. Host plays P1 and guest plays P2. Tap arrows to choose a
   character. Hold focus or Shift and tap left or right to change cards.
   Tapping focus alone advances one slot. Press shot to confirm or bomb
   to undo before both players confirm.
4. You can hold a direction during WAIT. Play starts at GO. Keep TH19
   focused between rounds. The winner can move for another second
   after a knockout. Leave Prism open until cleanup finishes.

All 19 characters and 39 starting card slots are selectable. Some
combinations can still stop the match. Picks stay fixed for the match.
The trial uses Lunatic, two lives, 300 seconds per round and first to
two wins. The roster unlock and rules apply to this session. For a
rematch, create a new room.

## Experimental arena builds

A build ID ending in `-arena` uses a 512-slot enemy pool (about 13 MiB
per game), with native allocation when full. It compares checkpoint pages
in place and shares the zeroed starting image of arena enemies. No setup
flags are needed. A loading animation uses a separate random stream to
avoid changing gameplay when one PC loads more slowly. Later rounds can
have different waves from older builds. Use the same ZIP on both PCs.
If a match stops, keep both logs.

## Optional 4 GB copy

With stock standalone v1.10c selected, choose **4 GB copy** and pick a
destination with about 675 MB free. Prism selects a new TH19-4GB folder
and leaves the original installation alone. Use Game folder to switch
back. The copy allows more virtual address space on 64-bit Windows.
It may help with memory exhaustion. It does not raise the frame rate
or remove Prism's object limits.

Your opponent can use Steam, standalone or the same 4 GB edition.
Steam installs cannot be converted by this option. An existing standalone
4 GB install also works if its executable matches and its folder is clean.
Keep Junowen and other modules out of the selected folder.

## If something goes wrong

- A DESYNC warning marks the first differing update in a round. You
  can keep playing, but the match remains unverified even if the states
  agree again. Different inputs or scores, unsafe rollback and lost
  connections can stop play. Timeouts and simultaneous knockouts can
  also end the trial early.
- Click Open logs on each PC. Share both ZIPs with the same ID, such as
  1234567890abcdef-logs-host.zip and 1234567890abcdef-logs-guest.zip.
  Include the round and what happened just before the problem. Keep the
  whole ZIP. The inputs file alone cannot verify game state.
- If setup failed before a match ID appeared, share the corresponding
  attempt-ID-session.txt from each PC. The attempt IDs are local.
- For a detailed repeat, set PRISM_FULL_LOG=1 on both PCs before launch.
  Either player can set PRISM_STRICT=1 to stop on the first mismatch.
  Remove the variables to return to the defaults.
- If Prism was interrupted, close TH19 before restarting. Check for
  leftover d3d9.dll and modules in the game folder. Back up any JSONL
  logs. Only move files you verified belong to the trial by comparing
  them with th19loader.dll and th19_prism.dll. Keep unrelated files intact.

## Delay and connectivity

The HUD shows your side, input delay and peak rollback over 60 updates.
The input indicators include predictions. U/D/L/R are directions, S is
shot, C charge, B bomb and F focus. Auto estimates one-way travel from
the host's setup ping and reserves four frames for rollback. A zero
delay setting can be normal even around 130 ms round trip.

The host waits up to 15 minutes for a guest. Prism uses the public Magic
Wormhole mailbox for encrypted setup, Google STUN for address discovery
and direct WebRTC for gameplay. Your opponent can see your network
addresses. Some networks block direct connections. If you have a Prism
room server with TURN, set PRISM_SIGNAL_URL to its wss endpoint on both
PCs. PRISM_TH19, PRISM_STEAM and PRISM_STUN_URL override local defaults.

## Included loader

The unmodified th19loader by Progre is distributed with its GPL license
and corresponding Junowen source archive at revision
db097d8898623283d48a820acc121303cd60f8dc.
From that source directory use cargo build --locked --release -p th19loader
with the i686-pc-windows-msvc target installed. The archive is included
for source access. You do not need to unpack it to play.
