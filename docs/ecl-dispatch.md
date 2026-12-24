# TH19 v1.10c stock ECL dispatch

The [native audit](native-rollback.md#reproduce-the-index) builds the
machine-readable graph. This catalogue uses the stock executable and
43 ECL files. Addresses and byte sizes are hexadecimal. Opcode numbers
and static counts are decimal.

## Character paths

Each row pairs the script file with its matching roster entry. The
script columns count routines reachable from `ExtraAttack` within the
file (including the root) and direct opcode 1037 sites in the root.
The native columns describe the controller for that character when
**receiving** a 1037 dispatch. An attack sent from one row can therefore
use a different row's factory. The primary child is created through
controller slot +28, initialized through child slot +4, and retired
through child slot +14. The release column gives the call to 633ED.

| Player | Character | Local routines | 1037 | Factory | Allocation | Bytes | Initialize | Draw via 1960 | Release |
| --- | --- | ---: | ---: | --- | --- | --- | --- | --- | --- |
| 00 | Reimu | 1 | 0 | 13B190 | 13B1E4 | 77C | 13BD80 | 13BDCC | 13BBE6 |
| 01 | Marisa | 1 | 0 | 13CF00 | 13CF54 | 77C | 13D280 | 13D2CF | 13D0E6 |
| 02 | Sanae | 3 | 0 | 13E390 | 13E3E4 | 77C | 186E0 | 1872F | 18C56 |
| 03 | Ran | 1 | 176 | 1A050 | 1A0A4 | 780 | 19720 | 19770 | 18C56 |
| 04 | Aunn | 2 | 0 | 13EEB0 | 13EF05 | 77C | 13F2C0 | 13F30F | 13F0E6 |
| 05 | Nazrin | 2 | 0 | 140620 | 140675 | 77C | 1AF40 | 1AF8F | 18C56 |
| 06 | Seiran | 3 | 0 | 141690 | 1416E5 | 77C | 1BB20 | 1BB6F | 18C56 |
| 07 | Orin | 1 | 1 | 1D530 | 1D584 | 780 | 1CBB0 | 1CC00 | 18C56 |
| 08 | Tsukasa | 3 | 0 | 1EB70 | 1EBC4 | 780 | 1E200 | 1E250 | 18C56 |
| 09 | Mamizou | 1 | 68 | 20AE0 | 20B34 | 784 | 1FE00 | 1FE50 | 18C56 |
| 10 | Yachie | 1 | 42 | 22710 | 22764 | 784 | 21A90 | 21AE0 | 18C56 |
| 11 | Saki | 1 | 1 | 24320 | 24374 | 784 | 239F0 | 23A40 | 18C56 |
| 12 | Yuuma | 6 | 0 | 25870 | 258C4 | 784 | 24EA0 | 24EF0 | 18C56 |
| 13 | Suika | 1 | 1 | 26EC0 | 26F14 | 784 | 26700 | 26750 | 18C56 |
| 14 | Biten | 2 | 0 | 28C00 | 28C54 | 784 | 28350 | 283A0 | 18C56 |
| 15 | Enoko | 1 | 1 | 2A7B0 | 2A804 | 784 | 239F0 | 23A40 | 18C56 |
| 16 | Chiyari | 2 | 0 | 2BC50 | 2BCA4 | 784 | 2B330 | 2B380 | 18C56 |
| 17 | Hisami | 3 | 0 | 2CE70 | 2CEC4 | 784 | 26700 | 26750 | 18C56 |
| 18 | Zanmu | 2 | 0 | 2EEB0 | 2EF04 | 784 | 26700 | 26750 | 18C56 |

All 19 primary classes have one direct call site to 1960 and two to
2540 in their initializer. All three generator address loads per
initializer select 1C6620. The 19 slots share 16 implementations.
Enoko shares Saki's, and Hisami and Zanmu share Suika's. These are
static sites. Branches and the number of objects determine actual draws.

For Yuuma, the script's local closure contains `ExtraAttack`, `ExAttack2`,
`ExAttackAt`, `ExAttackAt2`, `ExAttackEnable` and `ExAttackDisable`.
The native factory allocates at 258C4, installs 1A93DC at 258E2 and
calls slot +4 at 25911 before loading the list head at 25914. The
initializer advances A at 24EF0, 25040 and 250B6. The controller can
reach that factory at 256F1 before checking the charge timer. See the
[C2 trace](native-rollback.md#yuuma-c2-from-release-to-cleanup) for
the separate release effect, bullet and laser walks, and RNG gates.

## Opcode entries

The VM selects a byte at 16B0D8 indexed by opcode and uses the byte
to select a pointer at 16AFBC. The 168858 jump covers 0?97. Larger
stock opcodes pass through virtual slot +4 at 16AF21. The enemy
adapter at 1058B0 adds 1230 to the object. FECC0 subtracts 300 from
the opcode, bounds the index to 0?742, then indexes the byte table
at 105560 and the pointer table at 10524C. The jump is at FED1C.
Opcodes 529, 530, 570 and 571 have another dispatch on enemy +6398.
The audit follows all four inner tables.

The 169 stock opcodes select 158 distinct entry addresses. Shared
addresses can branch on the opcode or use different arguments.
0 and 30 enter the common VM continuation. The two debug operations
901 and 902 select the enemy return path. The table identifies entry
points. See `handlers[opcode].sites` for every owning routine and
`calls` for the local call sites.

| Opcode | Sites | Routines | Entry RVA |
| ---: | ---: | ---: | --- |
| 0 | 31 | 31 | 16AF39 |
| 1 | 232 | 230 | 16892D |
| 10 | 303 | 302 | 16885F |
| 11 | 335 | 166 | 168BC5 |
| 12 | 572 | 378 | 168C7D |
| 13 | 175 | 103 | 168C37 |
| 14 | 447 | 353 | 168BF0 |
| 15 | 90 | 70 | 168944 |
| 16 | 11 | 4 | 168A64 |
| 17 | 7 | 4 | 168A92 |
| 21 | 39 | 39 | 168A30 |
| 23 | 901 | 399 | 168CA4 |
| 30 | 3 | 2 | 16AF39 |
| 40 | 530 | 530 | 168CDF |
| 42 | 3222 | 446 | 168D5F |
| 43 | 668 | 262 | 168F5E |
| 44 | 2290 | 251 | 168E3B |
| 45 | 618 | 192 | 168FB0 |
| 50 | 111 | 59 | 169011 |
| 51 | 700 | 183 | 169415 |
| 52 | 92 | 58 | 1690BC |
| 53 | 200 | 95 | 1694E1 |
| 54 | 34 | 34 | 169165 |
| 55 | 668 | 167 | 169579 |
| 56 | 13 | 12 | 169243 |
| 57 | 81 | 45 | 169611 |
| 58 | 45 | 24 | 16932C |
| 59 | 81 | 52 | 1696A9 |
| 61 | 21 | 21 | 169750 |
| 63 | 15 | 9 | 1697CE |
| 64 | 34 | 27 | 169B6B |
| 65 | 1 | 1 | 16984C |
| 66 | 2 | 1 | 169C17 |
| 67 | 28 | 28 | 1698CF |
| 68 | 16 | 10 | 169CC3 |
| 69 | 8 | 7 | 169952 |
| 70 | 10 | 8 | 169D6F |
| 73 | 4 | 2 | 169E78 |
| 74 | 7 | 4 | 169F1B |
| 78 | 208 | 153 | 16A218 |
| 81 | 19 | 9 | 16A3B2 |
| 82 | 12 | 8 | 16A535 |
| 84 | 58 | 13 | 16A192 |
| 87 | 3 | 3 | 16A5C6 |
| 91 | 9 | 9 | 16A7DE |
| 94 | 6 | 6 | 16AB64 |
| 95 | 2 | 1 | 16ACCC |
| 96 | 3 | 3 | 16ADCF |
| 300 | 106 | 84 | FED3B |
| 301 | 13 | 8 | FED3B |
| 302 | 193 | 165 | FED58 |
| 303 | 119 | 83 | FEE5E |
| 304 | 25 | 20 | FED3B |
| 306 | 78 | 78 | FF433 |
| 307 | 90 | 58 | FF14C |
| 313 | 23 | 15 | FF5E5 |
| 316 | 59 | 41 | FF6C5 |
| 317 | 11 | 11 | FF765 |
| 318 | 5 | 5 | FF549 |
| 319 | 19 | 12 | FEEFA |
| 323 | 1 | 1 | FEF43 |
| 329 | 10 | 7 | FEEFA |
| 330 | 3 | 3 | FEEFA |
| 336 | 1 | 1 | FEEFA |
| 400 | 22 | 20 | FF8AB |
| 401 | 86 | 43 | FFA3B |
| 404 | 167 | 130 | FFE87 |
| 405 | 84 | 72 | FFF8D |
| 408 | 4 | 4 | 1005DB |
| 412 | 65 | 58 | 101013 |
| 422 | 8 | 8 | 1009CD |
| 424 | 4 | 4 | FED7D |
| 427 | 14 | 14 | FF7A6 |
| 440 | 2 | 1 | 10026D |
| 441 | 18 | 10 | 1002FF |
| 445 | 36 | 25 | 1004FC |
| 500 | 124 | 124 | 101546 |
| 501 | 111 | 110 | 1015A5 |
| 502 | 182 | 152 | 10173C |
| 503 | 51 | 51 | 101800 |
| 504 | 53 | 53 | 100F6A |
| 505 | 5 | 5 | 100FCB |
| 506 | 4 | 4 | 1018C0 |
| 507 | 8 | 4 | 1018E1 |
| 508 | 4 | 4 | 10197A |
| 509 | 4 | 4 | 1019BC |
| 510 | 3 | 3 | 1019F7 |
| 511 | 116 | 39 | 101A22 |
| 512 | 4 | 4 | 101AD3 |
| 513 | 63 | 63 | 102CE3 |
| 514 | 88 | 71 | 102D06 |
| 515 | 4 | 4 | 101B6F |
| 516 | 120 | 77 | 102DF4 |
| 517 | 1 | 1 | 102E35 |
| 518 | 6 | 3 | 102E85 |
| 519 | 8 | 5 | 102EE5 |
| 520 | 22 | 22 | 102F22 |
| 521 | 69 | 69 | 102D5D |
| 522 | 41 | 37 | 102F72 |
| 523 | 40 | 40 | 1030E8 |
| 524 | 26 | 23 | 103F07 |
| 525 | 22 | 22 | 102EC1 |
| 527 | 25 | 25 | 1013E1 |
| 529 | 4 | 4 | 101C19 |
| 530 | 1 | 1 | 101CDF |
| 534 | 25 | 25 | 103F44 |
| 539 | 1 | 1 | 103F6F |
| 547 | 1 | 1 | FEDEE |
| 549 | 2 | 2 | 1043C4 |
| 550 | 1 | 1 | 102D92 |
| 557 | 4 | 4 | 1016B7 |
| 558 | 2 | 2 | 1016EE |
| 569 | 2 | 2 | 104F38 |
| 570 | 111 | 75 | 101DD5 |
| 571 | 28 | 24 | 101E36 |
| 600 | 129 | 118 | 10200C |
| 601 | 145 | 107 | 10221B |
| 602 | 152 | 118 | 102366 |
| 603 | 25 | 16 | 1023C2 |
| 604 | 253 | 120 | 1025A9 |
| 605 | 162 | 120 | 102624 |
| 606 | 122 | 107 | 102695 |
| 607 | 114 | 107 | 1026FC |
| 608 | 15 | 14 | 102740 |
| 609 | 76 | 20 | 1027A3 |
| 610 | 10 | 10 | 1027A3 |
| 611 | 198 | 103 | 1027A3 |
| 612 | 11 | 6 | 1027A3 |
| 613 | 1 | 1 | 102DBD |
| 614 | 14 | 11 | 10213C |
| 615 | 7 | 6 | 103D9E |
| 616 | 58 | 57 | 103D9E |
| 618 | 25 | 14 | 102432 |
| 619 | 24 | 22 | 1024CA |
| 620 | 13 | 11 | 102511 |
| 621 | 20 | 20 | 1041D2 |
| 622 | 2 | 2 | 104280 |
| 624 | 42 | 42 | 101458 |
| 700 | 15 | 14 | 102B6A |
| 701 | 10 | 9 | 102C26 |
| 702 | 5 | 5 | 1031AF |
| 703 | 5 | 4 | 103408 |
| 711 | 6 | 5 | 10388C |
| 901 | 1 | 1 | 105234 |
| 902 | 1 | 1 | 105234 |
| 1007 | 31 | 19 | 1047B3 |
| 1010 | 1 | 1 | 104857 |
| 1011 | 22 | 1 | 104877 |
| 1012 | 1 | 1 | 1048AD |
| 1013 | 18 | 2 | 104A07 |
| 1015 | 93 | 63 | 104ABF |
| 1020 | 2 | 2 | 104BEE |
| 1023 | 23 | 23 | 104C7F |
| 1027 | 17 | 17 | 104D60 |
| 1028 | 102 | 62 | 104E12 |
| 1029 | 102 | 62 | 104E39 |
| 1030 | 62 | 62 | 104E5E |
| 1031 | 102 | 62 | 104E83 |
| 1032 | 53 | 53 | 104EA8 |
| 1033 | 53 | 53 | 104ECD |
| 1034 | 19 | 19 | 104EF2 |
| 1035 | 2 | 2 | 104F15 |
| 1036 | 19 | 19 | 10509A |
| 1037 | 290 | 7 | 105116 |
| 1038 | 1 | 1 | 1051DD |
| 1039 | 52 | 52 | 1051F8 |
| 1040 | 1 | 1 | 104DD2 |
| 1041 | 22 | 22 | 105213 |
| 1042 | 3 | 3 | 104DF4 |
