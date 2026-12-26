# TH19 v1.10c rollback audit

The [loading animation](#the-loading-animation) accounts for the observed
ten-draw rematch split. The [ANM audit](#other-animation-consumers) lists
related candidates. The [priority 41 child](#priority-41-has-a-concrete-child-to-classify)
appeared after rollback ran past a native timeout award in this trial.

All addresses below are hexadecimal RVAs in the stock executable. Add
0x400000 for the preferred virtual address in objdump. Offsets prefixed
with + are relative to an object. Priorities are decimal.

## Arena trial 5fa9ddd0-arena

The 11 host/guest pairs in `games/arena1` share adapter prefix
`e12becd8989e4acb`. Host-first `verify-versus.py --pacing` passed nine
matches (161,445 states). Both interrupted matches agreed through their
shared prefixes. The launcher disconnects followed native validation stops.

- `69149a68dd576d71` (Mamizou/Nazrin): both peers rejected callback 0,
  registered and declared length 2,688 at native frame 2731. Add only the
  observed 48 × 56 layout to `stage.rs`. The 512-slot uncapped replay
  `d173f2e63eeaf134` matched all 3,030 host and 3,028 guest compact worlds
  using the launcher's separate ECL and world digests. Both replay peers
  agreed for 3,162 updates through native frame 2823. The continuation
  beyond the recorded inputs is not a full human match.
- `91074d255b92a9f0` (Aunn/Orin): 8,905 then 20,325 matching states.
  At round two frame 18000 both sequences advanced by 77: 21 captured
  births, 28 more births of 0x6ec bytes no longer live, and 28 remaining
  events. Last event freed the first such birth. No live births were
  missing. Replay `f8b2ff57ca62c635` traced all 28 on each peer through
  return RVAs 14571A → 11C699 → D6BA7, then 11B2A2 → 11C20E in reverse
  generation order. Stack matching still rejected `c7a9683794b7652f`.
  Mark the verified calls at 11C694 and 11C209 directly. At frame 18000
  require a contiguous live prefix followed by a complete reverse-freed
  batch with no surviving addresses. Never replay those released slots.
  The timeout rerun `fb168a59f2142e88` matched 8,905 and 20,458 worlds,
  including every compact source field on both seats. Both seats reported
  two `transient_timeout` batches of 28. The tape ended at native frame
  18130 without a second-round winner.
  Replay `df6604c29905ce9c` matched both source prefixes (8,905 then
  20,327 host / 20,325 guest). At update 20,328, native frame 18000,
  both confirmed Orin's 0–2 award with lives [1,2], flags 04680000 and
  clock zero. Both completed 60 victory inputs per round and `replay_end` Ok.
  At 116BCF the game calls 115540. Controller +140 bit 19 marks a decision;
  115975 skips draws (mask 300000 set), otherwise bit 22 selects the side
  incremented at 1159B6. Validate against the previous score using globals
  22B0C0 + BC + side × C8 and limit/remaining at +A5C/+A60. A timeout
  followed by a new round remains unverified.
- `6e92af4339e294f8` (Hisami/Biten): all 26,146 states agreed. Host
  round rates fell from 43.78 to 39.29 to 37.80 Hz. Profile native update
  and capture separately before attributing the cost to scope geometry.

## Reproduce the index

Use Python 3.10+, GNU objdump on PATH and the unpacked stock ECL directory
from [the extraction instructions](ecl.md). From the repository root run

```powershell
python scripts/audit-rollback.py 'udoalg v1.10c/th19.exe' target/vanilla19/docs-check target/rollback-index.json
```

To include [stock player shots](#stock-player-shot-patterns), use a fresh
directory and the v1.10c archive. In PowerShell with thdat on PATH run

```powershell
$dat = Resolve-Path 'udoalg v1.10c/th19.dat'
$files = 0..18 | ForEach-Object { 'pl{0:D2}.sht' -f $_ }
New-Item -ItemType Directory target/phase1-sht
thdat -x19 -C target/phase1-sht $dat $files
python scripts/audit-rollback.py 'udoalg v1.10c/th19.exe' target/vanilla19/docs-check target/shot-index.json --sht target/phase1-sht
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
* For RNG attribution start with the 228 direct calls to 2540. Six
  wrappers (2630, 42B0, 4B70, 4BD0, 4C40, 4C90) forward the generator
  in ECX. Their 28 direct callers are indexed separately. These lists
  include both streams and any other generator passed to these routines.
  `rng_stores` lists absolute MOV destinations including inline updates
  and seed writes. Stores through registers need separate analysis.
* `roster` resolves specific virtual slots and lists their call sites.
  `ecl.routines` indexes script instructions by file and subroutine.
* [Stock opcode and character tables](ecl-dispatch.md) summarize the
  index. Look up `handlers["621"]`, follow its `calls["0x10425f"]`
  to `methods["0xc380"]`, then use `direct_calls["0xd6b50"]` to
  check the allocator site. The local handler walk ends at the VM's
  shared continuation. The four nested selector tables are included.
* `switches` maps 65 method and four nested opcode jump sites to arrays
  of destination RVAs in normalized index order. Byte selectors have
  already been applied. Duplicate destinations preserve case numbering.
  Each method lists the jump sites it reaches. This covers all cases,
  including cases outside the stock script corpus.
* `methods` contains 1,677 task, roster, card, laser, enemy and direct callee entries. The
  graph follows direct calls to exhaustion, treating the indexed heap
  and RNG primitives, 27A0 and 62F2D as leaves. Deduplicate cycles when
  traversing it. The shorter `tasks` witness lists retain a five-edge
  depth limit. `data_refs` records the RVA, mnemonic and operands for
  constants in the virtual .data span, including zero-initialized space.
  These are leads for global state. A constant may be a displacement or
  an immediate, and accesses through pointers can lack any such literal.

This is a static candidate list. The walker takes both sides of branches
and follows direct jumps. It records indirect calls as operands. There
are unresolved stops in 14 method entries. The only stop at a method
entry is 62A4A, a jump through import slot 17B094 (GetCurrentThreadId).
The other sites include two import jumps, seven virtual tail calls,
three copy routine branches and an indirect jump through EBX.
Enemy slot +4 at 1058B0 adjusts ECX by 1230 and jumps to FECC0.
At FED1C the bounded ECX selects a byte into EAX before the pointer
lookup. The walker now follows all 743 cases, including non-stock ones.
Ran's update uses the same pattern with EDX and EAX at 19D13.
The walker stops after calls to 627E2, which ends in INT3 at 62816.
This avoids decoding the jump table at 13920C as instructions. There
is no proof of branch feasibility, thread ordering or runtime frequency.
Linear disassembly can miss code near embedded data. The tool checks each
parsed hook against the original E8 displacement as well as the listing.
Its source readers expect the current Rust table syntax. Review them when
changing those declarations.

Starting objdump at C19C0, C5FA0, D4DC0, D6760, 10F1D0, 14E490 and 14F020
recovers seven prologues lost to linear decoding. All seven rejoin the
listing at entry +3. The audit checks the bytes before repairing them.
This extends the paths from tasks 19, 41, 28 and setup. In particular,
10F1D0 calls 2540 at 10F279 and 10F2C9, and 14E960 calls it at 14EBA5
and 14EC1E. All four sites load stream A. These calls were already in
the executable-wide census, but lacked paths from the analysis roots.

Following bounded switches adds 283 methods and paths to 18 more calls
to 2540. For example, priority 14 reaches the animation interpreter
through CC9DA and CCD1A. Its BECAF switch reaches C072B (buffer
allocation). A separate path through CC9DA, CCD47 and CBD3E reaches
68FC (buffer release). Priority 42 has the corresponding paths through
CCAA4 and CCE5A or CCE87. These are possible paths for both managers.
Pairing an allocation with a release requires the runtime object address.

### Ability card ownership and release

The factory DEBA0 bounds the manager count at 256 and dispatches through
DEBE6 to 40 cases. `cards.classes` indexes these by decimal ID. Cases 5
and 6 use helpers 9760 and 97E0. The other 38 allocate inline. The audit
checks all 40 D6B50 allocation sizes against the size passed to 6338C in
the corresponding deleting destructor. There are 22 objects of size
0x60 and 18 of size 0x64. The 39 selectable IDs match every class and
size in [CARDS](../crates/th19/src/stage/replay/world.rs).

ID 39 (0x27) uses class 1A739C and size 0x60. DE265 singles it out for
removal. DF7F2 skips its category count and DDEDD skips its per-ID
count during rebuild. This is outside Prism's selection range. Its
presence on the captured list would violate the single selectable card
assumption in capture_cards. There is no evidence here that it occurs
in a supported match.

DF798 stores the ID at +4. DF7A0 stores the side at +58 and DF7BE the
side root at +5C. DF7ED writes a clamped value back to global 22BA94
and DF7F6 copies it to +50. DF80D links the node at +C into the manager
list at +1C. The manager head at +20 and the card bytes are separate
snapshot obligations. The global's ownership across resets remains open.

The 23 virtual slots per class yield 88 distinct entries. `forwarded`
maps source byte offsets to targets for the same receiver through 8410
(slot +30) and 8540 (slot +54). These cover 25 slot entries. Keep the
two jumps unresolved in the general graph because the target depends
on the class.

| Manager operation | Entry | Call to slot +58 | Direct free via 633ED |
| --- | --- | --- | --- |
| Remove cards with bit 0 clear at +54 | DDDE0 | DDE93 | DDEBC |
| Remove ID 39 | DE0E0 | DE275 | DE296 |
| Clear list before optional rebuild | DE2F0 | DE312 | DE33B |

Each call passes zero to the destructor. The manager performs the free
separately. None of those three free sites appears in the indexed hooks.
The sized delete branch therefore gives an incomplete picture of which
addresses Prism can observe retiring.

Priority 19 reaches DE2F0 via 116407 and 11680A. On this path owner
+160 is zero and +164 is at least 240 (116717–11672E). Priority 41
reaches it via 112AF8 and 118F3B or 118F4A after the comparison with 6
at 118F12. These callers pass (1, null) or (0, null). Both skip DE511
because of DE494–DE4A0. The graph's path through DE511 to the factory
is infeasible for these calls. E2C08 supplies a non-null list instead.

To test exposure, correlate the three direct frees with frame, manager,
card ID, allocation generation and oldest retained snapshot. Check
whether a captured address survives in Prism's registry after a free
before changing retirement behavior. Static reachability alone cannot
establish that any card is released during a rollback window.

### RNG paths that bypass 2540

The fresh extraction matched all 43 previously indexed file hashes.
Opcode 412 occurs at 65 sites in 58 boss routines across all 19 player
files. Its handler at 101013 is the only stock opcode body with direct
generator address literals in this walk. It can call 42B0 (which calls
2540) and **1960**, both with stream A. At 101122 and 101151 the
handler takes the low 16 bits of the 1960 result modulo three.
These are alternative branches. Other opcodes can reach RNG through
helpers, virtual calls and variable resolution.

1960 has 20 direct callers. It takes the generator in ECX, reads +4
at 1993, multiplies by 48271, reduces modulo 2147483647 and updates
+4 and +14 at 1A17 and 1A1A. Sixteen call sites belong to the primary
attack initializers, two to 412 and two more are 11B7C9 and 11C2A7.
A probe on 2540 alone misses these advances. The local wave generator
uses a third entry, 18C0, which writes one word through its argument
at 194D. Its sole direct caller at 118B9A passes owner +16C.
`rng_multiplier_sites` includes all 18 matching immediate loads of
BC8F in the listing. The remaining 15 need caller and owner checks.

### Script-owned lifetimes and globals

| ECL | Native path | Checkpoint boundary |
| --- | --- | --- |
| 15 and 16 | 16894E calls 1682D0. 168311 allocates a 1208 context and 16833B a 10 node. | Completion frees at 16B571 and 16B5E7, reset at F327 and F357. Compare list order as well as both allocations. |
| 300, 301 and 304 | FED3D calls FEB00, then FECAE calls 10D410. 10D453 allocates a 68E4 enemy. | Prism tracks enemy and child releases at 10B375 and 10AB40. Check the child's own allocations separately. |
| 1012 | The sole site in common.ecl WorldWave01 reads indexed 2374F0 at 104921, stores 237594 at 104932 and can call 10D410 at 1049DC. | The destination is word 41 (zero-based) of the 45-word enemy_script region in replay.rs. The wave digest reads the same range in world.rs. |
| 1037 | 1051C2 calls F090. The tail jump at F099 uses the opposing controller's slot +28. | Resolve the receiving character in the [factory table](ecl-dispatch.md). The direct graph stops at F099. |

### Opcode 621 and nested animation buffers

All 19 player files have one boss site each. The twentieth site is
default.ecl BossEscape. At 1041DE the handler calls EEE0 on the old
mesh and clears enemy +67FC at 1041E7. It can create a replacement at
10425F and store it at 104264. C380 allocates the 24-byte (hex) owner
at C3BB. C450 forwards the 17 by 17 dimensions to 106510. The latter
checks global 22BCDC at 10656E before populating buffers.

| Owner field | D7440 allocation | 7A4DB release in C910 |
| --- | --- | --- |
| +C links | 1065A6 | CA56 |
| +10 links | 1065B3 | CA94 |
| +14 vertices | 1065D0 | C96D |
| +18 positions | 1065E0 | C9B3 |

EEE0 calls C910 at EEED and frees the owner at EF10. The vertex and
position lengths are 17 × 17 × 28 and 17 × 17 × 12 bytes respectively
(decimal). These match [mesh capture](../crates/th19/src/stage/replay/animations.rs)
and the retained lengths. A second layer of ownership matters here.
106510 also calls 134860 or 134920. They allocate count × 56 bytes
at 1348B8 or 134979 and set animation +570 and +574. For opcode 621
the flag passed at 104254 is zero, selecting the 134860 branch. The
calls at 1065F9 and 106708 pass 2 and 17. This identifies another
user of this layout. Neither count explains a 256-element buffer.

### A second path to the 14,336-byte buffer

ANM opcode 600 selects C06EF via BECAF. C0701 resolves a masked
count through C1600. Variable 10000 reads sprite +460 at C1623.
C070D–C0716 multiply by 56. C0725 stores the length at +574, C072B
calls D7440 and C0738 stores the pointer at +570. At 68D4 the common
release path reads +570, frees a non-null pointer at 68FC, then
clears both fields at 6915 and 691F.

The ANM index records `buffers` per script. All 11 stock sites
read variable 10000. The preceding literal assignments (opcode 100)
give candidates only. An interrupt, branch or external write can
change the value that reaches the allocation.

| File | Script ordinal | Prior literal | Script time of assignment |
| --- | --- | ---: | ---: |
| effect.anm | 4, 5 | 32 | -1 |
| effect.anm | 9–12 | 9 | -1 |
| front.anm | 331, 332 | 38 | 0 |
| pl09b.anm | 2 | 48 | -1 |
| pl11b.anm | 1, 2 | 256 | 0 |

Both pl11b scripts assign 256 at byte 100 and request the array at
byte 148 on tick zero. The match with the Yuuma C2 buffer is a size
match. To attribute the allocation, record the live file slot, script
ordinal, +460, callback +5F8 and returned address at C0738, then pair
that generation with 68FC. Check the loaded filename before assigning
the effect to a character. No pl12 file contains this opcode.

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

### The wave order loop

116E67–116E99 initialize the owner's two seed fields to 1 and 0.
116EC6 sets mask 0x4 at +0x140 before starting the worker. After the
copy above, the worker generates the wave order from **local** state.

| RVA | Operation |
| --- | --- |
| 118B7C–118B94 | Start at 22B674 (versus globals +0x5B4), load the owner through 1D1A54 and take the address of +0x16C. |
| 118B9A–118BA1 | Call 18C0 to advance +0x16C by the same recurrence and mirror the result to +0x17C. |
| 118BA7–118BC1 | Divide by the range at +0x178, zero-extend the low byte of the remainder and store a full word. |
| 118BC3–118BCC | Advance four bytes until 22BA74 exclusive, giving 256 entries. |
| 118C92 | Clear mask 0x4 on the successful setup path. |

[wave_table](../crates/th19/src/stage/replay/world.rs) hashes these 1024
bytes together with the choices and script. The 256 steps leave the
global generator alone. B30A6 writes a different buffer at 1C6420.
The inference from the final local seed assumes no other local draws.
Check 11818C–1181AE in other modes. When 22B254 equals 2 and mask 2
at 22B0AC is clear, 1181A6 can draw from owner +0x168 before this loop.

### A split during loading

Local replay `dc6cd318f5f2a0b5` of `760df5aa8f328cea` (source build
`06668e5f`, Chiyari vs Tsukasa) agreed for 3515 and 7150 finalized
states. Round three stopped on the initial comparison at native frame
90 before either peer polled gameplay input. Only `rng` differed.
Both wave digests began `f6e1071e846d2b99`, both cursors were [22, 20]
and both first generators held 2038002646.

| Round and peer | Second seed | After reset update | Local after 256 steps | Second global at frame 90 | Update reaching frame 1 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 2 host | 605169786 | 387206829 | 735916704 | 1457426493 | 7 |
| 2 guest | 605169786 | 387206829 | 735916704 | 1457426493 | 5 |
| 3 host | 1745621318 | 1262603563 | 739950801 | 935719763 | 5 |
| 3 guest | 1745621318 | 1262603563 | 739950801 | 1262603563 | 4 |

For each row, advance the seed ten times to get the reset value.
Advancing that value 256 times predicts the local result. Advancing
it ten times instead predicts the global result for all but the last
row. In round two both peers took that second batch on update four
while the loading bit was set. In round three only the host did.
The guest had already cleared the bit going into that update. Different
loading durations can therefore coexist with agreement when both peers
pass the same draw boundary.

Repeat `404ab7021c351b77` matched all 16,898 finalized states between
peers. In both rematches both sides reached +20 on update four and
frame one on update five. This run tested a plausible four-update
timer. Sprite callback 7 (BD733 dispatch through 196450 to DB170)
tests the timer at +0x408 modulo four and can choose one of three
calls to 2540. Temporary counters on the initializer DB038 and update
sites DB1E0, DB250 and DB29A counted zero draws on 1C6638 from each
handoff through frame 90 on both peers. This excludes those sites for
the observed batches in this repeat. The counters were removed.

[round_trace](../crates/th19/src/native/lab/round_trace.rs) samples
dispatcher boundaries in local trial replays. Tick zero ends the reset
update. Use after-update ticks for the table, since the first trace
numbered before-update samples one lower. These samples bracket changes
and cannot identify the calling thread or exact instant of the copy.

### The loading animation

Two independent probes reproduced the round two split from source
`760df5aa8f328cea`. Both agreed on 3515 round one states and stopped at
the next initial comparison, native frame 90.

* In `b38253da0d57fc0a` temporary wrappers covered all 228 direct calls
  to 2540. Between reset and frame one every observed draw on 1C6638
  ran on the dispatcher thread. All 20 host and 10 guest return values
  matched successive states from 605169786 modulo 0xFFFF00, in order.
  No inline advance is needed to explain either sequence. The wrappers
  were removed after collecting the stacks.
* In `8f4cb69dc5112794` the single retained trial-replay probe at BEE9B
  sampled both generators around ANM opcode 501. Slot 2, parent 17,
  byte offset 84, child 16 accounted for **every change** in stream B.
  Both peers went from 605169786 to 387206829 on update zero. Only the
  host invoked this child again on update four, going from 387206829
  to 1457426493. Stream A stayed at 1590970753 across all three calls.
  The probe reports changes on dispatcher ticks 0–15. It includes any
  nested activity within the call. Avoid summing nested deltas.

The native path explains how an animation can consume simulation RNG.

1. E7430 selects `ascii.anm`, `ascii_960.anm` or `ascii1280.anm`.
   E7468 loads slot 2 and E746F stores the file at +0x197B8. At
   117113–11716A the setup path checks the handle at +0x197C0 of the
   object rooted at 1D1A34 and creates script 17 when absent. Paths at
   115D03 and 1161FD signal this handle with 1 via CB830 and clear it.
2. Priority 42 (CCA30) still runs with flags 4. Its early exit requires
   both a bit in mask 5 and bit 2. CCAA4 walks the +0x714 list via CCE00.
   CCE5A calls BD660. The interpreter fetches slot, script and byte
   offset from +0x1C, +0x28 and +0x2C at BD7C5–BD7E4.
3. In all three files, script 17 launches 15, 14 and 16 at time 1.
   Opcode 200 at byte 96 jumps at time 5 to byte 84 and time 1.
   Only the launch of 16 repeats every four updates. Opcode 501 at
   BEE9B calls D0770, which calls BD660 at D08BC to run the child
   immediately. The parent has zero direct RNG operands.
4. All ten reads in child 16 occur at time zero. The float resolver
   C1760 sends variables 10010 and 10012 to 4BD0 and 10011 to 4C90.
   The observed call stacks and operand order agree.

| ANM operation | Return into interpreter | Calls per launch |
| --- | --- | ---: |
| 117 | BDEDA | 4 via 4BDC and 2 via 4C9C |
| 119 | BDFB5 | 3 via 4BDC |
| 401 | BF6B6 | 1 via 4BDC |

This explains the extra draws without a change in player input or a
different wave table. The worker's completion affects the window in
which the animation runs. The observed draws occur in the update
dispatcher. The exact ordering of the stop signal relative to the
worker's seed copy still needs a trace if changing setup behavior.

The local experiments below compare the copied seed, wave table,
animation pool head, spawn serial, frame 90 and confirmed gameplay.

### Other animation consumers

Extract into a fresh directory with the same TH19-capable thdat used
for [ECL analysis](ecl.md). Keep extracted assets and the index local.

```bash
dat='udoalg v1.10c/th19.dat'
mkdir -p target/anm19
thdat -l19 "$dat" > target/anm19-list
thdat -x19 -C target/anm19 "$dat" $(awk '/\.anm /{print $1}' target/anm19-list)
python scripts/audit-anm.py target/anm19 target/anm-index.json
```

The archive lists title.anm twice. The scan covers 124 distinct extracted
filenames and 3009 script ordinals. Use the zero-based array index for
launch targets. The stored ID can differ. Offsets and times in the ANM
index are decimal. Each file includes a digest.

* 1201 masked operands match stream B variables 10010–10012 or 10022.
  The latter uses C16D5 for integer reads or C18D1 for float reads.
  Four match stream A in `ability.anm` 8 and `pl01.anm` 11, both at
  time 8. C18F4–C1925 select 1C6620 for 10030–10032.
* RNG can also be implicit. Opcodes 122, 123, 131 and 301 draw from B
  inside the handler. Stock files contain 4, 0, 7 and 28 occurrences
  respectively. Opcode 131 can draw twice. Opcode 122 skips a zero
  modulus. The two 301 paths are mutually exclusive.
* 374 scripts have direct candidates. Another 133 reach candidates via
  literal launches (500–506). The per-script `rng_scripts` includes the
  script itself when applicable. 53 scripts have an unconditional jump
  spanning at least one such launch. Inspect `jumps[].rng_launch_offsets`
  first for timing sensitivity.

| Candidate | Why inspect it |
| --- | --- |
| ASCII 19 → 18 | Six-update loop in the same files, six masked reads in the child. |
| aura.anm 13 → 14 | Six launches inside a one-update loop, two masked reads in the child. |
| effect.anm 103 → 100–102 | Staggered launches inside a six-update loop. |
| pl18.anm 5 → 6 and 7 | Two launches inside a four-update loop, seven masked reads per child. |

These are static candidates. The scan matches masked operand encodings,
follows literal launches within a file and checks jump ranges. It does
not simulate branches, interrupts, callbacks, object lifetimes or
runtime scheduling. Only the ASCII 17 → 16 path above was confirmed
as a desync source. Compare launch counts and order across a normal
update and a restored update before changing any other consumer.

### Can cosmetic RNG use a separate stream?

Yes. The two native streams already have simulation consumers. Keep both
in the checkpoint and add a private generator for effects whose results
cannot feed back into the simulation. The worker copies B into the wave
generator. A projectile path below calls the very same 4BD0 helper used by
the loading effect. Redirecting every call at 4BDC would change both.

The [trial experiment](../crates/th19/src/native/lab/round_trace/experiment.rs)
targets slot 2, parent 17, offset 84, child 16, with flags 4 on the first
16 dispatcher ticks after reset. A thread-local scope around the
synchronous child call selects a private RNG object at 4BDC and 4C9C.
Both sites still call native 2540 and use the original float conversions.
The other calls through these sites use their original RNG objects.

Run either mode with the matching archives from `games/new_gamess`.
Use the project-local standalone v1.10c folder.

```powershell
python scripts/replay-trial.py HOST.zip GUEST.zip --game 'udoalg v1.10c' --loading-test control
python scripts/replay-trial.py HOST.zip GUEST.zip --game 'udoalg v1.10c' --loading-test private
python scripts/replay-trial.py HOST.zip GUEST.zip --game 'udoalg v1.10c' --loading-test recorded-prefix
```

Only the local recorded trial enables the experiment. The host delays the
setup worker by 110 ms at 118B77, after it copies B and before it makes
256 local draws. The guest delays the dispatcher by 180 ms after tick
zero. Use the resulting host archive for both arguments to
`verify-versus.py --pacing` since it contains both seats' logs.

| Mode | Output match | Round 2 animation draws by host and guest | Wave table at frame 90 | Agreement |
| --- | --- | --- | --- | --- |
| Control | `4fd7f5dfa8ddf013` | 30 and 10 on B | Both match the source | 3515 states in round 1. Round 2 stopped at frame 90 with only RNG differing. |
| Private | `49f553bcdb7fb614` | 30 and 10 on the private RNG | Both changed from `a71d4335…` to `63b876d3…` | 3515 and 1736 states. The changed round 2 ended the match 2–0. |
| Recorded prefix | `f2200874166fb15c` | 30 and 10 on the private RNG | Both rematches match the source | 16,898 states across three rounds. The match ended 1–2, as recorded. |

In the control, both workers copied 387206829 (+10) from seed 605169786.
At frame 90 the host reached 1576564315 (+30) and the guest stayed at
387206829. With private routing both workers copied 605169786 and both
peers still held it at frame 90. The host reached frame 1 on tick 11
and the guest on tick 4 in both trials.

The private run still had different animation pool heads at frame 90
(64813 and 64811), as did the control. In the private run the serial
increased by 769 and 767 from the end of tick zero to frame 90.
That is consistent with two extra launches on the host. Agreement
on the checked gameplay state permits this difference in these rounds.
Other effects still need individual checks for branching, lifetimes,
shared allocations and IDs. Native shots resolve sprite IDs through
the [shared animation pool](../crates/th19/src/stage/replay/animations.rs).

The `recorded-prefix` experiment uses the ten draws before the wave
copy and ten additional draws by frame 90 measured in both rematches
of source `760df5aa8f328cea`. It moves the first batch to just after
seeding at reset and the second to the worker just after the copy.
The dispatcher still uses private RNG for the child. This checks
whether the historical wave tables and gameplay can be replayed under
forced timing skew. The counts belong to this fixture.

Both workers copied B at +10 and both peers reached frame 90 at +20
in each rematch. The host ran the child three times in both rematches.
The guest ran it once in round 2 and twice in round 3. The full setup
summaries and all finalized frame records on both peers matched the
earlier full-log replay `404ab7021c351b77` exactly. This comparison
covers 3515, 7150 and 6233 gameplay states. Some post-knockout position
traces still differ. The private RNG addresses this RNG dependency
while the shared animation pool still reflects the loading schedule.

#### Loop inventory

All 53 candidate parents reach B in the children launched inside their
back edges. None of these children has another literal launch. All
identified child draws are at script time zero. For each jump, select
the children at `rng_launch_offsets` and sum their masked reads plus
`implicit[].max_draws` once per launch site. The last column is this
static sum for one traversal, assuming all listed instructions execute
once. It is neither a measured frame cost nor proof of a desync.
Periods are jump time minus resume time. Script IDs are decimal.

| File stem | Parent ordinals | Period | Launch sites | Child draws |
| --- | --- | ---: | ---: | ---: |
| ascii, ascii_960, ascii1280 | 17 | 4 | 1 | 10 |
| ascii, ascii_960, ascii1280 | 19 | 6 | 1 | 6 |
| aura | 13 | 1 | 6 | 12 |
| aura | 15 | 1 | 10 | 20 |
| ability, pl07 | 18 and 5 respectively | 24 | 24 | 48 |
| ability, pl18 | 47 and 5 respectively | 4 | 2 | 14 |
| effect | 103 through 131 in steps of 4 | 6 | 3 | 7 |
| enemy | 91, 92, 96, 97, 101, 102, 106, 107 | 24 | 24 | 120 |
| enemy | 93, 98, 103, 108 | 1 | 1 | 5 |
| ghost | 2, 3, 6, 7, 10, 11, 14, 15 | 24 | 24 | 120 |
| pl07b | 10 through 31 in steps of 3 | 24 | 24 | 120 |
| pl02b, pl06b | 10 and 13 respectively | 10 | 2 | 4 |
| pl05 | 5 | 8 | 4 | 24 |
| pl06 | 5 | 4 | 2 | 12 |
| pl13b | 13 | 40 | 4 | 12 |

The 120-draw groups include 24 implicit sprite choices at opcode 301.
Ability 18 and pl07 5 each read B twice at byte 60 before the jump target
at byte 80. Those reads are outside the sum. Prioritize ASCII 19 for
another transition trace and aura 15 for a one-update discrepancy test.
An effect executing on identical simulation updates can safely stay on
the synchronized stream even if it consumes many draws.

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

## Phase 2 coverage report

Generate a fresh index as above after changing snapshot tables or hooks.
The report reads the index, not the running adapter. Run the first command
for static coverage only or the second with one or more paired trial ZIPs
(each containing both peer logs). Use a new output path for each report.

```powershell
python scripts/rollback-coverage.py target/rollback-index.json
python scripts/rollback-coverage.py target/rollback-index.json PAIRED.zip --json target/coverage.json
```

* `classes`: card and laser constructors are compared to snapshot layouts.
  Attack and bomb rows are **declared** by Prism, not an independent native
  census. The two absent layouts are card 39 (outside selection) and laser
  opcode 713 (absent from stock ECL). Neither is a confirmed stock failure.
* `memory_sites`: look up a call RVA for its destination, direct hook,
  wrapper hook site and bounded task witnesses. Follow the task's `witnesses`
  in the input index for the path. Review candidates include runtime helpers
  and setup work such as 12F0E, not just missing gameplay hooks. A hook does
  not prove the allocation passes the spawn filters or survives a rewind.
* `characters`: per-role direct call paths to allocator, RNG and damage
  boundaries. `attack`, `secondary` and `bomb` are release slots; `lower`,
  `level2`, `update` and `child` are charge/controller entries. These are
  possible paths, not observations. Indirect calls and branch feasibility
  limit both positive and negative conclusions.
* `trials`: first round only. Keep picks and `unsupported_*`, `unaccounted`
  and unknown damage births per peer. Use `PRISM_DAMAGE_TRACE=1` and
  `PRISM_DAMAGE_COLLISION=1` for lifetime evidence. Missing probes mean
  unknown, not zero coverage. Samples include predictions and resimulation;
  distinct frame/ID pairs within a side, caller and storage kind are not
  unique native allocations. A dispatch-enabled overlap followed by a
  callback-one default retirement must occur before capture on one branch.
  Check any candidate with `damage-trace.py` and verify agreement separately
  with `verify-versus.py`. The report does not certify restoration.

### Phase 2B: priority 27 heap lifetimes

With `PRISM_DAMAGE_TRACE=1` in a local trial, heap births include registry
`serial` and `size` when available. Each detailed population with overflow
adds `heap_generations` pairs `[damage ID, serial]` for the inserted heap
regions. This records inclusion during capture, not checkpoint adoption.
`trials[].peers[role].heap_lifetimes` groups observations by ID and registry
serial within one peer and round. Keep repeated observations in log order
within each list. `unlinked_heap_samples` counts missing identities, including
older logs. Never infer a generation from ID alone or compare serials across
peers. `releases` means handoff of a deferred allocation, not an immediate
free. Missing retirement can reflect a discarded prediction or trace end.

Reproduce with the [eight-hit rewind](#rewinding-suikas-eight-heap-hits)
settings plus `PRISM_DAMAGE_COLLISION=1`, then run the coverage report on
that paired ZIP. Source `384e6f4c86f094bc`, adapter `f01d10407fbedcfc`:
`6bc65890249740bd` stopped during startup; `a9b39c8508a7a6f3` agreed on
13,994, 1,150 and 1,891 shared updates. The independent `damage-trace.py`
check at index 13922 passed. All observed heap births were 200 bytes.
Both peers showed eight shot generations with three deferred retirement
observations each (original, replay and audit), and two world generations
with one each. Each had one handoff eight native frames later. Eight other
world generations retired immediately without a population capture.

The guest also captured ten generations without a recorded retirement.
For example, ID 0x1014298 had five captures under serial 88530 and no
retirement, then 15 under 88649 with three retirement observations.
That archive does not identify the fate of the first generation. No
same-update heap hit was observed.

### Experimental damage arena

For the same local paired replay only, add `PRISM_DAMAGE_ARENA=1` to
`PRISM_DAMAGE_TRACE=1`, `PRISM_DAMAGE_COLLISION=1` and
`PRISM_DAMAGE_REWIND=13922`. Omit the arena variable for native storage.
Run `rollback-coverage.py` and the independent rewind check above. This
is not enabled in normal play.

The [arena](../crates/th19/src/stage/damage_arena.rs) lazily reserves
512 aligned slots per process. Only 0xC8 scalar allocations within the
traced 11EAC0 constructor are eligible. Recorded births take precedence.
Exhaustion falls back to the native heap (`arena_slot: null`). A slot
index is local to one peer, never a gameplay identity. Priority 27 still
captures the live records individually. The arena free list is not rewound:
checkpoint membership pins deferred storage until collection. For these
slots `damage_release` marks return to the arena, not a CRT free. Immediate
frees are not recycled. Rejected births stay quarantined unless the spawn
tape reconstructs their original bytes in another damage construction.

Source `384e6f4c86f094bc`, adapter `acc5736c8c31bcbb`, match
`fb834f237f92076b`: the 13,994 + 1,150 + 1,891 finalized host worlds
matched the native-storage replay `a9b39c8508a7a6f3` field for field.
Both peers passed the eight-hit rewind and shared all 1,070 birth tests.
The host had 19 arena generations and the guest 28. Each had ten deferred
returns and eight immediate retirements. The remaining one host and ten
guest generations were explicitly quarantined. Both reused eight returned
slots at 10292, with no fallback or reconstruction. This does not prove
what happened in the earlier uninstrumented quarantine path.

#### Reconstructing quarantined damage slots

Use source `384e6f4c86f094bc` with the same arena, trace, collision and
retirement rewind settings above. Add `PRISM_DAMAGE_RECONSTRUCT=13910`
to request two consecutive identical-input corrections at one network
index. Both run the usual preflight, independent repeat and adoption.
The first adoption makes rejected births available to the second correction.
A concurrent real correction rejects the probe. The birth probe uses the
retained suffix (up to eight updates); the retirement probe still requires
all eight. Use distinct indices. Check the resulting paired ZIP with:

```text
python scripts/damage-trace.py PAIRED.zip INDEX.json 10171 10172 10175 10187 --pressure --collisions --reconstruct-index 13910 --rewind-index 13922
```

`damage_reconstruct` records the slot and old/new registry serials after
copying the original constructor image. `damage_repeat` records the audit
copy. Both compare all 200 bytes against the arena's zero initialization
before returning to TH19. The verifier checks the two adoptions, captures,
ordered births and new serials within a peer. Only logical births, not
addresses, slot indices or serials, must match between peers.

* Prototype `cbf66e6670eeafc2`, match `b387ebb72d4d2f3c`: a full-window
  request at index 13909 stopped the host at 10177 after a real correction
  had shortened history. The guest stopped separately. 13,906 shared
  updates agreed; no synthetic birth rewind ran.
* Adapter `1f02ea475d4a1236`, match `5cdc81b38977152e`: both peers matched
  all 13,994 first-round native-heap baseline worlds. Round two stopped at
  setup after equal seeds; RNG B differed by ten draws (2135589394 to
  1702655079). This matches the known rematch discrepancy in magnitude;
  this trace does not establish its cause.
* Same adapter, retry `094d3fefd40c4cb9`: both peers restored 10170 and
  replayed through 10178 twice. The second correction reconstructed all ten
  slots quarantined by the first. Both independent repeats matched, then
  the 13922 check repeated eight deferred hits. The guest also reconstructed
  ten slots during the first correction from an earlier quarantine. Neither
  peer fell back to native allocation. Both matched the finalized host
  worlds of `a9b39c8508a7a6f3` across all three rounds (17,035 each).

#### Damage capacity and native fallback

With the reconstruction settings above, set `PRISM_DAMAGE_CAPACITY` to
an integer from 1 through 512 before launching the paired trial. An explicit
limit allocates that many slots at startup and cannot be changed once set.
Invalid limits fail arena initialization. Unset uses the lazy 512-slot
arena. Without the traced trial arena the limit has no effect.

Run the reconstruction and retirement verifier above on each archive, then
compare complete runs to a full-log native-heap host archive:

```text
python scripts/rollback-coverage.py INDEX.json PAIRED.zip --arena-baseline BASELINE.zip --json REPORT.json
```

Additional paired ZIPs can follow the first one. The comparison requires
first-round damage generations to have a birth and either a quarantine or
an observed release route. It checks both peers' entire finalized world
sequences against the baseline host, including round and update counts.
A null `arena_slot` under an explicit `arena_capacity` denotes native
storage. Track this by serial, never by the null slot. Native constructor
bytes are opaque, not necessarily zero. The audit repeat must still match
constructor identity, captured generations and checkpoint bytes. The
release route is recorded at the immediate decision or deferred handoff.

Source `384e6f4c86f094bc`, adapter `20fd91ab230c9146`, baseline
`a9b39c8508a7a6f3`. Counts below are first-round native-backed generations,
including reconstruction and rejected predictions, not simultaneous demand.

| Slots | Match | Host native | Guest native |
| ---: | --- | ---: | ---: |
| 1 | `1dfcdcbdbf9039b3` | 43 | 51 |
| 4 | `68fef799a0a7ae87` | 37 | 36 |
| 8 | `163529f7f8efc5d9` | 28 | 22 |
| 10 | `840d87d9f4eabfe2` | 12 | 20 |
| 16 | `c169dd13a00b8e3d` | 4 | 8 |
| 32 | `b72cfeec13127cbe` | 0 | 0 |
| 512 | `6b1375710a41cf6c` | 0 | 0 |

Both peers in every row matched all 13,994 + 1,150 + 1,891 finalized
worlds. Each reconstructed ten overflow births at 13910 and repeated eight
deferred hits at 13922. No observed release crossed allocators. In the
four-slot run all 403 host-only birth collision queries came from later
quarantined generations (135 at 10172 and 268 at 10173). The first
16-slot attempt `720329ba78ae8a5f` matched round one but stopped at round
two setup: equal seeds, RNG B 2135589394 vs 1702655079, ten draws apart.
The retry above does not resolve this rematch discrepancy.

The 32- and 512-slot trials used 20 distinct slots per peer. Ten live
records alone do not bound demand during correction. Every run had ten
quarantined generations per peer without a subsequent reconstruction in
round one. Next measure retained storage across repeated bursts and resets
before deciding when to reclaim it. This fixture does not establish a
production capacity or safe reclamation for same-update heap hits.

#### Damage storage across round transitions

Source `384e6f4c86f094bc`, adapter `7e8d4a681ceffec6`, baseline
`a9b39c8508a7a6f3`. With the same trial settings, `damage_boundary` samples
both sides of KO collection, the return from native teardown at `0x132f94`
and next-round frame one. `rollback-coverage.py` keeps first-round gameplay
counts separate from `arena_boundaries` across all rounds. Used slots are
registered, ready or immediately freed but withheld. Quarantined arena
slots are a subset of registered slots; native ones are not arena demand.
Detached bytes cover all object families, not just damage.

| Match | Slots | Peer | Quarantined arena / native | Ready after KO → teardown | Immediate at teardown |
| --- | ---: | --- | ---: | ---: | ---: |
| `71fd14902a3db473` | 32 | both | 10 / 0 | 10 → 2 | 8 |
| `4fa4b460eb621214` | 4 | host | 4 / 6 | 0 → 0 | 0 |
| `4fa4b460eb621214` | 4 | guest | 0 / 10 | 4 → 0 | 4 |

The ten quarantined generations per peer survived into round three. The
32-slot peers touched 20 slots each. KO collection did not reclaim rejected
births, and native gameplay still consumed ready slots before teardown.
Both trials matched all 17,035 baseline worlds per peer, reconstructed ten
births at 13910 and repeated eight deferred hits at 13922. The initial
32-slot verifier rejected a boundary diagnostic before victory input zero;
both games finished successfully and the unchanged archive passed after
allowing that diagnostic between inputs.

#### Trial reclamation of quarantined damage

Add `PRISM_DAMAGE_RECLAIM=1` to the traced arena trial to return rejected
arena generations after teardown, before seeding the next round. Unset keeps
the measurement-only behavior above. Require dropped history, idle retirement
and spawn state, exact registry and constructor identities, unique non-ready
slots and consistent discarded storage before modifying the batch. Remove
stale tape images and release attribution without invoking a native destructor
or heap free. Coverage checks `after_reclaim` against `after_teardown`:
each returned slot removes one registration and 200 detached bytes. Neither
native fallback generations nor immediate frees are eligible.

Same source and baseline as above, adapter `320a55781cc9bfa5`:

| Match | Slots | Peer | Ready before → after | Native retained | Immediate withheld |
| --- | ---: | --- | ---: | ---: | ---: |
| `8d6fc8525f36aa44` | 32 | both | 2 → 12 | 0 | 8 |
| `91faf042016cde32` | 4 | host | 0 → 4 | 6 | 0 |
| `91faf042016cde32` | 4 | guest | 0 → 0 | 10 | 4 |

Both completed trials matched 17,035 baseline worlds per peer and passed
both rewind checks. Round-two teardown returned no additional slots. The
first four-slot attempt `ef37278abee68820` matched 13,994 and 1,150 worlds
between peers, then stopped at round-three frame 90 before any polls. Equal
seeds, only initial RNG differed (B 20457127 vs 1389455721). Guest loading
ANM slot 2 logged another ten draws at tick 4 absent on host. The retry
does not resolve that setup discrepancy.

#### Post-KO timer reclamation

Add `PRISM_DAMAGE_TIMERS=1` alongside `PRISM_DAMAGE_RECLAIM=1` to include
verified victory effects. In `8d6fc8525f36aa44` both peers had eight arena
world effects born after KO at native frame 10292 and immediately freed by
the timer at 10332. Here immediate means no checkpoint deferred the free,
not that the object died on its birth frame.

Require a post-KO world-effect call at `0x11CD74`, matching address, serial
and damage ID, and a later frame with callback zero. Only after the native
`0x11FB94` retirement returns can the slot qualify. It remains unavailable
until teardown validates the batch. Immediate frees already left the registry;
returning them must not advance the allocator sequence or subtract detached
bytes again. `rollback-coverage.py` checks timer pairs against the post-KO
birth and retirement events. All other immediate frees stay withheld.

Source `384e6f4c86f094bc`, adapter `9d3a3a81adc3588c`, native baseline
`a9b39c8508a7a6f3`:

| Match | Slots | Peer | Ready before → after | Quarantine + timers returned | Native retained |
| --- | ---: | --- | ---: | ---: | ---: |
| `6f9fe1f3b1cd6a80` | 32 | both | 2 → 20 | 10 + 8 | 0 |
| `4c6a5a2003bda4d1` | 4 | host | 0 → 4 | 4 + 0 | 6 |
| `4c6a5a2003bda4d1` | 4 | guest | 0 → 4 | 0 + 4 | 10 |

Both matches passed both rewind checks and matched 17,035 finalized worlds
per peer. The 32-slot peers had 12 unused slots each. Round-two teardown
returned nothing further. Tests exercised 100 synthetic cycles for each
reclamation path. Next verify actual reuse with a second live overflow burst
in a later round. Same-update gameplay hits and rematch RNG remain open.

#### Cross-round damage reuse under synthetic pressure

Duplicating the first tape and seed with private loading RNG (adapter
`9d3a3a81adc3588c`, match `0e518596ac043cce`) did not reproduce the stock
burst. At frame 90 the rematch wave cursors were [27, 23] instead of [1, 1]
and stream A was two draws ahead. Round two ended after 2,054 updates with
zero overflow. A rematch is not a fresh match.

For a repeatable lifetime test, use the original interrupted source
`384e6f4c86f094bc` with its normal bot continuation. Set `PRISM_DAMAGE_TRACE=1`
and `PRISM_DAMAGE_REMATCH=1` for **both** runs. First run on the native heap
without arena or rewind flags. Then add the arena, reclamation, timers,
collision and two round-one rewind settings above. Compare the paired ZIPs:

```text
python scripts/rollback-coverage.py INDEX.json ARENA32.zip ARENA4.zip --arena-baseline NATIVE.zip --require-rematch-reuse --json REPORT.json
```

Only in round two, frames 320–470 inclusive, the local probe hides the
inline free head at +6440 for the duration of 11EAC0 on world-effect calls
from 11CD74. The empty branch appends to the separate active list at +6414.
Restore the free head before the caller continues. This forces stock effects
through native overflow without creating new effects. It does not demonstrate
natural exhaustion of all 128 inline slots. The predicate depends on native
frame, not the number of times a predicted frame was executed.

Adapter `a1e885061f25d713`, native control `693348b866c6b135`. Each row counts
the first captured round-two generation in each reused slot. Some were
quarantined on correction rather than retired. Require at least one direct
deferred release per peer and compare the released effects by birth frame
and ID, not physical slot or serial.

| Match | Slots | Peer | First reuses | Direct releases | Generation count incl. corrections |
| --- | ---: | --- | --- | ---: | ---: |
| `3970877af7e139f1` | 32 | host | 7 quarantine | 3 | 40 |
| `3970877af7e139f1` | 32 | guest | 4 quarantine | 4 | 15 |
| `ad59083e6237d5dc` | 4 | host | 4 quarantine | 2 | 46 |
| `ad59083e6237d5dc` | 4 | guest | 4 timers | 4 | 15 |

All peers released the same 15 logical effects. Both arena trials passed
both first-round rewind audits and matched all 17,035 control worlds per
peer. The control also matched the unstressed host `a9b39c8508a7a6f3`.
The four-slot host reconstructed three of six native fallback images held
past round one (91129, 91131, 91160); three remained at the next teardown.
The verifier imports only exact retained native serials, not prior gameplay
IDs. Do not assume retained fallback images are unused across rounds.

#### Detached storage by snapshot family

Add `PRISM_STORAGE_TRACE=1` to the traced rematch arena runs above. Use the
same coverage command. `storage_detach` labels each rejected generation
from its last predicted snapshot, not its size. `storage_reconstruct` links
old and new serials and checks allocator family and size. The report checks
backing bytes and reconstruction counts against `network_corrected` and
counts and bytes against the arena boundaries. `storage.boundaries` lists
backing and constructor image bytes separately; neither includes allocator
overhead, live objects, deferred releases or checkpoint pages.

`storage_ecl` logs newly linked (context, node, enemy) serials and the total
linked count at that capture. Repeated observations of the same generation
are not new pairs. This measures captured parallel scripts including rejected
branches, not embedded or entirely between-capture scripts. Origins describe
which storage was reconstructed, not continuity of gameplay identity.

Source `384e6f4c86f094bc`, adapter `2d660d86bde87bc2`, stressed native
control `693348b866c6b135`. Bytes and enemy counts are at first KO before
collection; ECL peaks and reconstruction origins span the whole trial.

| Match | Peer | Detached B | Enemy count / B | Peak linked pairs | Same / different prior pairs |
| --- | --- | ---: | ---: | ---: | ---: |
| `50658a54e40606d1` (4 slots) | host | 1167454 | 32 / 859264 | 212 | 548 / 1115 |
| `50658a54e40606d1` | guest | 1075538 | 28 / 751856 | 204 | 601 / 1215 |
| `f6f99e68f84f4d88` (32 slots) | host | 1167706 | 32 / 859264 | 208 | 503 / 1080 |
| `f6f99e68f84f4d88` | guest | 1088270 | 28 / 751856 | 204 | 599 / 1233 |

Every row retained ten contexts and ten nodes (46,320 B combined) and
had constructor images for every detached allocation. Enemy backing alone
accounted for 69.1–73.6%. The 4-slot host reconstructed 4,803 of 4,835
detached enemy generations. Do not equate retained bytes with a leak or
use this count as a live pool capacity. Measure concurrent live, held and
detached enemy demand and child ownership before migrating enemy storage.
For ECL, 4,643 of 6,894 reconstructed pairs used different prior partners;
keep slot lifetimes independent even though list ownership is validated as
a pair. No new object family has been routed to the arena.

Both completed trials matched all 17,035 worlds per peer and passed the
rematch reuse and both round-one rewind checks. Earlier verbose prototype
`51f617fba25f24a0`, match `939626909de67406`, matched 13,994 round-one
worlds between peers. Round two stopped before polling at frame 90 with
only initial RNG different: B 2135589394 vs 1702655079, guest loading ANM
slot 2 took another ten draws at tick four. Reduced trace volume does not
resolve that loading discrepancy.

## What the allocator hooks actually cover

The counts below include the entire executable. The hook column combines
the [lab tables](../crates/th19/src/native/lab.rs) including network-only
sites. Individual runs enable subsets.

| Destination | Direct calls | Direct hooks | Role |
| --- | ---: | ---: | --- |
| D6B50 | 229 | 0 | Object wrapper with internal hook D6BA2 |
| D7440 | 34 | 0 | Array wrapper with internal hook D7464 |
| 633BD | 19 | 1 | Object allocation |
| 6338C | 256 | 12 | Sized delete forwarding to 633ED at 63392 |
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

### Searching for separate destructor and free calls

`separate_frees` records 118 candidate indirect calls leading to 117
distinct release sites. Of those releases, 21 have a configured direct
hook. The scan starts at a memory-indirect call immediately preceded by
PUSH 0, follows up to 16 instructions including direct jumps, takes
conditional fallthroughs and allows the lock call to 6230C. Each record
includes the instruction path so the reviewer can check the receiver
against the pointer passed to free. The scan cannot establish pointer
identity, class, timing or whether a zero argument is a delete flag.
It misses register calls, other argument sequences and longer paths.
The 96 other releases include potential teardown and unrelated objects.

### Enemy ownership across a bulk clear

`enemies.classes` checks allocation sizes against the deleting destructors.
All three take a flag. With zero, the caller separately frees the object.
The last column lists caller frees and their configured lab hooks.

| Owner | Size | Allocation calls | Vtable → deleting destructor | Caller frees |
| --- | --- | --- | --- | --- |
| Side +8 manager | 4C88 | 10B502, 1189E2 | 1A8548 slot 0 → 11BC0 | 10B47A enemy_manager_free |
| Enemy | 68E4 | 10D453 | 1A852C slot 0 → 11D40 | 10B375 enemy_free, 11E88 unhooked |
| Manager +4B48 scripts | 1220 | 10BC39 | 1A84F0 slot 2 → 11000 | 10B6D4 unhooked |

The factory at 10D410 has 27 direct call sites in the listing. These
include FECAE below the opcode 300 family and 1049DC in opcode 1012.
The factory embeds a node at +152C, sets side and root at +68DC/+68E0,
links it at manager +4B50 (10D5CC–10D5EB) and increments +4B78.
This matches the list walked by `stage.rs::capture_enemies`.

Priority 35 reads that head at 10B307 and invokes slot zero at 10B34D.
Bulk clear 11DF0 reads the same head at 11E40 and invokes slot zero at
11E60. Both reach 10A9C0 through 11D40, including mesh cleanup at
+67FC (C910 then 10AB40, enemy_child_free) and parallel script cleanup
at 10AB6B. Only the priority 35 path retires the outer enemy via Prism.

All five direct calls to 11DF0 are indexed. Manager teardown calls it
at 10B58D, and 117433/11743E clear both sides directly. The other two
are in the priority 19 branches described under dynamic lasers below.
In execution order the calls are pool clear 115A68, enemy clear 115A7F,
laser free 115B4F, or 115EB3, 115ECA, 115F9E respectively. The next
runtime check is whether either branch actually frees an enemy or laser
still referenced by a retained frame. Static reachability alone cannot
establish that overlap or attribute a Yuuma crash to these paths.

#### Enemy storage pressure and bulk releases

Use the `PRISM_STORAGE_TRACE=1` rematch fixture and coverage command above.
Adapter `51ebdb0f2ded51e2`, source `384e6f4c86f094bc`, stressed native
control `693348b866c6b135`. These trials still use native enemy storage.
The slot limits below apply only to the damage arena.

`storage_enemy_allocate` checks the factory return RVA `10D458` for scalar
68E4 allocations. Reconstruction changes a registry serial, not the physical
count. `storage_enemy_pressure` samples the latest roster before collection,
including newly expired held records. At each such boundary the coverage
reader checks physical count = active on both sides + held + detached. It
also tracks the physical peak between samples. Do not add independent peaks.

| Match | Peer | Physical peak | Linked peak | Held peak | Detached peak | Samples |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `2b6e07e2ac15a30d` (4 slots) | host | 473 | 429 | 176 | 35 | 20701 |
| `2b6e07e2ac15a30d` | guest | 480 | 429 | 176 | 34 | 21746 |
| `b5b830109853843f` (32 slots) | host | 472 | 429 | 176 | 39 | 20682 |
| `b5b830109853843f` | guest | 480 | 429 | 176 | 34 | 21709 |

Both guests peaked at round one frame 8632 (update 11440): 13 + 415
linked, 18 held and 34 detached. That is 12,888,960 backing bytes before
alignment, constructor images and checkpoints. All 84,838 samples reconciled.
Both trials matched 17,035 worlds per peer and passed both rewind checks
and the cross-round damage reuse check.

Under this trace only, `trace_bulk_enemy` observes 11E88 and forwards the
original free without modifying the registry or deferring the release. It
is **not** an ownership hook. Each peer observed 432 bulk frees and 28 or
29 immediate frees, all between rounds with no watched, held, detached or
replaying flag. This does not rule out mid-round bulk clears in other
fixtures. Never route dedicated storage to this unmodified free path.

Newly linked enemies referenced the same script pointer as their side's
manager, with one observed registry serial per side across the match. This
is not proof of script lifetime: 10B6D4 is still unhooked. ECL links had
live enemy owners; 24–27 distinct mesh generations per peer had a verified
owner and four distinct registered arrays. Neither those children nor the
shared scripts belong in a slab of outer enemy records.

#### Trial outer-enemy arena

On standalone v1.10c, add `PRISM_ENEMY_ARENA=1` and optionally
`PRISM_ENEMY_CAPACITY=128` (1�512, default 512) to the paired trial.
Only the network bridge trial installs the factory hook. Storage tracing
is optional. The verified thiscall at 10D453 forwards through D6B50 with
size 68E4 and alignment argument 4, retaining native locking. Only this
scope may take enemy slots at D6BA2, after recorded births. Check the
factory tag on both reconstruction and repeat, including native fallback.
Shared scripts, parallel contexts, list nodes and meshes stay separate.

At 11E88 the hook still forwards native pointers unchanged. For arena
storage both this and ordinary immediate releases require the exact live
slot generation, between-round state and idle rollback. Bulk removal does
not advance the gameplay allocator sequence. Neither route returns slots
to circulation until native reset returns. Deferred releases instead wait
for history collection. Rejected predictions retain their images and slots;
reset does not drain that quarantine. Physical peaks exclude withheld slots,
so they are not a bound on required capacity.

Source `384e6f4c86f094bc`, adapter `66fd30c6aa2ddf42`, stressed native
control `693348b866c6b135`. Both runs used 32 damage slots, timer and
quarantine reclamation, synthetic rematch pressure, storage and collision
traces, and rewinds 13910/13922. Earlier `ccd535f3a66f9529` failed before
play because the launcher rejected a startup marker; capacity is now
reported on physical births instead.

| Match | Slots | Peer | Arena births | Reused | Native births | Bulk arena/native | Physical peak |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: |
| `a87eac4bc229bb6a` | 512 | host | 7668 | 7179 | 0 | 432/0 | 473 |
| same | 512 | guest | 7640 | 7161 | 0 | 432/0 | 472 |
| `f3020b49feef4e23` | 128 | host | 4585 | 4457 | 3092 | 108/324 | 473 |
| same | 128 | guest | 4611 | 4483 | 3035 | 115/317 | 480 |

Both paired checks and damage audits passed. Across 84,812 reconciled
samples the coverage reader found no occupied-slot allocations or crossed
releases. All 68,140 finalized worlds matched the control. This tests one
source, not every character or mid-round bulk clear. `round_seed` follows the native reset return. The coverage reader rejects
any reuse of a withheld slot before this marker and counts its first fresh
birth afterward. For the 512-slot match, host/guest withheld 450/451 slots
and retained 39/28 detached slots at the first reset. Each peer subsequently
reused 49 bulk and 4 immediate releases across rounds. At 128 slots the
counts were 54/5 and 57/4 (bulk/immediate). No early reuse was observed.
Keep detached generations pinned: this evidence only covers native frees. The loading RNG discrepancy
remains separate and unresolved.

#### Playable arena trial and capture cost

`scripts/package-versus.ps1 -EnemyArena` selects `enemy-arena` without
`trial-replay`. This bridge uses 512 slots, no replay injection, no damage
experiments and no trace hooks. The default package remains `offline-lab`.
Only a fresh zeroed arena allocation borrows a single immutable 26,852-byte
constructor image. Native fallback still copies the exact allocation. For
pinned enemies compare each page under the registry lock, copy changed
pages directly, and check links, side, root and generation on the result.
New enemies and native storage retain the full-read path.

Paired standalone replay of `384e6f4c86f094bc`, zero delay, 75 ms extra
one-way latency, full logs, no synthetic damage or storage tracing:

| Run | Replay adapter | Match | R1 Hz host/guest | R1 p95 ms | Capture �s per corrected tick |
| --- | --- | --- | --- | --- | --- |
| Previous, native heap | `96edd6e62ae8cdad` | `35166bfe1d5afd3e` | 48.85/48.84 | 44.26/45.62 | 3657/3510 |
| Arena | `0d82af68f967d97e` | `5c1132efe32edbc6` | 49.27/49.26 | 43.29/44.58 | 3538/3458 |

All 17,035 finalized worlds per peer matched across runs. Capture time is
sum of `network_corrected.stage_us` divided by total applied inputs in R1.
The sample is small, and correction depths vary. Worst guest interval rose
from 234.86 to 245.94 ms. An earlier run `33b51498d53c85fb` matched the
13,994 R1 states but stopped before R2 input. Equal seeds, only initial B
different (2135589394 vs 1702655079); guest ANM slot 2 drew ten more at
tick four. Mixed 128-slot stress `a5182a42cb26530b` (adapter
`84af5f981e988a3a`) matched all R1 states, ten reconstructed births and
eight deferred generations on each peer, then hit the same R2 setup issue.
Do not infer an overall reliability improvement from this test.

#### Arena build: private rematch draws

After those setup failures, the playable arena variant now routes only
stream B calls from the identified synchronous loading child during ticks
0�15 through the private generator described above. This does not advance
shared RNG to a recorded prefix, change seed checks or carry scheduling
delays into the package. Later waves can differ from native-heap recordings.
The plain offline-lab variant remains unchanged.

Forced `--loading-test private` with `PRISM_ENEMY_ARENA=1`, source
`760df5aa8f328cea`, replay adapter `50df1305b94c313b`, match
`8486aeca551ed0b3`: 30 vs 10 private draws, both workers copied 605169786,
zero shared B advances from the loading child. Both rounds matched (3515
and 1736 finalized states). Pool heads still differed (64813 vs 64811).
Check slower loads beyond tick 15 and other ANM consumers separately.

#### Shared generation counter

10D538 reads 1D1A48 and copies it to enemy +6858 and 1D1A44. The factory
increments the low half, skipping zero, then puts manager +4C80 in the
high half of the **next** value at 10D593. Keep checking the current
enemy's side and root separately. Manager construction at 10D10 also
advances the counter (10FA4–10FDD), so counting enemy births alone
cannot reconstruct it. Prism snapshots both words as `enemy_ids`.
`id_stores` lists 12 absolute MOV stores including partial writes and a
third group in 10AFB0 for which the listing shows no direct caller.

#### Parallel contexts and shared scripts

Opcodes 15 and 16 reach 1682D0 via 16894E. It allocates a 1208 context
and a 10-byte (hex) node at 168311 and 16833B. Context +1018 points
back to the enemy. The node points to the context and joins the list
at enemy +121C. These offsets and sizes agree with `stage/replay/ecl.rs`.
Normal completion releases context and node at 16B571/16B5E7. Reset
F2F0 releases them at F327/F357. All four have lab hooks. F2F0 leaves
the head link at +1220 for its caller. Of nine direct calls, seven
have a nearby F220 initialization clearing that link at F2CF. The
remaining two are destructor paths (11CF2 and 10AB6B). See
`reset_to_init` for the pairs, matched within eleven bytes.

Enemy +1218 aliases manager +4B48 (10D59B–10D5A1). The loader 10B7A0
uses names at 2375A8, file pointers at 2385B0 and count 22F4EC.
16BCB0 grows an eight-byte-per-entry directory at script object +20C,
allocating at 16BD1B, copying old entries at 16BD98 and releasing the
old array at 16BDA1. Teardown frees the final array at 11C74 and the
manager cleanup frees file buffers at 10B672. A saved enemy pointer
depends on these allocations surviving. Verify their lifetime across
round changes before treating the directory as immutable.

### Fixed projectile pools

`pools` checks both destructor array spans and sized deletes against
[MANAGERS](../crates/th19/src/stage.rs). Counts are decimal.

| Priority | Manager bytes | First slot | Count | Stride | Array teardown | Sized delete |
| --- | --- | --- | ---: | --- | --- | --- |
| 37 | 815728 | +60 | 2001 | 1088 | DCAA | DCC1 |
| 38 | FF908 | +18 | 316 | CF0 | 14674 | 1468B |

At F62E1–F62EF the reset clears 813708 bytes starting at +60, exactly
2001 slots. F62FC passes index 2000 to D220, which scales it by 1088.
F6313 sets that last slot's +1044 to 5. F634D–F636D caps the range at
2000 despite D240 returning 2001. This agrees with the active slot
bound in [world.rs](../crates/th19/src/stage/replay/world.rs). The
manager snapshot includes the extra slot. The hook named `laser_delete`
at 1468B covers the priority 38 manager. Individual priority 36 lasers
have their own lifetime.

### Dynamic lasers at priority 36

130DF0 checks manager +38 against 512 and selects a factory at 130E21.
130E7D calls slot +14. On a nonnegative result 130E86 calls 15DF0 to
prepend the object's +8 node at manager +14. `lasers.classes` indexes
the 35 slots per class and checks each +88 destructor's sized delete.

| Selector | ECL | Call site | Factory | Class | Size | Init | Destructor | Captured |
| ---: | ---: | --- | --- | --- | --- | --- | --- | --- |
| 0 | 702 | 1033ED | 160C0 | 1A885C | 1F88 | 12FCA0 | 16030 | yes |
| 1 | 703 | 1036A0 | 14B70 | 1A873C | 1978 | 12B8E0 | 158F0 | yes |
| 2 | 711 | 103A81 | 14C50 | 1A87CC | 19B0 | 1286C0 | 149A0 | yes |
| 3 | 713 | 103871 | 14BE0 | 1A86AC | 2320 | 123E50 | 15940 | no |

All three stock layouts match [capture_lasers](../crates/th19/src/stage/replay/attacks.rs).
The fourth handler exists in the executable but 713 is absent from the
43 stock ECL files. The only other direct call to 130DF0, at 1255D8,
passes 2 during a curve split. No other direct caller of 14BE0 was
found. An indirect caller remains possible. A live 2320 object would
fail the current size check. There is no stock reproduction for it.

All four destructors call 16260. At 16286 it reads +868, releases
through 162B4 and clears the pointer at 162C6. The curve allocates
buffers at 1288F6 (+196C), 128914 (+1968) and 128F2B (collision
storage). Its slot +24 can free the first two at 1284F6 and 12853A.
The destructor has separate sites 14A2E and 14A72 and calls 14D30
for linked segments (14D5A). These sites are present in the hook
tables. A child release alone says nothing about the owner's lifetime.

| Context | Slot +88 with flag zero | Owner free | Direct hook |
| --- | --- | --- | --- |
| Priority 36 update | 13083A or 1308A0 | 1308C4 | laser_free, network lab |
| Manager cleanup 133D0 | 13473 | 13497 | none |
| F9AC0 after slot +18 succeeds | F9D07 | F9D33 | none |
| Priority 19 via 1168A7 | 115B23 | 115B4F | none |
| Priority 19 via 11687E | 115F72 | 115F9E | none |

The two priority 19 paths clear the bullet pool at 115A68 or 115EB3
before walking lasers. When owner +14 is zero, 11687E enters 115D80.
With global 1D1A38 zero, 115DE8 branches to immediate cleanup. Otherwise
115E5A sets bit 1000 at owner +140 and the routine returns. When +14
equals 30 decimal, 1168A7 enters 115A10, which requires that bit and
clears it at 115A52. These routines also signal the loading animation
at 1161FD and 115D03. A nonempty list is required to reach either free.

The most useful live check is whether any retained snapshot still owns
a laser at these four unhooked frees. Record the address, allocation
generation, side, manager count and oldest retained frame. Separate
round transitions from active play and check F9AC0's callers FA38B and
FB39A for mode applicability. Static analysis alone cannot attribute
a crash or a stale registry entry to these paths.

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
child. Replaying `91074d255b92a9f0` with `PRISM_ENEMY_ARENA=1`,
`--uncapped --loading-test playable` and 1,800 extra `[0,0]` input pairs
appended to the second round after `prepare` produced `4c5a2a42c02ff5c8`.
Both peers stopped at native frame 18320 after 20,640 matching round-two
worlds. The sole missing live birth was a non-array 0x200 object linked
at `Manager(0, 41) + 0x310`. This was presentation 320 frames after the
native award. Forced button continuation `f0b58319fbe0c467` reached an
unsafe immediate enemy arena release. Keep that guard and end rollback at
the confirmed result rather than checkpointing this presentation child.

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

## Yuuma C2 from release to cleanup

`charges.controllers` resolves controller offsets +C, +10 and +2C and
primary child +8 for all 19 characters. These give 11 distinct lower
charge methods, 16 level-two methods, 19 updates and nine child updates.
Offsets and RVAs below are hex. Counts, thresholds and times are decimal.

### Two ways to clear bullets on one release

Priority 30 enters E79E0 at E7867. At E82DC the charge field +94 must
meet the B720 threshold. E82F6 calls side root +38 → manager +18 →
controller slot +10. For Yuuma (1A9448) this is 25390. If controller
+110 is already nonzero, it returns -1 and skips the success branch.
Otherwise it sets +110 to one, replaces sprite +108 (CB3D0, CB960 with
script 10), resets timer +8C, and sets radius interpolation endpoints
+D4/+D8 to 64 and 260. The later +C call at E843B reaches 251F0,
which rejects an active +110 or nonnegative +8C.

* **Release frame.** On success the caller uses its own enemy manager
  to spawn `default.ecl:Ecl_EtBreakLv2` at E83E3. Its name is at 1988A4.
  The script contains one static opcode 615 site inside a loop. Its handler
  calls EE880 at 103DCD and 130C60 at 103DEF. Priority 35 follows release
  in the task order. The first executed instruction needs a runtime trace.
* **Subsequent updates.** Priority 29 runs before 30. At 10DF5F it calls
  +2C → 25520. The controller follows player +68C into +9C and updates
  sprite position. For 0 ≤ timer < 20 × (1 + mode), it samples +D4 via
  2C30 and uses that radius for EE770 (25798), 130C60 (257AF) and
  1200F0 (257D3). With mode one this covers timer values 0 through 39.
  After advancing the timer it resets only when strictly above the limit
  (25818). These bounds describe timer values, not guaranteed frame counts.

Both bullet walks test state +1044 for 1 or 2 and use EE950 on position
+650 and an expanded radius. EE770 additionally requires +14 zero,
writes +698 and takes a limit of 99,999 here. Both call EEB30, which
sets +1044 to 4 at EED3C. Both increment pool +815708 on a hit. A
second walk therefore cannot count a still-state-4 bullet again.
The laser walk at 130C60 skips state 1 at +1C and invokes slot +30 at
130CD6. In factory order those methods are 12C9F0, 12A040, 124930 and
15A30. The last returns zero immediately. See `charges.laser_clear`.

### Where the RNG advances

EEB30 can call EE9B0 at EECE3. Both Yuuma's 25782 and opcode 615's
103DC2 pass mode zero through their respective walks, so EE9BD exits
before modifying pool +815700 or drawing at EEA79/EEAAE. Those two
stream A calls require mode four and the incremented counter modulo
five equal to two or four respectively. Do not estimate RNG draws from
+815708. Other effect paths, including calls into the animation VM,
remain possible.

An independent loop at the **start** of 25520 runs even with a negative
timer. Priority 29 manager +1C accumulates credit. 148D00 adds credit at
148D88 and saves the position at +1D4. Its four direct callers include
priority 34 via 11B21E → 11CBCD and enemy processing via 10C436 →
11D4E0 → 11D88C, 11D8FD or 11DA6A. These tasks run after priority 29.

1. At 2556E the difficulty at 22B250 selects a threshold from 19F2D8
   (100, 90, 90, 80). 255AB subtracts it **before** comparing +3C
   with capacity +38. At capacity the loop exits with that credit spent.
2. Below capacity, +3C increments. The saved position and two stream A
   draws (25624 and 2568C) feed controller +28 at 256F1. The factory
   25870 can skip allocation on flag 80000. Otherwise the primary
   initializer has three more direct RNG calls. Controller +114 increments
   after the virtual call, even when the factory skips allocation.
3. 2585D enters 10D640 to walk the child list. Yuuma shares child update
   23D30 with seven other controllers. When +5C reaches +6C and the
   same flag permits it, 23DE3 spawns `ExAttack` on the opposite side.
   A nonzero child result leads to cleanup at 10D6C7. The manager's
   cooldown list +44 can later decrement +3C at 10E051.

### Snapshot and diagnostic coverage

Prism captures the full 0x120 Yuuma controller and 0x1FC priority 29
manager. The narrower `world.rs::attack_hash` samples +8C but omits
controller +110, the interpolation state, manager +1C, +38, +3C and
+1D4. Two equal attack hashes can therefore precede different spawn
counts and RNG advances. A useful trace compares those fields before
25520 and after 10E051, together with stream A and child count.

### Priority 27 damage records

The audit's `damage_records` section lists six direct allocator calls,
57 lookups and 13 retirements. Of 24 direct calls to radial creator
1200F0, 21 reach lookup 120240 before another call or branch. Sixteen
then set flag 0x10 without a null check, including Yuuma at 257F5.
Nazrin reads the flags at 1B528 before rewriting them. Four sites test
the result. The remaining three creators have no such straight-line
lookup. These are call sites, not counts of distinct characters.

**Why the immediate lookup should succeed.** 120083 initializes manager
+6410 to (side << 16) | 1. 11EAC0 takes a free inline node from +6440
or allocates 0xC8 bytes at 11EBBB. Both paths append to the active list
at +6414. The inline store at 11EB64 copies the current ID to record
+90. The overflow store at 11EC17 includes tag 0x1000000 from 14181.
Both paths advance the low 16 bits, skip zero and restore the side bits.
1201C9 and 12021F return the actual record ID, including the tag.

257DC selects a side using mask 0xF0000. 120240 rejects zero and
compares the entire ID at 120295 while walking from +6418. With a
consistent side table and list, the just-inserted record is reachable.
There is no task boundary or retirement between return and lookup. Even
an ID collision after 65,535 allocations could select an older live
record with the same tag, but would still yield a match.

**Damage and lifetime.** Yuuma passes 25 and one at 257BF and 257C1.
1200F0 initializes position +34, radius +18, timer +80 = 1, previous
timer +7C = 0, interval +A4 = 1, contribution +98 = 25 and callback
+B8 = 0. Priority 29 creates the record after priority 27 has run.
Priority 35 can consume it in the same update.

* Enemy routine 109980 calls 120450 at 109B04 and 109C7D. The collector
  checks timer change, interval, cooldown +AC and nonzero contribution
  before the hit test at 1205AC. Target filtering still applies. Flag
  0x10 sets an optional output at 1206D0. The contribution enters the
  sum separately at 120743.
* The collector clamps side stats +B4 to 0..100. With a nonzero value
  and squared distance at most 2304, 12085D adds half the sum rounded
  toward zero. Player +2274 caps the result. The 109C7D path then
  scales by player +2270, allows further adjustments and can subtract
  from enemy +5008 at 109E68. A hit need not remove 25 HP.
* The radial default limit +A0 = 0x98967F bypasses retirement at
  120799. Priority 27 updates the timer and calls 120320 at 11FB94
  when it reaches zero or below. Retirement unlinks the node, returns
  inline slots to the free list, clears +90 and frees tagged records
  at 12041D. Prism installs the `manager_27_overflow_free` hook there
  only when `network_lab()` is true.

Prism copies all 0x6484 manager bytes, including 128 inline slots.
`capture_overflow` checks the active chain, node owners, back links,
tail and overflow tags. It does not verify the free chain or agreement
between the ID side and the global side table. For a fault at 257F5,
compare those fields and the full returned ID across restore.

### Player shots can outlive a snapshot

The other side of this lookup is a separate pool in priority 28.
The player manager spans 0x14C48 bytes. Its shot pool starts at +22F8.
14F39A..14F421 walks 0x12800 bytes in steps of 0x128, giving **256
inline shots per player**. The active head at pool +12840 is player
+14B38. The free head is pool +12868.

1. DEA13, 14FA89 and 14FCA7 call 14F150. An empty free list leads
   to a 0x128-byte allocation at 14F20E. 2F170 sets shot +118 to
   0x1000000. 14F263 links the shot at the active head and 14F280
   stores the tagged ID at +10.
2. 14E960 initializes the shot. 14EF4B creates a damage record via
   11F320 and 14EF5A saves its ID at shot +DC. On successful lookup,
   14EF77..14EF84 writes callback index one and the shot ID into
   damage +B8 and +94. Yuuma's radial record skips this callback.
3. 120718 dispatches through table 19AF54. Slot one points to 11E610.
   11E9F0 searches player +14B38 for shot +10 equal to damage +94.
   A miss returns zero, immediately dereferenced at 11E61D to read
   shot +50. A null callback there selects default hit handler 14FBA0.
4. With shot +114 clear, the default path assumes a valid animation
   at 14FBCF and resolves shot +DC at 14FC40. 14FC47 passes that
   result directly to 120320, which reads +90 at 120329. Ordinary
   shot retirement 14F020 checks the lookup at 14F062 before retiring
   damage, unlinks the shot and frees tagged shots at 14F114.

**Shot identity.** 147BB6 passes player +22F8 and the side at player
+14C40 to 14F340. The pool saves the side at +12938 but initializes
the counter at +1288C to 1 on **both** sides (14F5C7). 14F1EB and
14F280 use the current counter for an inline shot. Only then does
14F283..14F2A4 advance the low word, substitute 1 on wrap and combine
it with side shifted left 16 for the next allocation. The first P2
inline shot can therefore have ID 1. Track shot IDs within a player's
pool and a simulation branch.

11F348..11F36A uses damage manager +647C to set damage +C4 to the
side table entry at 1D1A60 + side × 3C. 11E9F0 obtains the player
from that entry +4 before matching damage +94 against shot +10.
The reverse link at shot +DC holds a separate **damage ID**. Its
heap tag says nothing about shot storage. 14F0AD..14F0F4 tests the
shot's own +10 against +118 to decide free-list insertion and tests
the saved ID again after clearing +10 to decide whether to free.
The static index records the offsets under `damage_records.shots`.
The confirmed world's `shots` digest in `world.rs::shot_hash` walks
the 2,000-slot bullet pool, so it cannot establish player shot occupancy.

**Coverage gap to measure.** The player snapshot includes inline shots,
list pointers and the counter. Although 14F20E has no direct hook,
D6BA2 passes the original size to the hooked allocator. The spawn
recorder accepts 0x128 through the bomb size table (Mamizou), so it
can save the initial allocation bytes. I found no traversal that
copies subsequent heap shot state or direct release hook at 14F114.
Restoring a list after a heap shot changes or is freed could restore
a pointer without its target state. The priority 27 hook covers only
the damage record. Stock play reaching shot overflow remains unverified.
Measure peak active shots per side, hits at 14F20E and 14F114, and
whether any retained snapshot spans those lifetimes. At restore, check
both directions of the shot +DC and damage +94 relationship for live
callback-one records. No failing replay has yet tied this to Yuuma.

The audit also searches disassembled code for immediate stores of
0x1000000 to register-relative dwords (`damage_records.tag_stores`).
13FFE and 2F301 occur in the 128- and 256-slot constructor loops.
14181 and 2F170 belong to the corresponding single-record constructors.
B2F86 writes a stack local. This narrow search identified no third
pool. It misses computed tags, other constants and untagged allocations.

### Shot, damage and animation lifetimes

The `shot_lifetimes` index checks native call paths and counts card
hooks. With `--sht`, it also lists direct animation lookup, signal,
removal, damage lookup, retirement and default hit edges for 17 stock
callback slots. A row selecting a callback establishes a possible
path. Branch conditions and actual group selection still matter.

**Creation.** 14ED5B calls CB960 with zero flags. The list base is
manager +714 or +734 depending on manager +710. With both 0x02 and
0x04 clear, CBB84 calls CBF30, which appends the +50C link
to the first list at that base. CBF89 increments manager +8200F7C,
keeps the low 16 bits and skips zero. CBFBE stores that serial in
the high half of animation +4D8 and the slot number from +4DC in
the low half. Shot +14 receives the full ID at 14ED64. All 40 indexed
card classes point the intervening +28 hook at 7B30, which just
returns zero. The lookup at 14ED9C must succeed. On a miss, 14EDAB
clears the ID but still falls through to the +4CC read at 14EDAE,
before allocating damage.

**Lookup.** CB8B0 checks a pooled slot at manager +754 + index × 64C
for a live byte at +644 and full ID equality at +4D8. Pending removal
at +578 does not invalidate the ID. Low word FFFF instead searches
the four active lists. The allocation fallback at CAE25 requests
0x634 bytes and CAE41 sets +4DC to FFFF. Prism's animation walker
requires in-pool links, so an external active node would fail that
check. Stock use of the fallback remains unverified.

**Damage can end first.** A hit can leave a linked shot in state 2
(+9C). These are the successful damage retirement paths found in
the default handler and directly in stock SHT callbacks.

| Handler | Calls 120320 | Shot +DC after retirement |
|---|---|---|
| Default with +114 clear | 14FC47 | Cleared at 14FC4C |
| Hit 3 | 14C71A | Cleared at 14C72F |
| Hit 4 | 14C3DA | Cleared at 14C3F0 |
| Hit 9 | 14A8DA | Cleared at 14A8EF |
| Update 2 | 14D917 | Retained on return |
| Update 9 | 14CCA8 | Retained on return |

Yuuma groups 10 and 11 select hit 3. Both lookups at 14C652 and
14C709 check for a miss. Update 2 appears in shared group 21 and
in Marisa and Saki rows. Update 9 appears in Marisa groups 10 and
11. Both update paths check the damage lookup, set state 2, signal
the animation and clear a firing gate. A nonzero +DC in that state
can be historical. The common sync at 14E2A1 skips a missing record.

**Animation can end first.** Priority 14 uses CCCC0 on the second
heads (+71C/+73C). Priority 42 uses CCE00 on the first heads
(+714/+734), including ordinary shot animations. At CCE35..CCE6F
either +578 equal to one or a nonzero BD660 result with +578 zero
queues removal via CCAF0. CCB68 sets +578 to two. CCE87 drains via
CBBD0, which clears the pooled live byte at CBD0C and ID at CBD44.
This can happen after priority 28 has already updated the shot.
On its next update, even state 2 reaches the animation lookup at
14E062 on the common path. A miss leads to retirement at 14E06F.
Conversely, when the shot retires first, 14F030 calls CB3D0, which
marks a resolved animation +578 equal to one, visits its children
and clears the caller's ID even on a miss.

**Side selection.** Prism's sprite list snapshot starts at +714,
excluding +710. The priority 28 entry 146070 jumps to 146320, which
copies player +14C40 to animation manager +710 at 14633F. The call
at 1466FF repeats this setup at 1483ED. Other code can change the
selector between spawns, as 10F145 and 10F185 do for opposite sides.
Check the selector at publication before treating its omission as
a restore defect. Both list bases use the same sweep priority.

**Restore check.** Prism saves the serial and walks active links
and a bounded free prefix in `stage/replay/animations.rs`. Link
consistency alone cannot establish shot identity. Compare the full
ID, live byte, +578 and shot state at the same priority on both runs.
For a missing animation after priority 42, check whether the next
priority 28 retires the shot before damage collection. At dispatch
of callback one, require a matching shot. For the default hit path
with +114 clear, verify both animation and damage before use. Also
track the collecting record through callback return since 120722
reads +98 and 120728 updates +9C even if the callback retired it.
These are static checks to target in a replay. No observed crash
has been attributed to this ordering.

### Damage collection across a hit callback

The `damage_collection` index records eight instructions accessing the
current damage record after dispatch and two stock hit handlers that
write through the retired record pointer themselves.

**List order affects same-pass eligibility.** 120450 starts at +6418
and seeds a cursor at manager +6428 indexed by +6438. Before processing
the current record, 12054D saves the next node locally and 120554..57
advances the cursor to its successor. 12079E resumes from the local.
The allocator appends at the tail (11EB50..59 or 11EC03..0C). Assuming
only the current record retires and no nested pass changes the cursor,
consider a callback appending R to the same manager while processing A.

| List at A | Saved next | Advanced cursor | Can this pass visit R? |
|---|---|---|---|
| A | null | null | No |
| A, B | B | null | No |
| A, B, C | B | C | Yes, processing B reads C's new next link |

Visiting R still subjects it to timer, target and collision checks.
This matters for callbacks creating radial damage during collection.
Yuuma creates her radial record at 257D3 during priority 29, before
collection starts. That radial record has +B8 zero and
skips 120718. It can still occupy a position in the list. The presence
of hit 3 in her SHT does not establish that C2 runs hit 3.

**Two damage values.** 1206DA caches +98. After the callback, 12071F
uses a nonnegative return value instead for the sum at 120743. The
counter update at 120722..28 reloads +98 from the original pointer
and adds it to +9C regardless of that override. The collector also
reads +B0, optionally copies +34..3F, tests flags +14 and compares
limit +A0 with +9C. Shot creation sets +A0 to 0x98967F at 11F47A,
which bypasses the second retirement at 120799 while unchanged.
120320 itself returns early on zero +90, provided storage is valid.

**Which record gets written?** Hit 3 creates a radial record at
14C649 and resolves it at 14C652. It then reloads the original
shot's +DC at 14C6ED, resolves it at 14C709 and retires that result
at 14C71A. ESI still holds this second result. 14C739..60 copies
0x48 bytes from shot +54..9B into retired record +34..7B. Hit 9
does the same at 14A8F9..14A920. Hit 4 copies into the new radial
record at 14C38D..AE before retiring the original. With consistent
IDs the retired original is also the collector's current record.

**Storage determines the risk.** Inline retirement returns the slot
to the free list. The copy leaves the links and cleared +90 intact.
For tagged overflow, 12041D can release storage before these accesses.
Prism's network release hook routes through `prism_free`. In
`stage/replay/retire.rs`, watched allocations from the preceding
snapshot and verified speculative releases can be deferred. An
unwatched allocation can fall through to native free, including a
record born and retired between captures. A snapshot-only census
can therefore miss the relevant lifetime.

**Can a new shot hit before capture?** Priority 28 can create a shot
after the timer pass at priority 27. In 11F320 the remaining timer
at +80 starts one higher than +7C. The interval +A4 is one and the
cooldown +AC is zero. This passes the equality, remainder and cooldown
checks at 120560..84 on the birth update. Damage +98 must be nonzero.
Target filters and collision at 1205AC still apply. Of the two priority
35 calls to 120450, 109B04 pushes one at 109AD1, skipping dispatch
and the counter write via 1206D6..E0. 109C7D pushes zero at 109C4B,
allowing both. There is no general one-update grace period here.

**Which target geometry can trigger a hit?** In the dispatching enemy
pass, 109BF6 loads enemy +516C. A set bit in mask 0x21 skips this
path. Enemy +120 must compare greater than zero at 109C1F. The test
at 109C34 then selects the arguments to 109C7D. Both branches pass
enemy +48 as the target position.

| Enemy +516C bit 0x1000 | Target arguments | Fresh shot collision call |
| --- | --- | --- |
| Clear | Null extent pointer, radius from +120 divided by 2 | 11E736 → D44E0 |
| Set | Pointer to +120, value from +130 in XMM3 | 11E6DE → D2C30 |

11F373 clears shape bits 0xE before 11F376 sets bit zero. With these
flags, 1205AC enters 11E670 and the extent pointer selects the helper
at 11E68B. A false return skips the record at 1205B3. The constructor
also zeros +B0 and +A8. This bypasses the group 1..4 comparison at
1205BF on first use. A nonzero target ID can then be stored at +A8
at 120615 and suppress a repeat against that ID. Later filters still
apply. The audit indexes these calls under `damage_collection.shot_collision`.

The synthetic test
`damage_storage_requires_a_capture_before_retirement_is_deferred`
exercises both sides of the checkpoint boundary. A fresh unobserved
0xC8 allocation falls through `retire::defer`. Unlike a recognized
transient laser or ECL pair, its allocation and free fail
`spawns::transition` with `unaccounted allocator event`. That check
happens after the native update, too late to protect a hit callback's
caller. Reusing the address for a later allocation and capturing it as
`manager_27_overflow` arms deferral. Collection then waits until the
last snapshot referencing the address expires. This test models
allocator bookkeeping without accessing freed memory. It does not
establish a same-update hit in a stock match.

For a replay probe, correlate 11EBBB, 120718 and 12041D by allocation
generation, record address and full ID. Record actual release versus
deferral, callback slot, list order and the first divergent access.
Separate overflow of the original shot damage from overflow of the
new radial record. Only the former explains the post-retirement
accesses above. No failing replay has established that overlap.

### Stock player shot patterns

The optional `shot_patterns` index follows loader 147B84..147BB1.
Each of the 19 files has 40 signed offsets at +F0. The first 38 are
relative to +190 and the final two are -1. Each group contains 0x78-byte
rows and a four-byte -1 terminator. Of 722 groups, 267 are empty.
There are 1,338 rows. Group numbers below are decimal and zero-based.

**Pool pressure.** All three direct callers of 14F150 check row +29.
Only type 2 consults the dword indexed by row +38 at pool +12894
(DEA03, 14FA7D, 14FC9B). The constructor clears 30 dwords at 2F3AE.
14EB4B marks a key busy. 14CCCD and 14D93C clear keys during shot
shutdown. The 71 type 2 rows use keys 0..19 and 29. The other 1,267
rows bypass this gate. There is no overall 256-shot check here.
The 14FC60 path has no direct caller in the disassembly.

Priority 28 reaches the allocator through 146CCB, 14F824, 14E7F5,
14FA89 and finally 14F20E on an empty free list. 2FC70 divides the
clamped power value by its clamped divisor, giving group 0..4.
14F9A9..14F9BC adds five when player +2070 is nonzero. 14F990 also
has other callers passing their own groups. Its timing test uses
period and phase at +0/+1 on the first clock, or +32/+33 on the
second clock when +32 is nonzero.

`attempts_120` models one group called continuously with first clock
0..14 repeated and second clock 0..119 (wrap sites 14E874 and 14E8CC).
It counts schedule matches before checking busy keys. `peak_attempts`
is the largest single-tick count. These assumptions exclude input
transitions, timer scaling, group changes and card callbacks at 14E82A.
Applying this model to groups above nine is hypothetical.

* Reimu group 9 has ten rows due together every third tick. With an
  empty pool and no retirements, the 26th volley at tick 75 would
  cross capacity. The group schedules 400 attempts in 120 ticks.
* Yuuma group 7 schedules 24 attempts in that window. Her groups
  10 and 11 would schedule 72 and 32 under the same clocks.

Actual occupancy depends on retirement. 14DFB3 can reject a shot via
its update callback. 14E062 resolves its animation and the bounds
checks through 14E275 can also lead to 14E06F. Reimu group 9 is a
useful first measurement case. The schedule alone cannot establish
that 257 shots coexist.

**Callback and RNG coverage.** 14EA65..14EA9A maps row +48/+4C/+50/+54
to shot +44/+48/+4C/+50. Stock data selects 18 initialize, 12 update
and eight hit callbacks. Row +50 is always zero. The audit adds these
38 targets as graph roots, yielding 45 additional methods including
callees. None of the added methods directly calls the indexed object
or array allocators or frees. Three hit handlers (14C5F0, 14C2F0 and
14A7B0) do create radial damage records through 1200F0.

Nine callbacks contain 14 direct calls to 2540. Thirteen use stream A.
Hit slot 5 uses stream B at 14BF86 and occurs in group 24 of every
file. Counts describe code sites, not draws per frame.

* Reimu groups 6..9 use hit slot 1. 14DA96 draws from stream A before
  animation creation at 14DBC0. Four more draws at 14DBDA, 14DBEE,
  14DC02 and 14DC16 feed animation bytes +4AE/+4AD/+4AC/+4AF before
  14DC27 enters default hit handling. Trace those four color draws
  separately from the first draw and from any RNG inside animation
  creation. Moving them to a private stream would change subsequent
  stock gameplay draws even if the colors have no gameplay effect.
* Two of Yuuma's three group 10 rows use initializer 14. Its stream A
  draw at 14BA48 affects shot angle +70. All five group 11 rows use
  initializer 15, whose draw at 14B9A8 changes position +54. The
  initializer runs after damage registration. 14E2B0..14E2C5 copies
  current shot position and processes angle on the next successful
  damage lookup. These draws directly affect simulation.

### Which shot groups actually run

`shot_patterns.sources` separates direct callers from definitions.
The file alone overstates which callbacks a character can use. Of
29 direct calls to 14F990, one is the ordinary player path at 14E7F5.
The other 28 belong to 17 priority 29 controller updates. All groups
12 through 19 are empty in stock data.

**Yuuma and Yachie are the two exceptions.** Starting at each character's
lower release, level two release and update, the direct call graph
reaches damage allocator 11EAC0 but never shot allocator 14F150. Yuuma's
groups 10 and 11 match Seiran's byte for byte, including the RNG-using
initializers. Seiran selects them with writes at 18D05 and 1BF18.
Yuuma uses the same controller offset +D8 for interpolation, writing
64.0 at 252DB or 260.0 at 25460. Her update calls 2C30 at 25776.
The trace gives no reason to attribute those groups' random draws to
Yuuma C2. Indirect calls remain outside the direct graph.

**Controller clocks.** These four controllers pass +8C as the first
clock. Seiran and Aunn pass zero as the second. Suika and Enoko pass +8C for
both. Each release sets the group field and the update checks its
timer before calling 14F990. The table counts matches for one uninterrupted
window from zero with unit timer steps, before any retirement or gates.
Each cell gives ticks, total attempts and peak attempts in one tick.

| Controller | Group field | Lower, group 10 | Level two, group 11 | Calls |
| --- | --- | --- | --- | --- |
| Seiran | +D8 | 30 / 18 / 3 | 200 / 34 / 2 | 14156C, 1415AE |
| Aunn | +D4 | 30 / 60 / 2 | 90 / 180 / 2 | 13ED9C, 13EDDC |
| Suika | +D8 | 80 / 280 / 5 | 180 / 810 / 7 | 26DBC, 26E42 |
| Enoko | +D8 | 10 / 3 / 3 | 60 / 24 / 6 | 2A69F, 2A730 |

Suika's 810 attempts make her a useful stress case alongside Reimu.
Her nine group 11 rows are type zero. The bounds check at 14E0D9
starts at age 15. Types 2 and 8 bypass it at 14E096 and 14E09E.
All 60 Aunn charge rows are type 8. At age 50 their +34 timeout
causes 14DF6D to signal the animation and reset shot age to -999.
The shot can remain linked until its animation disappears. Orin's
four type 8 rows instead use timeout 999 and update callback 14ADC0,
which checks age 130 at 14AFA9. Counting only visible projectiles
can miss slots awaiting cleanup.

### Measuring damage pool pressure

The shot path pushes 0x98967F at 14EF32 for the timer copied into
damage +80 at 11F443..46. This is separate from the identical +A0
limit stored at 11F47A. Ordinary shots can therefore retain records
until a hit or cleanup. At unit speed Yuuma's one-tick radial record
instead expires at the next priority 27 pass. Neither scheduled shots
nor visible bullets measure occupancy.

In a `trial-replay` build, the existing priority 27 walk reports
`damage_population` for each side. 11FFC4 stores the native side at
+647C and 11FFF8 publishes the manager in that side's table. The
probe counts linked records, callback-one records and validated heap
nodes independently. Heap nodes can survive while inline slots return
to the free chain. Count them directly even below 128 active records.
Use `scripts/replay-trial.py` with the two archives and standalone game
as above. The pacing report from `scripts/verify-versus.py` includes
each maximum and the first native frame at peak population. Counts
include speculative and resimulated snapshots. They can miss objects
created and retired within one update.

The original guest log for `384e6f4c86f094bc` (build `06668e5f`) stopped at native frame
10171. Its `unaccounted` event identifies allocation 91641, a live
200-byte non-array object. Two links in `Manager(0, 27)` point four
bytes into it. Offset 25424 is 0x10 + 127 × 0xC8 + 8, the last inline
record's next pointer. Offset 25636 is 0x6424, the active tail. This
is evidence of a heap damage node even though the old log has no
population counter. The manager number here is dispatch order.

Both local peers reported these round-one maxima independently.
The shot and heap columns are separate maxima across all captures.

| Source → replay | Native side | Active peak | First frame at peak | Shot peak | Heap peak |
| --- | --- | ---: | ---: | ---: | ---: |
| e57f8d584ad1f0f2 → 73c5abac841f584a | 0 Yuuma | 22 | 3113 | 10 | 0 |
| Same | 1 Saki | 31 | 292 | 27 | 0 |
| 384e6f4c86f094bc → 423b7a2caa37e12e | 0 Enoko | 116 | 9021 | 39 | 0 |
| Same | 1 Suika | 133 | 10174 | 88 | 10 |

**Stock damage overflow confirmed.** On both peers Suika's first heap
record appeared at native frame 10171, matching the old failure.
Of 129 records, 51 had callback one and 78 did not. At 10175 ten
heap records remained among 133 active. At 10212 one remained among
26. This explains why the old dispatch label cannot be used as a
player ID. The new capture handles this case. The peers agreed on
13,994 shared states in round one. The source ended mid-round after
13,902 recovered inputs. Subsequent play, including rounds two and
three, is a local continuation.

The Yuuma source stopped on both peers at 3138 with an unverified
callback-zero animation effect of 14,336 registered bytes. Its replay
continued past that stop with 3,258 shared states in agreement.
Neither side showed sustained damage overflow in this case.

### Who filled priority 27?

For a local paired replay set `PRISM_DAMAGE_TRACE=1` in the environment
of `scripts/replay-trial.py`. The trial DLL observes the six calls to
11EAC0 and thirteen calls to 120320. Five constructors share a checked
EBP prologue, so the probe saves the caller's return RVA. The inlined
2D9F5 path needs only the site. Birth reads the full ID at +90 before
the constructor finishes. Retirement samples tagged IDs and callback
indices before entering 120320. Untagged nonzero IDs emit
`damage_inline_retire` without entering the heap decision tracker.
`damage_records.retire_paths` labels all thirteen call sites. In particular,
14F068 is shot cleanup and 14FC47 is a default hit. The snapshot walk records ID, callback
and flags at 96 or more active records or while any heap node remains.
Run the following with the paired output archive and fresh audit index.

```text
python scripts/damage-trace.py HOST.zip INDEX.json 9021 10171 10174 10175 10212
```

The reader groups identical first-round captures and rejects conflicting
caller assignments for a sampled ID across predictions. A full ID can
repeat on rewind or counter wrap. The reported birth and retirement
frames are sets of observations, not allocation generations.

The extended trace saves the ID and callback before 120320 clears +90.
While the native routine runs, `prism_free` matches the exact pointer
on the same thread and records the live registry serial. On return,
`damage_retire` reports `immediate`, `deferred` or `unobserved`.
`damage_release` marks the handoff to native free in `release_retired`.
Check each peer separately. Serial numbers are local. A rewind can
repeat the decision for the same generation or cancel a retirement.
A missing handoff alone does not establish a leak. Speculative records
without a registry serial cannot be paired by this reader.

**World effects own gameplay damage.** At 109ED0 nonpositive enemy
health can lead to 10C1F0. Subject to enemy flags at +63A0, 10C436
calls 11D4E0. Its other direct caller is Tsukasa's update at 1EA17.
11D53D allocates a 0x78-byte priority 34 object (`world_1`, link +50).
11D800 calls 11CC70, which creates radial damage at 11CD74, saves the
full ID at object +64 and adds flag 0x20 at 11CD8E. 11C911 resolves
that ID to update radius +18. Cleanup checks the lookup at 11C863,
retires surviving damage at 11C86E and frees the object at 11C891.
Prism captures the object and the priority 27 record separately.
Restoring only one can leave a stale ID or a wrong radius.
The flag also has a direct gameplay use. At 12075C the collector checks
bit 0x20 and on a successful target lookup at 12076F sets bit 0x02000000
at enemy +63A0 (120778). This is distinct from the 0x20000000 test
at 10C3D9 controlling the effect creation path.

Suika's bomb vtable +8 points to 25C80. Its active branch creates one
radial record at 25FDB and two at 26071 using the same +108 position
for both loop iterations. Each receives timer 1 and flag 0x10. Both
sites ran during the replay. Neither contributed to the peak below.

Both peers in rerun `e249bacec899b570` of `384e6f4c86f094bc` agreed on
these counts. Parentheses give the heap subset of each column.

| Native frame | Side | World effects 11CD74 | Shots 14EF4B | Total |
| ---: | --- | ---: | ---: | ---: |
| 9021 | Enoko | 113 (0) | 3 (0) | 116 |
| 10171 | Suika | 78 (1) | 51 (0) | 129 |
| 10174 | Suika | 75 (2) | 58 (5) | 133 |
| 10175 | Suika | 73 (2) | 60 (8) | 133 |
| 10212 | Suika | 5 (1) | 21 (0) | 26 |

The first spill at the historical stop is world damage ID 0x1014296.
All subsequent events here are local continuation. That ID and
0x10142A0 expired via 11FB94 at 10201 and 10213. Eight callback-one
records born at 10172..10175 reached default hit retirement 14FC47
at 10185, 10187 and 10189. None retired via hit 3 or hit 9. These
are heap **damage** records. The owning shots can still be inline.
The first version of this probe recorded retirement only.

The native probes also saw eight Enoko world damage IDs 0x1000B95
through 0x1000B9C born at 10292 and retired at 10332 via 11FB94.
These events followed the last population capture (host 10268, guest
10263) during transition. Keep them separate from the snapshot maxima.

### Release timing under rollback

The extended trace (`6c34d7a7ff9df6e4`) found **no premature free for
the eight Suika shot hits**. On each peer each of the ten Suika
damage allocations had a distinct registry serial, a deferred free
and one later handoff to native free. These retirements are all in
the local continuation. The original recording ended at first spill.

| Damage IDs (hex) | Retirement path | Native frame | Native free |
| --- | --- | ---: | ---: |
| 1014298 | Default hit 14FC47 | 10185 | 10193 |
| 101429C..101429F | Default hit 14FC47 | 10187 | 10195 |
| 10142A7..10142A9 | Default hit 14FC47 | 10189 | 10197 |
| 1014296 | Timer 11FB94 | 10201 | 10209 |
| 10142A0 | Timer 11FB94 | 10213 | 10221 |
| 1000B95..1000B9C (Enoko) | Timer 11FB94 | 10332 | Immediate |

The eight-frame delay follows from `MAX_REWIND = 8` in this run.
The normal capture path retains nine states including the current
one. The last state before a retirement at F drops at F + 8.
`retire::collect` validates the generation and excludes every address
still present in that history. The actual criterion is checkpoint
membership. Dropping a confirmed prefix, replacing a speculative
suffix or ending a round can shorten the delay. The last row occurred
after confirmed knockout cleared history and called `discard_retired`.
Those timer retirements did not return through the hit collector.

Corrections in the 10171..10221 window occurred at 10172 on the host
and 10174..10175 on the guest. These covered births. Neither peer
rewound a hit retirement in this window. The trace establishes storage
lifetime through the synchronous callback return. It does not validate
the values written by the collector.

### Rewinding Suika's eight heap hits

For source `384e6f4c86f094bc`, set `PRISM_DAMAGE_TRACE=1` and
`PRISM_DAMAGE_REWIND=13922` for the local paired replay. The latter
is a zero-based network index. The original source stops printed during
input recovery precede the local replay. Use the resulting paired archive
for both seats in the verifier.

```text
python scripts/verify-versus.py HOST.zip HOST.zip --pacing
python scripts/damage-trace.py HOST.zip INDEX.json 9021 10171 10174 10175 10212 --rewind-index 13922
python tests/test_damage_trace.py
```

Only a traced first-round archived trial can request this correction.
It needs all nine checkpoints and no concurrent network correction.
The reader expects an isolated interval with an advancing native clock,
two population samples per update and no new heap damage births.

Match `5701b306b6dd62a0` (adapter prefix `8adf201af80ed911`) reached
logical update 14012 at native frame 10190. Both peers restored 10182
and reapplied identical inputs through 10190. All 16 population samples
matched the original pass. The independent repeat matched all 54,943,794
final checkpoint bytes on each peer. The eight 14FC47 retirements in
the table above occurred in the same order with the same per-peer
generations on the original and both replays. Each generation had one
handoff at the frame listed above. All three rounds agreed on 17,035
shared states and input pairs. The forced correction occurred in the
local continuation, after the last recovered submission.

**Same-update hits occurred in inline storage.** Both peers saw the
same 28 distinct frame/ID pairs on Suika's side at detailed captures
from 10139 through 10164. For example, at 10139, 14EF4B created IDs
0x141C3 and 0x141C5. Callback-one records retired at 14FC47 before
the population walk and were absent from the active list. Across the
whole first round the probes saw 1,294 such same-frame inline pairs on
the host and 1,201 on the guest, including speculative histories.
Detailed lists are only available near capacity or during overflow.

No heap birth retired before its first capture in this trace. The first
spill at 10171 came from world effect 11CD74. The eight heap shots born
at 10172..10175 survived to 10185 or later. The next discriminating
case is a point-blank shot from 14EF4B with all 128 inline slots occupied.
Check for a tagged birth and 14FC47 retirement before the same side's
next capture, then inspect the free decision and collector accesses
after 120718. A missing snapshot entry alone cannot establish a hit.

### How close did a new shot get to spilling and hitting?

Add `--pressure` to the damage reader above for traces with inline
retirement events. Start at each side's captured active count minus
overflow and undo that update's events in reverse order. Undoing an
inline retirement adds one slot in use. Undoing an inline birth removes
one. Heap events leave this count unchanged. The reader checks each
birth tag against exhaustion, checks IDs when detailed lists exist,
and drops pending events at correction and tick boundaries. This infers
occupancy from the hooks. It does not read the native free chain at
manager +6440, which 11EAE8 tests before branching to heap allocation.

On both peers of `5701b306b6dd62a0`, the highest occupancy immediately
before a same-update default hit's birth was **111 of 128**. Suika
ended 10146 with 107 active. At 10147 one timer expired, then five shots
were born before shot damage ID 0x14202. That sixth shot hit at 14FC47
in the same update. Occupancy peaked at 113 and ended at 109. The shot
would have needed 17 more occupied inline slots at birth to spill.

The first heap shot arrived at 10172. At 10173 three inline retirements
opened slots before seven shots. The first three used those slots and
the last four spilled. A world effect then spilled too. Three older
inline records retired later, leaving 125 inline plus seven heap at
capture. This explains why an active count over 128 does not establish
that the next shot must spill.

#### Suika heap shot collision checks

Add `PRISM_DAMAGE_COLLISION=1` to the paired replay settings above.
The probe at `1205AC` records the native result from `11E670` for heap
records with callback 1. A zero AL at `1205B1` skips to `12079E` before
the group checks and callback dispatch. Preview queries from `109B04`
cannot dispatch even on overlap. Keep them separate from `109C7D`.

```text
python scripts/damage-trace.py HOST.zip INDEX.json 10172 10173 10175 10187 --pressure --collisions --rewind-index 13922
```

Match `95790cc813dad7f5` (adapter prefix `c283e62d0507f938`, same
source) agreed on 17,035 finalized states and delayed input pairs over
three rounds. These shots occurred during local continuation after the
recorded inputs ended. Both peers saw the same 1,070 distinct first-round
birth queries. Identical predictions count once. All 896 preview and
174 dispatch-enabled queries missed on the birth update.

| Native birth frame | Heap shot IDs (hex) | Dispatch-enabled birth tests | Closest centers | First dispatch-enabled overlap |
| --- | --- | ---: | ---: | ---: |
| 10172 | 1014298 | 23 | 56.40 | 10185 |
| 10173 | 101429C–101429F | 88 | 75.59 | 10187 |
| 10175 | 10142A7–10142A9 | 63 | 75.70 | 10189 |

The nearest birth pair was a 16×16 shot and enemy 72321 with radius 12.
Even allowing the full half-diagonal of the shot leaves about 33.09
units of clearance. All four 10173 shots first overlapped enemy 72027
with dispatch enabled at 10187. The forced rewind from 10190 to 10182
repeated collision order, results and eight deferred retirements on each
peer. It covers hits on existing records. A heap shot born and retired
before its first capture remains unverified.

#### Moving Suika before the spill

Keep `PRISM_DAMAGE_TRACE=1` and `PRISM_DAMAGE_COLLISION=1`. Unset
`PRISM_DAMAGE_REWIND` since the changed inputs can change the hit window.
Use the original host and guest archives from `384e6f4c86f094bc`.

```text
python scripts/replay-trial.py HOST.zip GUEST.zip --game GAME --p2-right 13813 13850
python scripts/damage-trace.py PAIRED.zip INDEX.json 10171 10172 10173 10174 10175 --pressure --collisions
```

The range is zero-based and stop-exclusive on the first round's recovered
input pairs. The trial forces native right and clears left. The pressure
report keeps each ordered shot burst together for the requested frames,
including captures below the 96-record detail threshold. A dash means
no retirement observed within that update.

The baseline target was enemy 72371, about 83 units right of shot
101429C and five units above it at 10173. In match `6e4b88fda11bd99f`
(adapter prefix `c283e62d0507f938`), P2's confirmed X at input index
13901 moved from 4511 to 8607 in 1/128 units, a gain of 32. Shot
1014298 also moved right by 32. Shot 101429C instead moved from
X 67.56 to 65.77. Player displacement alone cannot predict where
the four 10173 shots start.

Both peers agreed on 14,033 shared updates through the local replay
limit. Peak P2 damage reached 137 at 10173, including four heap world
effects and eight heap shot records. Ten distinct heap shots appeared
over the round. Three already spilled at 10171. All 228 dispatch-enabled
and 1,120 preview birth tests missed on both peers. All ten default
retirements were deferred and handed off eight native frames later.

For the second variation, release focus while moving to cover more
distance. This also changes the shot pattern. Use `--pressure` alone
when the run has no heap shots to probe.

```text
python scripts/replay-trial.py HOST.zip GUEST.zip --game GAME --p2-right 13835 13902 --p2-unfocus
python scripts/damage-trace.py PAIRED.zip INDEX.json 10162 10165 10168 10170 10171 10172 10173 10174 --pressure
```

Attempt `2b0b60c81431286b` stopped before the movement window. The
first 540 shared states agreed. P1 priority 19 returned 3 at frame 634
and P2 left the active round. The adapter did not log the branch flags.
Retry `274d5a8584cb5d8e` agreed on 14,034 shared updates and reached
the local replay limit. Both used adapter prefix `c283e62d0507f938`.
P2 reached X 16897/128 at index 13901. Neither peer saw a heap birth.

Compare the last P2 population sample per native frame on the guest
in each run. Count births and retirements since the preceding capture,
discarding pending events on corrections and tick boundaries.

| P2 damage records | Right, original focus | Later right, focus released |
| --- | ---: | ---: |
| Shots at 10162 | 16 | 14 |
| Shot births at 10163–10173 | 52 | 52 |
| Default hit retirements at 10163–10173 | 6 | 30 |
| Shots at 10173 | 62 | 36 |
| World effects at 10173 | 75 | 75 |
| Total at 10173 | 137 | 111 |

The two-shot difference at 10162 plus 24 additional hits explains the
entire gap. At 10172 the second shot of the pair spilled as 1014298 in
the first variation. In the retry both peers saw 14298 hit at 14FC47
with 111 inline slots occupied at birth. At 10174 both saw 142A2 hit
with 112 slots occupied. The host also simulated a version with 114
occupied. Counting that version alone would overstate shared pressure.

#### Late vertical movement

Source `384e6f4c86f094bc`, adapter prefix `42f0616011fef548`. In the
intermediate run `9eb219e395213be0` both peers agreed on 14,032 updates.
P2 peaked at 123 captured records. Shot 142A1 hit immediately at 10174
with 123/128 slots occupied before birth on both peers. No heap births.

Use the same damage and collision settings as above. `--p2-down` replaces
up with down independently of horizontal movement, focus and attacks.
In the original confirmed worlds, indices 13892..13901 advance native
frames 10161..10170. The next two inputs are neutral continuation.

```text
python scripts/replay-trial.py HOST.zip GUEST.zip --game GAME --p2-down 13892 13902
python scripts/replay-trial.py HOST.zip GUEST.zip --game GAME --p2-right 13813 13850 --p2-down 13899 13902
python scripts/damage-trace.py PAIRED.zip INDEX.json 10171 10172 10173 10175 --pressure --collisions
```

* `ed129c8743a962f2`: 14,002, 3,685 and 1,892 shared updates agreed.
  P2 reached Y 432 at 10165 and stayed there, only 30 units below the
  original Y 402. Shot 14298 used inline slot capacity (123 occupied)
  and did not retire at birth. The first spill was a world effect at
  10173. Only three shots spilled, all at 10175; all 63 dispatch-enabled
  birth tests missed. The heap-only probe cannot locate inline 14298.
* `2ece8793864a4d74`: 14,032 shared updates agreed. P2 ended the tape
  at Y 414. Both peers retained the ten heap shot births and four heap
  world births of `6e4b88fda11bd99f`, peaking at 137 records at 10173.
  All 228 dispatch-enabled and 1,120 preview birth tests missed.
  At 10171 shot 1014292 stayed at (48.25, 443.96). At 10172 shot
  1014298 moved from (59.24, 414) to (59.24, 426).

Enemy 72321 was 32.77 and 43.52 units away horizontally from those
respective shots. Even the half-diagonal of a 16×16 shot plus radius
12 only reaches 23.32. Changing Y alone cannot close either gap at
those X positions. Next, compare the pre-birth paths of inline 142A1
in `9eb219e395213be0` and its preceding shots: vary the start of the
rightward movement to recover five slots without losing that hit.
A same-update heap hit still requires a tagged birth, a dispatch-enabled
overlap and 14FC47 retirement on the same branch before capture.

### Shared cards

The card loop at 14E82A calls vtable +1C. All 18
direct callers of DE910 are accounted for by these slots. Groups 20
through 37 contain 34 rows in total, identical across all 19 files
when compared group by group. Six card IDs select callbacks with
direct 2540 calls. IDs and groups here are decimal.

| Card ID | Group | Direct RNG calls in shot callbacks |
| --- | --- | --- |
| 13, 14 | 22, 23 | Stream A at 14B7AF sets horizontal position +54 |
| 5 | 24 | Stream B at 14BF86 on hit |
| 15 | 28 | Stream A at 14B27F on creation, 14B0F0 and 14B165 on periodic updates |
| 29 | 33 | Stream A at 14ACB8 affects angle +70 |
| 33 | 35 | Stream A at 14AA08 affects angle +70 |

Card 15 is a useful determinism probe. 14B0DD..14B0E5 tests shot
+1C modulo 30. On remainder zero it refreshes +B8 and +BC with two
draws. The callback adds +B8 to angle +70 and conditionally adds
+BC to speed +6C. A difference in age can change when both draws
occur. Compare shot ID +10, packed group and row +D8, age, these
two increments and stream A at entry to 14B0C0. A matched spawn
count alone cannot predict this stream's position.

## How far recursive ECL analysis gets

The stock corpus contains 530 routines, 18,369 instructions and 169
distinct opcodes. The [parser](../scripts/inspect-ecl.py) recognizes
736 length-prefixed references to known names. Of these, 376 have one
candidate and 360 have multiple candidates. Unknown strings and computed
targets fall outside this count. A reference can schedule a callback or
spawn a different entity.

The loader gives us a tighter bound under the assumption of one character
file and its declared dependencies per script object. For vtable 1A84F0,
10B7A0 registers a file via 16BCB0. After extending the directory,
16BE9E invokes slot +4 (10B940) on the header at file +24 when the
section length is nonzero. 10BACB checks for ECLI after the aligned
ANIM names. 10BAE5 calls slot zero (10B7A0) for each imported name.

`ecl.imports` preserves file order within each ECLI list. All 19 player
files import default.ecl and common.ecl. Common imports the 11 pairs
wave01/01f through wave11/11f. The other 23 files import nothing.
`ecl.scopes` lists the sorted transitive sets including the root, giving
25 files per character. All declared imports are present. Check
`missing_imports` when working with a subset.

For each reference, `in_scope` filters candidates to the defining file
and its imports. 735 references have exactly one such candidate. The
exception is default.ecl MainBossSpell, instruction index 4 at time 11.
Opcode 301 names Boss, defined by pl08 through pl18. No recognized
reference targets MainBossSpell itself. Its use and which character
supplies Boss depend on the entry point and the loaded directory.
For this reason `with_imports` keeps the original root's scope throughout
the walk, including edges from shared routines back into the root file.

For example, `pl12.ecl:BossAttack` uses opcode 300 with `Boss00`, defined
in 19 files. Each recursive count includes the root and deduplicates cycles.

| Yuuma routine | Same file | With imports | All matching names |
| --- | ---: | ---: | ---: |
| BossAttack | 11 | 16 | 202 |
| ExtraAttack | 6 | 6 | 40 |
| ExAttack2 | 5 | 5 | 13 |

The five imported BossAttack candidates are BossStartInit, BossEscape,
BossDead, EffChargePoint2 and Ecl_EtBreak2_ni from default.ecl. These
counts establish neither execution frequency nor the entry point for C2.

### Selecting a script directory for a saved enemy

The fresh versus manager on a given playfield loads the **opponent's**
character file. The loop at 118862 starts with side zero and reads pick
22B194. Each iteration advances the side pointer by 3C and subtracts C8
from the pick address (118AAC–118ACB). Thus side one reads 22B0CC.
These are the same two +C character fields written by Prism's trial
selection code, in reverse order. At 1189BF the game selects a filename
from 1C5C24 with stride 20 hex. The 19 playable rows point to pl00.ecl
through pl18.ecl. Index 19 reaches world01.std outside that sequence.
Exclude it from the playable directory model.

118A0C passes the side and filename to 10BBD0. It installs the manager at
1D1A68 + side × 3C and invokes script slot zero at 10BCE9. The loader
checks manager +B8/+BC for previously loaded filenames before checking
the global cache. A global hit at 10B89A still goes to 10B91D to register
the shared buffer in this manager's own directory. The fresh path
therefore has separate directories even for a mirror match.

**Reuse matters across rounds.** Both 117411 and 1189B8 test mask 11 hex
at 22B0AC. When either masked bit is set, cleanup takes the two bulk
clears at 117433/11743E and setup takes 118A1E using the existing manager.
In that case the current pick alone cannot prove the loaded directory.
Track the last fresh load. A runtime check should log the mask, manager,
script +20C directory and enemy list length on both sides of this boundary.

#### Name lookup and cursor decoding

16BCB0 copies the first file's names and ECLH pointers in file order.
Later files insert before the first greater or equal name (16BDFB),
shifting entries by eight bytes. 36A40 binary searches the resulting
array using case-sensitive byte comparisons and writes the matching
midpoint to active context +4, or FFFFFFFF on failure. Equal names would
depend on the search midpoint. All 19 stock roots are sorted and none
of the 25-file directories contains duplicate routine names. The audit
requires these properties and omits numeric slots for incomplete trees.

`script_loader.directories` is keyed by **character pick**, in decimal.
Each row gives load order, zero-based slots, attack indices and unresolved
recognized references. The 19 directories have 217–227 entries each.
MainBossSpell's instruction 4 resolves Boss to slot zero for pl08–pl18.
For pl00–pl07 it has no target. No other recognized reference misses in
these trees. A static miss says nothing about whether that instruction runs.

16BEF0 and 16B14A follow context +1018 to the owner, +1218 to scripts,
and +20C to the directory. They use the ECLH pointer at slot × 8 + 4,
skip the 10 hex header and add context +8 as a byte offset. Either
cursor word equal to FFFFFFFF yields a null address. For example, given
the parsed JSON index in `report`, decode a live cursor as follows.

```python
directory = report["script_loader"]["directories"]["12"]  # Yuuma
routine = directory["slots"][4]  # pl12.ecl:BossAttack
index, time, opcode = report["ecl"]["routines"][routine]["instructions"]["0"]
assert (index, time, opcode) == (0, 0, 40)
```

Use decimal strings for byte offsets. Slot 4 under Reimu instead means
pl00.ecl:Boss00Boss1H_at2. Prism's parallel cursor check hashes both
words in dispatch order. Interpreting a matching cursor as the same
instruction also requires matching directory contents for that playfield.

#### Native attack entry points

All 19 controller vtables in the roster share these slots. The entry
checks bit 80000 at [1D1A54]+140, and skips the spawn when set.
The manager address is 1D1AA4 minus controller +CC times 3C. This sends
the attack to the opposite playfield, where the attacker's script is
loaded. The factory passes the name to 36A40 at 10D5A7.

| Controller offset | Method | Call to 10D410 | Name | Yuuma routine index (decimal) |
| --- | --- | --- | --- | ---: |
| +14 | 10D8A0 | 10D926 | ExtraAttack | 40 |
| +18 | 10D800 | 10D886 | BossAttack | 4 |
| +1C | 10D740 | 10D7E7 | BossAttack | 4 |

The +1C variant also writes its argument to target manager +40 at
10D7C7. A trace that logs only BossAttack cannot distinguish the two
boss paths. Keep these spawns separate from the character-specific
controller +28 factory in the [roster table](ecl-dispatch.md).

For future audits, add a row of evidence per new owner with the creating
call, pointer field, update priority, nested allocations, release paths
and the first replay frame that exercises it. This connects character
coverage to a testable rollback boundary.
