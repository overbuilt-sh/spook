# Speedometer 3.1, 24 December 2026

**Rough**: one full run of 10 rounds per browser, with main at `8b9745c5`, on a shared Linux machine with 4 virtual
processors and drawing in software, in a page area of 1280 by 792. Nobody checked yet that every suite does all of its
work in Spook. Spook's memory reached 7 GB and its rounds became slower, so its times contain more than the suites. It
is here to know where to look, not to claim anything.

"Interpreter" is Helium with `--no-opt --no-maglev --no-sparkplug`, so without machine code for scripts.

| | Spook | Helium | Interpreter | Ladybird |
| --- | ---: | ---: | ---: | ---: |
| Score | 3.73 | 29.7 | 19.3 | 20.0 |

Mean milliseconds, sorted by how far Spook is behind the interpreter:

| Suite | Spook | Helium | Interpreter | Spook ÷ Helium | Spook ÷ interpreter |
| --- | ---: | ---: | ---: | ---: | ---: |
| TodoMVC-jQuery | 2,204.7 | 92.7 | 124.9 | 23.8 | 17.7 |
| TodoMVC-JavaScript-ES6-Webpack-Complex-DOM | 424.3 | 29.0 | 29.7 | 14.6 | 14.3 |
| TodoMVC-JavaScript-ES5 | 253.5 | 30.9 | 27.4 | 8.2 | 9.3 |
| Editor-TipTap | 619.5 | 52.4 | 70.1 | 11.8 | 8.8 |
| TodoMVC-Svelte-Complex-DOM | 83.3 | 10.9 | 11.2 | 7.6 | 7.4 |
| TodoMVC-Preact-Complex-DOM | 103.1 | 12.5 | 14.0 | 8.2 | 7.4 |
| TodoMVC-Lit-Complex-DOM | 105.5 | 15.8 | 16.9 | 6.7 | 6.2 |
| TodoMVC-Angular-Complex-DOM | 502.8 | 29.7 | 84.8 | 16.9 | 5.9 |
| React-Stockcharts-SVG | 904.4 | 71.7 | 156.2 | 12.6 | 5.8 |
| TodoMVC-WebComponents | 90.1 | 16.8 | 15.9 | 5.4 | 5.7 |
| TodoMVC-Backbone | 170.1 | 22.7 | 32.8 | 7.5 | 5.2 |
| TodoMVC-React-Complex-DOM | 427.1 | 31.7 | 90.5 | 13.5 | 4.7 |
| Editor-CodeMirror | 163.9 | 22.2 | 37.7 | 7.4 | 4.3 |
| TodoMVC-React-Redux | 483.0 | 38.7 | 112.2 | 12.5 | 4.3 |
| Charts-chartjs | 478.4 | 82.8 | 112.1 | 5.8 | 4.3 |
| TodoMVC-Vue | 128.5 | 21.8 | 31.8 | 5.9 | 4.0 |
| Charts-observable-plot | 294.9 | 46.8 | 73.1 | 6.3 | 4.0 |
| NewsSite-Nuxt | 409.5 | 60.9 | 105.0 | 6.7 | 3.9 |
| NewsSite-Next | 387.6 | 74.6 | 111.8 | 5.2 | 3.5 |
| Perf-Dashboard | 419.8 | 59.0 | 137.5 | 7.1 | 3.1 |

Geometric means: Spook takes 8.8 times as long as Helium and 5.8 times as long as the interpreter, and the interpreter
1.5 times as long as Helium. So in this test most of the distance is not for want of
[machine code](../../docs/decisions/0016-script-compiler.md). Halving the time of any one suite adds 3.5% to the score.
