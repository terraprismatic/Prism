# TH19 v1.10c rollback audit

The most useful next checks are the second RNG stream during round setup
and the lifetime of the child at priority 41 owner +0x310. The former has
a replay symptom. The latter has a concrete native allocation and release
path but no confirmed failure. Keep these investigations separate.

All addresses below are hexadecimal RVAs in the stock executable. Add
0x400000 for the preferred virtual address in objdump. Offsets prefixed
with + are relative to an object. Priorities are decimal.

## Reproduce the index

Use Python 3.10+, GNU objdump on PATH and the unpacked stock ECL directory
from [the extraction instructions](ecl.md). From the repository root run

```powershell
python scripts/audit-rollback.py 'udoalg v1.10c/th19.exe' target/vanilla19/docs-check target/rollback-index.json
```

Pick a fresh output name for each run. The script checks the executable
SHA-256 against `8918fb39d511c9906ef769c6dd2761e7cb44ded5b7c4c1cd99c8992d12c078e9`.
The 43 ECL inputs used here matched a fresh extraction of th19.dat byte
for byte. The index stores their individual hashes. Keep the generated
index local. It contains locations, counts and names and needs no process
attachment.

* `tasks` gives one path per site from each callback. Read the array of
  call-site RVAs in order, then the key itself. An empty array means the
  site is inside the root or reachable by branches alone.
* `direct_calls` groups sites by destination. A string names a configured
  Prism hook. Null means no direct hook was found there. `rng_literals`
  groups instructions by the address they mention, including reads,
  writes and loads of a generator address.
* `roster` resolves specific virtual slots and lists their call sites.
  `ecl.routines` indexes script instructions by file and subroutine.

This is a static candidate list. The walker takes both sides of branches,
follows direct jumps and explores up to five direct calls before a site.
It stops at indirect jumps and leaves indirect calls unresolved. There
is no proof of branch feasibility, thread ordering or runtime frequency.
Linear disassembly can miss code near embedded data. The tool checks each
parsed hook against the original E8 displacement as well as the listing.
Its source readers expect the current Rust table syntax. Review them when
changing those declarations.

## Where an update actually happens

The call at B7672 enters D7000. At D7096 the dispatcher pushes the owner
from task +0x24, loads the callback from +8 and invokes it at D709C.
The list is part of the state that determines what runs. For example,
114EDA supplies callback 112A00, 114EF2 supplies priority 0x29 (41),
114EF9 stores the owner and 114EFC registers the task. The same owner
gets a separate callback 1129F0 at priority 0x39 via 114F1A.

Prism's [replay schedule](../crates/th19/src/stage/replay.rs) specifies
34 entries across 21 priorities. The audit starts at the 11 EXTRA and
10 [manager](../crates/th19/src/stage.rs) callback addresses. Duplicate
priorities in ORDER represent distinct invocations. The index collapses
them by callback and includes the native input callback even where Prism
handles input separately. For diagnosis preserve side, owner and list
order. A correct set of functions in a different order can distribute the
same random draws to different objects.

## The round-two discrepancy is ten generator steps

In the failed local repeat of pair `760df5aa`, the second stream started
at 605169786. At initial comparison the guest had 387206829 and the host
had 1457426493. The repeat subsequently passed. The following calculation
reproduces both observations from the native recurrence.

```python
x = 605169786
for expected in (387206829, 1457426493):
    for _ in range(10):
        x = x * 48271 % 2147483647
    assert x == expected
```

At 2540 the generator takes its object in ECX. At 2573 it reads +4 and
multiplies by 0xBC8F. The reduction ends at 25F7. It stores the new
state at +4 and +0x14, then returns the remainder from division by +0x10.
The four [RNG_WORDS](../crates/th19/src/layout.rs) thus cover two pairs
of state fields on objects 1C6620 and 1C6638. Setup can store a raw seed
and a normalized seed separately. One ordinary draw updates both fields.
The observed values fit 10 and 20 advances assuming no intervening
reseed. They do not identify which consumer ran or how often it ran.

### A worker separates the seed handshake from the local copy

1. [trial_reset](../crates/th19/src/native/lab.rs) wraps 132F8F. After
   teardown, [seed_next_round](../crates/th19/src/stage/replay/network.rs)
   verifies the four globals and restores confirmed enemy IDs.
2. At 132FAA the game calls 116D60. It allocates a 0x180-byte owner at
   116D9F and passes 117790 to 12E70 at 116ECE–116EDF.
3. At 12F0E an eight-byte work item is allocated. Its +4 callback goes
   through 106C0 via 12F30–12F39 and the CreateThread import at 7A82C.
   The worker calls the callback at 106EB. This indirect handoff is why
   the index has separate `reset` and `setup` roots.
4. At 117790 the callback loads 1D1A54 and jumps to 1177A0. If globals
   22B254 and 22B258 equal 2 and 3 respectively, 117849 calls 163600
   before reading 1C664C at 11784E. The other branch reads 1C664C directly
   at 1178B1. Both initialize local +0x16C and +0x17C, with zero and
   range fields between them. Both converge at 117907.

The critical comparison is the value **at the copy**. A difference by
then can propagate into local choices. A later difference with identical
local state points to another consumer. A worker and a shared generator
make ordering worth measuring. Static analysis alone cannot establish a
race. Overwriting globals at the first playable tick would hide evidence
and leave any already-derived state untouched.

For a repeat, record the four words after the handshake, the branch and
source at the copy, the two local fields at 117907 and the first world
comparison. Between those checkpoints group draws by thread and caller.
Include inline updates at 30939, 30A2E, 3181B, 318FC, 319CA and B308B.
Watching only 2540 misses them. B30A6 writes a byte into 1C6420 in a
256-iteration loop. Establish when that loop runs before attributing
specific round choices to it.

### A gameplay consumer outside the scripts

Priority 37 calls F5130 at F4D60 or F4D77 depending on object fields
+0x1044, +0x104C and flags at +0x10. On the branch through F5555 and
F5584 it selects the second generator twice. Calls F5577 and F558E go
through 4BD0 to 2540. The results land in +0x4C and +0x48 respectively.
Five executions of this block would account for ten draws. There is no
evidence yet of five executions during loading. This is a useful test
for projectile rollback during play. Compare the branch decisions and
draw counts alongside the projectile pool, even if the visible result
looks cosmetic.

## What the allocator hooks actually cover

The counts below include the entire executable. The hook column combines
the [lab tables](../crates/th19/src/native/lab.rs) including network-only
sites. Individual runs enable subsets.

| Destination | Direct calls | Direct hooks | Role |
| --- | ---: | ---: | --- |
| D6B50 | 229 | 0 | Object wrapper with internal hook D6BA2 |
| D7440 | 34 | 0 | Array wrapper with internal hook D7464 |
| 633BD | 19 | 1 | Object allocation |
| 633ED | 169 | 36 | Release thunk jumping to 7A4DB |
| 7A4D0 | 23 | 11 | Array allocation |
| 7A4DB | 79 | 16 | Release |

These rows overlap. A wrapper can funnel many calls into one hook. The
eight-byte worker item above is an example of a raw allocation outside
the active match. Counting every raw site as missing rollback coverage
would include thread support, runtime code and teardown. Conversely,
[spawn recording](../crates/th19/src/stage/replay/spawns.rs) filters
by size and allocation type. Seeing a birth at a hook does not establish
that its bytes, links and retirement can be replayed.

### Priority 41 has a concrete child to classify

Setup allocates 0x530 bytes at 118239 and calls 12560, which publishes
the owner at 1D1A50 via 1287A. Prism lists 0x530 bytes for this task.

| Operation | Native evidence |
| --- | --- |
| Create | 112B12 → 112FD0, then 113334 or 113372 → 115050. The path through 11515B requests 0x200 bytes at 11516A, calls 12390 and stores the pointer at owner +0x310 at 115182. |
| Update | 112A0C loads +0x310. If present, 112A1C calls 10FFF0. A zero result advances the child's +4 at 112A29. |
| Complete | On nonzero result the code reloads the pointer, calls 128A0, frees at 112A6A and clears the field at 112A85. |
| Replace | 1150F9 checks the old pointer, calls 128A0 and frees at 115133 before the new allocation. |
| Other cleanup | The same field and cleanup pattern occur around 1138A9, 113B03 and 113FB2. Check the caller and game mode separately. |

The two principal releases go directly to 633ED outside the configured
hooks. The 0x200 size is absent from the current object spawn list.
Restoring the owner alone would restore an address without restoring the
child. First sample +0x310 at each priority 41 entry and exit around KO,
results and the next round. Correlate non-null intervals with retained
rollback frames and confirm whether Versus ever takes the creation path.
If disjoint, document the phase boundary. If they overlap, trace the
child's own links and destructor before adding capture or deferral.

### All roster cleanup slots checked

Using the [attack tables](../crates/th19/src/stage/replay/attacks.rs),
the index reads each child vtable +0x14 and bomb vtable +0x10. At EDAC5
priority 32 loads its current bomb, calls +8, and invokes +0x10 at EDADA
on a nonzero result. Each of the 39 inspected methods has exactly one
direct 633ED site on its local control-flow graph, covered in network mode.

| Slot | Characters | Method → release |
| --- | --- | --- |
| Attack | Reimu primary / secondary | 13BB60 → 13BBE6 / 13B280 → 13B363 |
| Attack | Marisa, Aunn | 13D060 → 13D0E6, 13F060 → 13F0E6 |
| Attack | Remaining 16 including Yuuma | 18BD0 → 18C56 |
| Bomb | Reimu, Marisa, Aunn | 13C480 → 13C4BD, 13D920 → 13D95D, 13FA30 → 13FA6D |
| Bomb | Mamizou, Suika, Enoko | 1F3E0 → 1F437, 260B0 → 26107, 298C0 → 29917 |
| Bomb | Remaining 13 including Yuuma | 18420 → 1845D |

This covers those slots only. Virtual destructors, additional children
and effects need separate ownership checks. For Yuuma C2 the callback-0
buffer is an example. C0725, 1348B2 and 134973 are leads for the
count × 56 array path with pointer +0x570 and size +0x574. The observed
256-element case is 14,336 bytes beyond the parent. A game arena would
need both allocations and consistent lifetime handling for each.

## How far recursive ECL analysis gets

The stock corpus contains 530 routines, 18,369 instructions and 169
distinct opcodes. The [parser](../scripts/inspect-ecl.py) recognizes
736 length-prefixed references to known names. Of these, 376 have one
candidate and 360 have multiple candidates. Unknown strings and computed
targets fall outside this count. A reference can schedule a callback or
spawn a different entity.

For example, `pl12.ecl:BossAttack` uses opcode 300 with `Boss00`, defined
in 19 files. Following every matching name recursively gives 202 routines.
Keeping only same-file edges gives 11. Both counts include the root and
deduplicate cycles. Neither rule models the actual loaded script set.
Use the two lists to prioritize tracing the native name resolver and
record which file wins for each side. Do not infer that Yuuma executes
all 202 routines or that this entry implements C2.

For future audits, add a row of evidence per new owner with the creating
call, pointer field, update priority, nested allocations, release paths
and the first replay frame that exercises it. This connects character
coverage to a testable rollback boundary.
