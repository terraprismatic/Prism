# TH19 v1.10c script dependencies

Use this when the [first divergence](rollback.md) follows a spirit kill,
clear or card effect. A projectile can be an enemy running a script.
Check the enemy list and its callbacks alongside bullet and laser pools.
The [native rollback audit](native-rollback.md) connects the script index
to task callbacks, RNG consumers and allocation lifetimes.

## Start with the stock game

[Priw8's tables](https://priw8.github.io/#s=modding/ins) are useful for the
VM, parameter masks and earlier games. The [maps](https://github.com/Priw8/eclmap/tree/master/eclmap)
end at TH18.5. Use a [TH19-capable build of thtk](https://github.com/thpatch/thtk/blob/917a3d3858850f01276b7fb5b9327e2c24d27d5b/thecl/thecl10.c#L1044-L1081)
for operand formats. Its table stops at 1040. Stock 1041 and 1042
both take an integer, as confirmed in the executable.

With `thdat`, `thecl` and `thstd` on the Git Bash path, extract into a
fresh local directory. Keep the scripts and dumps out of Git.

```bash
dat='udoalg v1.10c/th19.dat'
dir=target/stock19
mkdir -p "$dir"
thdat -l19 "$dat" > "$dir/list"
thdat -x19 -C "$dir" "$dat" $(awk '/\.(std|ecl) /{print $1}' "$dir/list")
python scripts/inspect-ecl.py "$dir" --audit
python scripts/inspect-ecl.py "$dir" --opcode 1037
thecl -d19 "$dir/wave09.ecl" "$dir/wave09.txt"
thstd -d19 "$dir/world09.std" "$dir/world09.txt"
```

The stock corpus has 43 ECL files, 530 routines and 169 distinct opcodes.
The [dispatch catalogue](ecl-dispatch.md) maps each opcode to its native
entry and each character to its attack factory, initializer and release.
Counts are static sites. A single instruction in a loop can create many
objects, and a branch may never run.

## Trace an enemy script mismatch

* **Next wave.** All 22 wave files read `-9889`. At RVA `0xfda8d` TH19
  walks that seat's priority 35 list and counts enemies with bit 28 set
  at `enemy + 0x63a0`. Instruction 1039 writes this bit. In `Wave09Loop`
  a positive count delays return. Compare the flagged survivors on the
  same seat across peers. Counting every enemy includes unrelated effects.
* **Offsets.** RVA `0x1058b0` adds `0x1230` to the enemy before dispatch.
  The handler's `+0x516c/+0x5170` are therefore `enemy + 0x639c/0x63a0`.
  1041 sets or clears bit 29 of the second word in EX routines and 1042
  controls bit 23 in `GhostPure2` variants. 1028–1033 write six words
  at `enemy + 0x6340`. The full enemy is already in each checkpoint.
* **Timing.** The primary clock, subroutine and byte offset start at
  `enemy + 0x10` (RVAs `0x11183` and `0x1687e6`). Compare these before
  looking for a missing spawn. The `ecl` digest also includes the flag
  and parameter words above and reads `-9887/-9886` from each enemy
  manager at `+0x40/+0x44`. It does not cover every script local.
* **Native EX attacks.** In `ExtraAttack` of player files 03, 07, 09,
  10, 11, 13 and 15, 1037 takes two floats. At `0x1051c2` TH19 calls
  `0xf090` through the opposite seat's manager at root `+0x38`. Its
  controller at `+0x18` dispatches virtual slot `+0x28`. Check priority
  29 on that seat even if the enemy list agrees. Other scripts take
  different paths. Hisami's `ExAttackFunc` uses laser instructions.

To check the allocation sizes and child classes for this slot against
the standalone executable, set `PRISM_TH19` to its directory and run
`cargo test -p prism-th19 --target i686-pc-windows-msvc --features offline-lab ecl_1037 -- --ignored`.
This checks all 19 factories, without running their updates or frees.

The 17 stock STD headers match the decompiled quad counts (1–107).
[Background capture](../crates/th19/src/stage/replay/animations.rs)
uses that count for the animation array and saves the mutable STD copy.
If RNG diverges before any enemy change, check which quads were enabled
and advanced. Matching counts alone cannot verify RNG consumption.

## Compare the balance patch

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
`--dump` shows script times, numeric opcodes, masks and operands. The arrows denote embedded
names, including deferred callbacks. A name alone cannot establish that a
branch executed or which file supplied a routine. Stock has no 1043 sites.
The inspected balance scripts have 43. Opcode 550 grows from a single
callback in Orin's `BossGirlFunc` to 22 sites. Prioritize those callbacks
and the 1043 implementation when tracing patch-specific state.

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
