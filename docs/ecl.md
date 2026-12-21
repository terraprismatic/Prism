# TH19 v1.10c script dependencies

Run `python scripts/inspect-ecl.py PATH --cards` against the
[Th19Balance/th19 directory](https://github.com/SuperChrim/SuperChrim/tree/97fbd93b43105198a5ce0f2fe92ae786dab8f8e6/Th19Balance/th19).
The scan skips the older `_balanceA` files. At this revision it reads
43 files and 608 subroutines. 36 routines contain card identifiers on
opcode 1043. This counts routines, not distinct cards.

Use `--match 'EtBreakLv|ExAttackOtter|ExtraOtterDeath' --dump` to see
instruction times, numeric opcodes and operands. The arrows denote embedded
names, including deferred callbacks. A name alone cannot establish that a
branch executed or which file supplied a routine. [Priw8's tutorial](https://priw8.github.io/#b=ecl-tutorial/&p=1)
explains the model using an earlier game. Treat opcode semantics as
provisional until checked against TH19.

## Shared behavior to test

* `default_balanceC.ecl` checks `MAMIZOU2` in `Ecl_EtBreakLv2`,
  `Lv3` and `Lv4`. The same key occurs in attacks in player files
  09, 14, 15 and 16. Player 16 references `DecSpiritCount` through
  opcode 550. Test a clear across a rewind with those enemies alive.
  Compare the enemy list, callback effects and spirit count, including the
  next update. Removing only projectiles would miss enemy-owned effects.
* Player files 10, 11 and 12 reference otter, wolf and eagle routines.
  Their enable paths reference `BITEN2`, `ENOKO2` and `CHIYARI2`
  respectively. All three disable paths check `ORIN2`. The three death
  paths reference `ExtraDeath`, which references `ExtraDeathFunc`.
  Test one kill through rollback and verify exactly one reward and the
  next wave on that side. The precise reward calculation remains open.
* [The native patch](https://github.com/SuperChrim/SuperChrim/blob/97fbd93b43105198a5ce0f2fe92ae786dab8f8e6/Th19Balance/th19.v1.10c.js)
  separately changes hitbox size, charge speed, aura size and bomb
  duration. A script-only fingerprint cannot establish compatibility.

## Prism boundary

`stage/replay/ecl.rs` captures parallel contexts through each enemy's
linked list. The embedded context travels with the enemy snapshot.
Use that shared capture path for scripted actors regardless of appearance.
For a correction test, compare the corrected branch against on-time inputs
using the same seed, selections and patch settings. Compare logical state
and list order across processes, never raw pointers. A matching script
name does not prove that external counters or native card objects are in
the snapshot. Keep the native ownership checks until those tests pass.
