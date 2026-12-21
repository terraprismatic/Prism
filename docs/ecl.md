# TH19 v1.10c script dependencies

Use this when the [first divergence](rollback.md) follows a spirit kill,
clear or card effect. A projectile can be an enemy running a script.
Check the enemy list and its callbacks alongside bullet and laser pools.

## Inspect scripts without loading the patch

Point `$ecl` at a local copy of the
[Th19Balance/th19 directory](https://github.com/SuperChrim/SuperChrim/tree/97fbd93b43105198a5ce0f2fe92ae786dab8f8e6/Th19Balance/th19).
The v1.10c patch selects `pl00_balanceC.ecl` through `pl18_balanceC.ecl`.
The scan skips older `_balanceA` files.

```powershell
$ecl = 'target/chrim/Th19Balance/th19'
python scripts/inspect-ecl.py $ecl --cards
python scripts/inspect-ecl.py $ecl --match 'EtBreakLv|ExAttackOtter|ExtraOtterDeath' --dump
python scripts/inspect-ecl.py $ecl --match 'Wave09|ExtraDeath' --ops
```

`1043[MAMIZOU2]` means the operand contains that card key.
`--dump` shows script times, numeric opcodes and operands. The arrows denote embedded
names, including deferred callbacks. A name alone cannot establish that a
branch executed or which file supplied a routine. [Priw8's tutorial](https://priw8.github.io/#b=ecl-tutorial/&p=1)
explains the model using an earlier game. Treat opcode semantics as
provisional until checked against TH19.

## Shared behavior to test

* `default_balanceC.ecl` references `MAMIZOU2` in `Ecl_EtBreakLv2`,
  `Lv3` and `Lv4`. The same key occurs in attacks in player files
  09, 14, 15 and 16. Player 16 references `DecSpiritCount` through
  opcode 550. Test a clear across a rewind with those enemies alive.
  Compare the enemy list, callback effects and spirit count, including the
  next update. Removing only projectiles would miss enemy-owned effects.
* Player files 10, 11 and 12 reference otter, wolf and eagle routines.
  Their enable paths reference `BITEN2`, `ENOKO2` and `CHIYARI2`
  respectively. All three disable paths reference `ORIN2`. The three death
  paths reference `ExtraDeath`, which references `ExtraDeathFunc`.
  Test one kill through rollback and verify exactly one reward and the
  next wave on that side. The precise reward calculation remains open.
* [The native patch](https://github.com/SuperChrim/SuperChrim/blob/97fbd93b43105198a5ce0f2fe92ae786dab8f8e6/Th19Balance/th19.v1.10c.js)
  separately changes hitbox size, charge speed, aura size and bomb
  duration. The patch also replaces shot data. A script-only fingerprint
  cannot establish compatibility. The private trial requires stock v1.10c.

## Prism boundary

* `unsupported_attack` identifies a native priority 29 object. Read
  `side` (0 for P1), `controller_rva`, `class_rva` and `size` against
  [the attack layouts](../crates/th19/src/stage/replay/attacks.rs).
  An ECL name such as `ExAttackWolf` does not identify the allocation.
  For a new class, trace its constructor, list insertion and vtable slot
  `+0x14` through the final free. Aunn uses a separate free at RVA
  `0x13f0e6` even though its allocation size matches Seiran's.
  In full logs, check `worlds[].attacks` for both a rise and a fall on
  the affected seat. A successful run with zero attacks never exercised
  this path. Check `enemies` separately for scripted effects.
* The enemy snapshot includes its embedded context. [Parallel contexts](../crates/th19/src/stage/replay/ecl.rs)
  have separate allocations. Trial checks follow their linked order and
  compare subroutine index and instruction offset. Equal cursors can
  still hide differing locals, timers or external counters.
* A parallel context and node can start and finish between snapshots.
  [Allocation tracking](../crates/th19/src/stage/replay/spawns.rs) checks
  the context then node release order and the node's context pointer.
  Laser pairs free in the opposite order. Neither path reuses freed bytes.
* [Card capture](../crates/th19/src/stage/replay/world.rs) saves the
  equipped object separately from its manager. The 39 starting slots
  have two allocation sizes and the classes are not in numerical order.
  Startup checks the actual class and owner. A matching class cannot
  prove every downstream effect was restored.

Compact logs cannot show individual script operands or payouts. For a
repeat use full logs on both seats, then narrow instrumentation to the
first differing enemy generation and callback. Compare values and
dispatch order across processes. Heap addresses are local.
