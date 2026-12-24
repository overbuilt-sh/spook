# Spook `3c8073ff` against Helium and Ladybird

| Against | Ahead | Tie | Behind | Ahead, but incomplete |
| --- | ---: | ---: | ---: | ---: |
| Helium | 24 | 32 | 44 | 10 |
| Ladybird | 37 | 31 | 28 | 14 |

Each cell is Spook / Helium / Ladybird, medians of 5 runs; less is better. ✓ Spook is ahead of that browser,
✗ behind, = the middle halves of the runs overlap, ? ahead, but more than 5% is missing, so it does not count.
*Looks different* is the part of the page that differs from Helium, by more than 2 pixels or in color:
Spook / Helium from its own other runs / Ladybird. *Missing* is what Helium shows where Spook has nothing.

| Page, visit | First picture, ms | Largest picture, ms | Complete, ms | Processor, ms | Memory at rest, MB | Peak memory, MB | Looks different | Missing |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| docs, first | 525 / 404 ✗ / 662 = | 650 / 404 ✗ / 662 = | 650 / 485 ✗ / 662 = | 2008 / 1341 ✗ / 1740 = |  |  | 8.2% / 0.0% / 8.6% | 2.3% |
| docs, second | 341 / 162 ✗ / 413 ✓ | 453 / 162 ✗ / 413 ✗ | 453 / 218 ✗ / 413 ✗ | 1995 / 1097 ✗ / 1238 ✗ | 331 / 313 ✗ / 264 ✗ | 331 / 333 = / 273 ✗ | 8.2% / 0.0% / 8.6% | 2.3% |
| github, first | 905 / 1050 ? / 1461 ? | 1628 / 2113 ? / 2017 ? | 3101 / 3379 ? / 6642 ? | 10921 / 5572 ✗ / 23361 ? |  |  | 30.2% / 0.1% / 13.8% | 22.5% |
| github, second | 283 / 285 = / 704 ? | 1211 / 1540 = / 761 ✗ | 2886 / 2786 = / 4004 ? | 10807 / 5136 ✗ / 24736 ? | 695 / 476 ✗ / 839 ? | 695 / 538 ✗ / 839 ? | 30.2% / 0.1% / 13.9% | 22.5% |
| hackernews, first | 197 / 209 ✓ / 363 ✓ | 197 / 209 ✓ / 363 ✓ | 197 / 209 ✓ / 363 ✓ | 216 / 434 ✓ / 418 ✓ |  |  | 0.4% / 0.0% / 28.9% | 0.0% |
| hackernews, second | 63 / 79 ✓ / 167 ✓ | 63 / 79 ✓ / 167 ✓ | 63 / 95 ✓ / 167 ✓ | 168 / 309 ✓ / 237 ✓ | 66 / 177 ✓ / 123 ✓ | 68 / 193 ✓ / 125 ✓ | 0.4% / 0.0% / 28.9% | 0.0% |
| mdn, first | 288 / 506 ✓ / 513 ✓ | 516 / 506 = / 513 = | 713 / 690 = / 656 = | 1311 / 1456 = / 1458 = |  |  | 7.2% / 0.0% / 2.2% | 0.0% |
| mdn, second | 62 / 184 ✓ / 263 ✓ | 253 / 184 ✗ / 263 = | 889 / 407 ✗ / 498 ✗ | 1257 / 1141 = / 1161 = | 361 / 333 ✗ / 284 ✗ | 361 / 357 ✗ / 288 ✗ | 7.2% / 0.0% / 2.2% | 0.0% |
| news, first | 219 / 254 = / 253 = | 3069 / 1455 ✗ / 1614 ✗ | 3329 / 1672 ✗ / 1801 ✗ | 3279 / 2225 ✗ / 2526 = |  |  | 3.1% / 0.0% / 1.1% | 0.0% |
| news, second | 108 / 163 = / 246 ✓ | 2421 / 613 ✗ / 1286 ✗ | 2650 / 826 ✗ / 1437 ✗ | 2849 / 1514 ✗ / 2202 ✗ | 354 / 276 ✗ / 361 ✓ | 355 / 304 ✗ / 375 ✓ | 3.1% / 0.0% / 1.1% | 0.0% |
| overbuilt, first | 307 / 357 = / 424 ✓ | 373 / 357 = / 424 = | 2025 / 2081 ✓ / 2116 ✓ | 4120 / 2202 ✗ / 2962 ✗ |  |  | 0.0% / 0.0% / 0.0% | 3.9% |
| overbuilt, second | 79 / 98 ✓ / 194 ✓ | 79 / 99 ✓ / 194 ✓ | 1805 / 1806 = / 1875 ✓ | 3769 / 2074 ✗ / 2853 ✗ | 181 / 243 ✓ / 159 ✗ | 181 / 245 ✓ / 161 ✗ | 0.0% / 0.0% / 0.0% | 3.9% |
| plain, first | 152 / 227 = / 180 = | 152 / 227 = / 180 = | 152 / 227 = / 180 = | 316 / 677 ✓ / 356 = |  |  | 5.2% / 0.0% / 53.0% | 0.0% |
| plain, second | 31 / 64 ✓ / 41 ✓ | 31 / 64 ✓ / 41 ✓ | 31 / 64 ✓ / 41 ✓ | 235 / 536 ✓ / 305 ✓ | 113 / 189 ✓ / 128 ✓ | 114 / 203 ✓ / 132 ✓ | 5.2% / 0.0% / 53.0% | 0.0% |
| repository, first | 777 / 786 = / 1464 ✓ | 777 / 786 = / 1464 ✓ | 1781 / 1430 ✗ / 1747 = | 1956 / 2816 = / 3129 ✓ |  |  | 1.4% / 0.0% / 0.3% | 0.0% |
| repository, second | 221 / 247 = / 605 ✓ | 221 / 247 = / 605 ✓ | 1323 / 647 ✗ / 762 = | 1743 / 1636 = / 1972 = | 498 / 370 ✗ / 497 = | 507 / 400 ✗ / 507 = | 1.4% / 0.0% / 0.3% | 0.0% |
| simple, first | 176 / 164 = / 178 = | 207 / 224 = / 233 = | 207 / 224 = / 233 = | 209 / 365 ? / 224 = |  |  | 9.1% / 0.0% / 1.0% | 11.6% |
| simple, second | 23 / 45 ? / 32 = | 28 / 45 ? / 42 ? | 28 / 45 ? / 42 ? | 110 / 306 ? / 161 ? | 55 / 168 ? / 114 ? | 55 / 183 ? / 114 ? | 9.1% / 0.0% / 1.0% | 11.6% |
| wikipedia, first | 578 / 501 ✗ / 669 ✓ | 986 / 501 ✗ / 1023 = | 1110 / 791 ✗ / 1023 ✗ | 20580 / 1812 ✗ / 2819 ✗ |  |  | 25.1% / 0.0% / 26.6% | 0.1% |
| wikipedia, second | 159 / 115 = / 274 ✓ | 565 / 222 ✗ / 606 ✓ | 666 / 609 = / 797 ✓ | 20910 / 1688 ✗ / 2690 ✗ | 421 / 353 ✗ / 304 ✗ | 428 / 378 ✗ / 307 ✗ | 25.1% / 0.0% / 26.6% | 0.1% |
| youtube, first | 668 / 765 = / 975 ✓ | 2730 / 2024 = / 3389 = | 2730 / 2024 = / 3389 = | 3498 / 4709 = / 6033 = |  |  | 0.7% / 0.0% / 2.2% | 0.0% |
| youtube, second | 582 / 247 = / 426 = | 3370 / 1062 ✗ / 1361 ✗ | 3370 / 1062 ✗ / 1361 ✗ | 4351 / 2591 ✗ / 2843 ✗ | 772 / 337 ✗ / 545 ✗ | 772 / 348 ✗ / 560 ✗ | 0.7% / 0.0% / 2.2% | 0.0% |

## Furthest behind Helium

- wikipedia, second: processor, 12.4 times
- wikipedia, first: processor, 11.4 times
- news, second: largest picture, 3.9 times
- news, second: complete, 3.2 times
- youtube, second: largest picture, 3.2 times
- youtube, second: complete, 3.2 times
- docs, second: largest picture, 2.8 times
- wikipedia, second: largest picture, 2.5 times
- youtube, second: memory at rest, 2.3 times
- youtube, second: peak memory, 2.2 times
