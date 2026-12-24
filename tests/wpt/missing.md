# What is missing

Tests that Chrome 159 passes and Spook at 246c68de does not, which passes 62.2% of 52400 tests. Written by missing.py after each full run. Within a table the most tests come first, with 20 subtests counted like one test. How much sites use something is a judgement. This first list is from 17 of 24 equal parts, so the numbers are about 70% of all.

## Used by many sites

| What | Tests | Subtests | Mostly in | Most common message |
| --- | --- | --- | --- | --- |
| Anchor positioning | 326 | 9653 | css/css-anchor-position | `assert_equals: expected N but got N` |
| Rich text editing | 233 | 6608 | editing/other | `assert_in_array: white-space should be preserved by <span> elements with class or style at` |
| WebRTC, getUserMedia, screen capture | 319 | 3001 | webrtc | `promise_test: Unhandled rejection with value: object "ReferenceError: RTCPeerConnection is` |
| Grid | 292 | 3285 | css/css-grid/alignment | `assert_equals:  <div class="grid verticalRL">   <div data-offset-x="N" data-offset-y="N" d` |
| View transitions | 368 | 774 | css/css-view-transitions | `promise_test: Unhandled rejection with value: object "TypeError: undefined is not a functi` |
| Navigation API | 366 | 414 | navigation-api/navigate-event | `promise_test: Unhandled rejection with value: object "ReferenceError: navigation is not de` |
| WebAudio | 259 | 2344 | webaudio/the-audio-api/the-audioparam-interface | `promise_test: Unhandled rejection with value: object "ReferenceError: OfflineAudioContext ` |
| CSS values and `calc()` | 170 | 3049 | css/css-values | `assert_equals: expected "Npx " but got "Npx "` |
| Canvas | 246 | 1036 | html/canvas/element/manual/draw-element-image | `assert_equals: Red channel of the pixel at (N, N) expected N but got N` |
| Fonts in CSS and `FontFace` | 126 | 3193 | css/css-fonts | `promise_test: Unhandled rejection with value: object "ReferenceError: FontFace is not defi` |
| CSS colors | 56 | 4502 | css/css-color/parsing | `assert_equals: expected "color(srgb N N N)" but got "rgb(N, N, N)"` |
| Motion path | 93 | 3635 | css/motion/animation | `assert_true: 'from' value should be supported expected true got false` |
| Borders and backgrounds | 162 | 2156 | css/css-borders/animations | `assert_not_equals: property should be set got disallowed value ""` |
| White space, line breaks and other CSS text | 228 | 757 | css/css-text/white-space | `assert_approx_equals: expected N +/- N but got N` |
| Flexbox | 237 | 553 | css/css-flexbox | `assert_equals:  <div data-offset-x="N"><span></span></div> offsetLeft expected N but got N` |
| Pointer and touch events | 163 | 1763 | pointerevents | `promise_test: Unhandled rejection with value: object "Error: there is no touch here"` |
| Transforms, also in 3D | 194 | 1079 | css/css-transforms | `assert_true: 'to' value should be supported expected true got false` |
| Scroll-driven animations | 163 | 1435 | scroll-animations/css | `promise_test: Unhandled rejection with value: object "TypeError: undefined is not a functi` |
| Pseudo-elements and highlights | 198 | 467 | css/css-pseudo | `Highlight is not defined` |
| WebVTT | 207 | 188 | html/semantics/embedded-content/media-elements/track/track-element | `Test timed out` |
| Container queries | 168 | 908 | css/css-conditional/container-queries | `Error: assert_implements: Basic support for size container queries required undefined / ` |
| Writing modes | 208 | 57 | css/css-writing-modes | `assert_equals: width of vertical input matches height of horizontal input expected N but g` |
| Page and column breaks | 201 | 102 | css/css-break | `assert_equals: offsetTop expected N but got N` |
| Alignment | 107 | 1849 | css/css-align/abspos | `assert_equals:  <div class="container">   <div class="item rtl" style="justify-self: right` |
| Sizing | 172 | 525 | css/css-sizing | `Test timed out` |
| DOM | 133 | 1134 | dom/nodes | `undefined is not a function` |
| CSSOM | 122 | 1280 | css/cssom | `assert_equals: expected N but got N` |
| CSS2 and tables | 174 | 104 | css/css-tables | `assert_equals: expected N but got N` |
| CSS for controls | 131 | 927 | css/css-ui | `assert_equals: expected (string) "rgb(N, N, N)" but got (undefined) undefined` |
| History and navigation | 156 | 385 | html/browsers/browsing-the-web/navigating-across-documents/replace-before-load | `Test timed out` |
| Fetch | 115 | 1019 | fetch/compression-dictionary | `promise_test: Unhandled rejection with value: object "TypeError: Failed to fetch: failed t` |
| Default look of HTML | 112 | 617 | html/rendering/non-replaced-elements/the-fieldset-and-legend-elements | `assert_equals: expected N but got N` |
| `display`, shadows, shapes, margins | 119 | 455 | css/css-box/margin-trim | `assert_equals:  <item data-offset-y="N" class="collapsed"></item> offsetTop expected N but` |
| MSE and EME | 115 | 522 | encrypted-media | `MediaSource is not defined` |
| Media elements | 130 | 221 | html/semantics/embedded-content/media-elements/media-playback-while-not-visible-permission-policy | `step_wait_func: waiting for play to be rejected Timed out waiting on condition` |
| Overflow and `line-clamp` | 117 | 281 | css/css-overflow | `promise_test: Unhandled rejection with value: object "Error: there is no touch here"` |
| Masks, filters, blending | 124 | 130 | css/filter-effects | `assert_approx_equals: Red channel of the pixel at (N, N) expected N +/- N but got N` |
| CSS images and gradients | 71 | 1103 | css/css-images/parsing | `assert_true: 'from' value should be supported expected true got false` |
| Parsing and serializing (`DOMParser`, `innerHTML`) | 32 | 1795 | domparsing | `promise_test: Unhandled rejection with value: object "TypeError: undefined is not a functi` |
| Animations and transitions | 79 | 821 | css/css-animations/parsing | `assert_equals: expected N but got N` |
| COOP/COEP/origin | 96 | 419 | html/cross-origin-opener-policy/reporting/access-reporting | `assert_equals: expected true but got false` |
| Other HTML | 95 | 433 | html/infrastructure/urls/resolving-urls/query-encoding | `Test timed out` |
| Resource timing, preload, early hints | 87 | 557 | resource-timing | `assert_implements: Longtasks are not supported. undefined` |
| Text decor | 100 | 197 | css/css-text-decor | `assert_not_equals: property should be set got disallowed value ""` |
| Forms | 77 | 617 | html/semantics/forms/the-input-element | `assert_false: expected false got true` |
| Drag and drop | 101 | 114 | html/editing/dnd/drop | `assert_unreached: No drop event fired within Nms of the input actions completing Reached u` |
| `@property` | 54 | 1048 | css/css-properties-values-api | `Uncaught TypeError: undefined is not a function / Message { level: "error", text: "Uncaugh` |
| Scripts/modules | 80 | 394 | html/semantics/scripting-1/the-script-element/moving-between-documents | `assert_unreached: Script error event fired unexpectedly Reached unreachable code` |
| Images, `<object>`, `<embed>`, image maps | 89 | 177 | png/progressive | `Test timed out` |
| Inline layout | 92 | 89 | css/css-inline/initial-letter | `assert_equals:  <span data-offset-y="N"></span> offsetTop expected N but got N` |
| Canvas fonts and text | 90 | 125 | html/canvas/offscreen/text | `assert_equals: ctx.letterSpacing === 'Npx' (got [undefined], expected Npx[string]) expecte` |
| Scheduler | 83 | 250 | scheduler | `promise_test: Unhandled rejection with value: object "ReferenceError: TaskController is no` |
| Shadow focus, reference target | 85 | 207 | shadow-dom | `assert_equals: expected Element node <div tabindex="N">aboveHost</div> but got Element nod` |
| Popover/dialog/interestfor/menu | 77 | 308 | html/semantics/popovers | `assert_true: interestfor is not supported expected true got false` |
| Positioning and sticky | 83 | 181 | css/css-position | `assert_equals: expected N but got N` |
| Content/counters/lists | 81 | 214 | css/css-content | `assert_equals: expected -N but got N` |
| HTML parser | 84 | 153 | html/syntax/speculative-parsing/generated/document-write | `Unhandled rejection: assert_not_equals: speculative case did not fetch got disallowed valu` |
| Custom elements | 64 | 490 | custom-elements | `promise_test: Unhandled rejection with value: object "NotSupportedError: The name or const` |
| Mouse and keyboard events, `inert`, input events | 75 | 264 | html/user-activation | `promise_test: Unhandled rejection with value: object "TypeError: Cannot read properties of` |
| Selectors | 79 | 157 | css/selectors | `assert_equals: expected "rgb(N, N, N)" but got "rgb(N, N, N)"` |
| Other CSS | 61 | 514 | css/css-syntax | `assert_not_equals: property should be set got disallowed value ""` |
| Multicol | 83 | 43 | css/css-multicol | `assert_equals: expected N but got N` |
| Events, scripts and `document.open` | 62 | 418 | html/webappapis/system-state-and-capabilities/the-navigator-object | `Test timed out` |
| `zoom` and viewport | 80 | 42 | css/css-viewport/zoom | `assert_true: zoom doesn't seem to be supported in the computed style expected true got fal` |
| Mixed content, upgrade | 67 | 294 | mixed-content/gen/top.http-rp/opt-in | `assert_equals: The resource request should be 'allowed'. expected "allowed" but got "block` |
| Fullscreen | 69 | 84 | fullscreen/api | `promise_test: Unhandled rejection with value: object "TypeError: undefined is not a functi` |
| Intersection/resize observer | 66 | 131 | intersection-observer | `assert_approx_equals: intersectionRatio expected N +/- N but got N` |
| Text selection | 57 | 292 | scroll-to-text-fragment | `assert_equals: Expected to scroll expected true but got false` |
| `content-visibility` and containment | 67 | 82 | css/css-contain/content-visibility | `Test timed out` |
| Cascade, layers, `@scope`, variables, nesting | 50 | 406 | css/css-cascade | `assert_true: expected true got false` |
| SVG and MathML | 59 | 222 | svg/styling | `assert_equals: expected N but got N` |
| Scroll snap | 63 | 118 | css/css-scroll-snap | `assert_true: scrollsnapchanging not supported expected true got false` |
| Quirks and compatibility | 48 | 361 | quirks | `assert_equals: quirks mode expected "Npx" but got "Npx"` |
| Subgrid | 56 | 149 | css/css-grid/subgrid | `assert_true: 'subgrid [a] [b] repeat(auto-fill, [c d])' is a supported value for grid-temp` |
| `innerText` and other HTML DOM | 45 | 270 | html/dom/elements/the-innertext-and-outertext-properties | `assert_equals: expected "abc\n  \ndef" but got "abc\n\ndef"` |
| CSP | 46 | 205 | content-security-policy/embedded-enforcement | `assert_unreached: No message should be sent from the frame. Reached unreachable code` |
| Notifications and push | 24 | 638 | notifications | `ReferenceError: Notification is not defined / ` |
| Scroll bars, scroll anchoring, overscroll | 50 | 80 | css/css-scrollbars | `assert_equals: expected N but got N` |
| Webauthn | 39 | 215 | webauthn | `Unhandled rejection: add_virtual_authenticator() is not implemented by testdriver-vendor.j` |
| Windows and `window.open` | 38 | 152 | html/browsers/the-window-object | `Test timed out` |
| Media queries | 21 | 441 | css/mediaqueries | `assert_true: expected true got false` |
| Render blocking | 40 | 59 | html/dom/render-blocking | `assert_true: expected true got false` |
| Encodings | 38 | 53 | encoding-detection | `assert_equals: Expected windows-N expected "windows-N" but got "windows-N"` |
| Frames | 32 | 62 | html/semantics/embedded-content/the-iframe-element | `assert_equals: expected "load" but got "block"` |
| XMLHttpRequest | 29 | 82 | xhr | `assert_equals: expected "timeout" but got "load"` |
| Clipboard | 25 | 122 | clipboard-apis | `promise_test: Unhandled rejection with value: object "ReferenceError: ClipboardItem is not` |
| WebGL (its own large suite is not here) | 23 | 77 | webgl | `assert_true: Should be able to get a context. expected true got false` |
| Service workers | 17 | 71 | service-workers/service-worker | `promise_test: Unhandled rejection with value: object "TypeError: Cannot read properties of` |
| `visualViewport` | 14 | 29 | visual-viewport | `Uncaught TypeError: Cannot read properties of undefined (reading 'addEventListener') / Mes` |

## Used by few sites yet

| What | Tests | Subtests | Mostly in | Most common message |
| --- | --- | --- | --- | --- |
| Typed OM | 221 | 7566 | css/css-typed-om/the-stylepropertymap/properties | `Uncaught ReferenceError: CSSKeywordValue is not defined / Message { level: "error", text: ` |
| WebCodecs | 221 | 3437 | webcodecs | `promise_test: Unhandled rejection with value: object "ReferenceError: VideoEncoder is not ` |
| Other | 288 | 1025 | web-locks/bfcache | `Test timed out` |
| Paint/LCP/event/layout timing | 306 | 513 | layout-instability | `promise_test: Unhandled rejection with value: object "Error: Layout Instability API not su` |
| Wasm | 6 | 3817 | wasm/core/simd | `assert_equals: expected "http://web-platform.test:N/wasm/jsapi/functions/resources/functio` |
| Sanitizer (setHTML) | 28 | 3014 | sanitizer-api | `undefined is not a function` |
| Corner-shape/border-shape | 134 | 88 | css/css-borders/corner-shape | `assert_array_approx_equals: property N, expected N +/- N, expected N but got N` |
| Select element styling | 121 | 193 | html/semantics/forms/the-select-element/customizable-select | `assert_equals: appearance:base-select must be supported in order to run this test. expecte` |
| Scroll markers/buttons | 121 | 160 | css/css-overflow/scroll-markers | `assert_equals: expected N but got N` |
| Sensors, battery, idle and similar | 88 | 623 | geolocation | `promise_test: Unhandled rejection with value: object "Error: set_permission() is not imple` |
| Integrity, trusted types, policies | 98 | 359 | html/document-isolation-policy | `assert_unreached: Should have rejected: undefined Reached unreachable code` |
| Accessibility tree | 45 | 1169 | html-aam/accname-computation-by-element | `promise_test: Unhandled rejection with value: object "Error: get_computed_role is a testdr` |
| XPath | 25 | 1139 | domxpath | `XPathResult is not defined` |
| Templates that stream (`<template for>`) | 45 | 563 | html/semantics/scripting-1/the-template-element/template-for | `promise_test: Unhandled rejection with value: object "TypeError: undefined is not a functi` |
| Focusgroup | 59 | 188 | html/interaction/focus/focusgroup/tentative | `assert_equals: expected Element node <span id="itemN" tabindex="N">itemN</span> but got El` |
| Observable | 37 | 442 | dom/observable/tentative | `promise_test: Unhandled rejection with value: object "ReferenceError: Observable is not de` |
| Speech, credentials, casting, media capabilities | 32 | 355 | media-capabilities | `Cannot read properties of undefined (reading 'watchAvailability')` |
| Ruby | 47 | 20 | css/css-ruby | `assert_equals:  <div id="container" data-expected-height="N">   <ruby>     <div></div>    ` |
| Scoped custom elements | 25 | 307 | custom-elements/registries | `Illegal constructor` |
| Picture in picture | 32 | 132 | picture-in-picture | `promise_test: Unhandled rejection with value: object "ReferenceError: documentPictureInPic` |
| Grid lanes (masonry) | 18 | 144 | css/css-grid/grid-lanes/animation | `assert_equals: expected "Npx fit - content ( Npx ) minmax ( Npx , Nfr ) " but got "Npx fit` |
| Mixins and functions in CSS | 13 | 95 | css/css-mixins/functions | `assert_equals: expected "Npx" but got "Npx"` |

## Hardly used

| What | Tests | Subtests | Mostly in | Most common message |
| --- | --- | --- | --- | --- |
| WebNN | 394 | 9931 | webnn/conformance_tests | `assert_implements: missing navigator.ml undefined` |
| Gap decorations | 264 | 2466 | css/css-gaps/animation | `assert_not_equals: property should be set got disallowed value ""` |
| WebGPU/WebUSB/Bluetooth/other devices | 208 | 1371 | webusb | `assert_implements: FedCM is not supported undefined` |
| Prerender/prefetch rules | 254 | 319 | speculation-rules/prerender | `Error: assert_implements: Prerendering must be supported (document.prerendering) undefined` |
| XHTML entities | 2 | 4240 | html/the-xhtml-syntax/parsing-xhtml-documents | `assert_not_equals: XHTML Mobile N parsing the entity reference caused a parse error; got d` |
| WebXR | 103 | 843 | webxr | `assert_implements: webglN not supported. undefined` |
| Signed exchanges, web bundles, allow lists | 127 | 288 | connection-allowlist/tentative | `Test timed out` |
| WebTransport | 82 | 1007 | webtransport | `promise_test: Unhandled rejection with value: object "ReferenceError: WebTransport is not ` |
| Text-spacing-trim | 55 | 1050 | css/css-text/text-spacing-trim | `Error: assert_implements: undefined / ` |
| Drawing elements into canvas | 96 | 129 | html/canvas/element/manual/draw-element-image/privacy | `assert_implements: Missing canvas.requestPaint undefined` |
| Houdini paint/layout | 91 | 83 | css/css-paint-api | `promise_test: Unhandled rejection with value: object "TypeError: Cannot read properties of` |
| `<geolocation>`, `<install>` and other permission elements | 79 | 276 | html/semantics/permission-element/geolocation-element | `promise_test: Unhandled rejection with value: object "TypeError: undefined is not a functi` |
| JPEG XL | 45 | 12 | jpegxl | `promise_test: Unhandled rejection with value: object "Error: image load failed: resources/` |
| Canvas layers/filters | 18 | 8 | html/canvas/element/manual/filters | `assert_true: ctx.filter == 'none' expected true got false` |
