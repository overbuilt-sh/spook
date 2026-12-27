# What is missing

Tests that Chrome 159 passes and Spook at 6d83de7a does not, which passes 66.7% of 74445 tests. Written by missing.py after each full run. Within a table the most tests come first, with 20 subtests counted like one test. How much sites use something is a judgement.

## Used by many sites

| What | Tests | Subtests | Mostly in | Most common message |
| --- | --- | --- | --- | --- |
| Anchor positioning | 466 | 11778 | css/css-anchor-position | `assert_equals: expected N but got N` |
| Grid | 437 | 5507 | css/css-grid/abspos | `assert_equals:  <div class="grid verticalRL">   <div data-offset-x="N" data-offset-y="N" d` |
| WebRTC, getUserMedia, screen capture | 447 | 4250 | webrtc | `promise_test: Unhandled rejection with value: object "ReferenceError: RTCPeerConnection is` |
| WebAudio | 361 | 5258 | webaudio/the-audio-api/the-audioparam-interface | `promise_test: Unhandled rejection with value: object "ReferenceError: OfflineAudioContext ` |
| View transitions | 429 | 250 | css/css-view-transitions | `Test timed out` |
| Canvas | 344 | 1200 | html/canvas/element/manual/draw-element-image | `assert_equals: Red channel of the pixel at (N, N) expected N but got N` |
| CSS colors | 78 | 6282 | css/css-color/parsing | `assert_equals: expected "color(srgb N N N)" but got "rgb(N, N, N)"` |
| CSS values and `calc()` | 162 | 4356 | css/css-values | `assert_equals: expected "Npx " but got "Npx "` |
| Motion path | 132 | 4849 | css/motion/animation | `assert_true: 'from' value should be supported expected true got false` |
| Fonts in CSS and `FontFace` | 167 | 3419 | css/css-fonts | `promise_test: Unhandled rejection with value: object "ReferenceError: FontFace is not defi` |
| Flexbox | 292 | 673 | css/css-flexbox | `assert_equals:  <div data-offset-x="N"><span></span></div> offsetLeft expected N but got N` |
| Scroll-driven animations | 233 | 1814 | scroll-animations/css | `promise_test: Unhandled rejection with value: object "TypeError: undefined is not a functi` |
| WebVTT | 296 | 351 | html/semantics/embedded-content/media-elements/track/track-element | `Test timed out` |
| Pointer and touch events | 198 | 2082 | pointerevents | `promise_test: Unhandled rejection with value: object "Error: there is no touch here"` |
| Pseudo-elements and highlights | 270 | 544 | css/css-pseudo | `Highlight is not defined` |
| White space, line breaks and other CSS text | 249 | 427 | css/css-text/white-space | `assert_not_equals: property should be set got disallowed value ""` |
| Rich text editing | 171 | 1762 | editing/other | `assert_in_array: white-space should be preserved by <span> elements with class or style at` |
| DOM | 184 | 1470 | dom/nodes/moveBefore | `undefined is not a function` |
| WebGL (its own large suite is not here) | 28 | 4281 | webgl | `assert_true: Should be able to get a context. expected true got false` |
| Default look of HTML | 157 | 1539 | html/rendering/replaced-elements/svg-embedded-sizing | `assert_equals: expected N but got N` |
| CSSOM | 151 | 1533 | css/cssom | `assert_equals: expected N but got N` |
| CSS for controls | 176 | 780 | css/css-ui | `assert_equals: expected "rgb(N, N, N)" but got "rgb(N, N, N)"` |
| Page and column breaks | 207 | 86 | css/css-break | `assert_equals: offsetTop expected N but got N` |
| Fetch | 147 | 1001 | fetch/compression-dictionary | `fetchLater is not defined` |
| CSS2 and tables | 187 | 135 | css/css-tables | `assert_equals: expected N but got N` |
| Transforms, also in 3D | 135 | 1118 | css/css-transforms | `assert_not_equals: property should be set got disallowed value ""` |
| Parsing and serializing (`DOMParser`, `innerHTML`) | 46 | 2829 | domparsing | `promise_test: Unhandled rejection with value: object "TypeError: undefined is not a functi` |
| Sizing | 158 | 588 | css/css-sizing/stretch | `Test timed out` |
| Overflow and `line-clamp` | 156 | 331 | css/css-overflow | `promise_test: Unhandled rejection with value: object "Error: there is no touch here"` |
| History and navigation | 150 | 315 | html/browsers/history/the-location-interface | `Could have been BFCached but actually wasn't` |
| Other HTML | 135 | 539 | html/semantics/links/downloading-resources | `Test timed out` |
| Navigation API | 153 | 165 | navigation-api/navigate-event/cross-window | `Test timed out` |
| Forms | 116 | 780 | html/semantics/forms/the-input-element | `assert_false: expected false got true` |
| Resource timing, preload, early hints | 120 | 689 | loading/early-hints | `assert_implements: Longtasks are not supported. undefined` |
| Drag and drop | 144 | 168 | html/editing/dnd/drop | `assert_unreached: No drop event fired within Nms of the input actions completing Reached u` |
| Text decor | 137 | 266 | css/css-text-decor | `assert_true: text-emphasis-style doesn't seem to be supported in the computed style expect` |
| Animations and transitions | 96 | 1042 | css/css-animations/parsing | `assert_equals: expected N but got N` |
| COOP/COEP/origin | 116 | 606 | html/browsers/origin/api | `assert_equals: expected true but got false` |
| Borders and backgrounds | 128 | 338 | css/css-backgrounds | `assert_not_equals: property should be set got disallowed value ""` |
| Scripts/modules | 120 | 469 | html/semantics/scripting-1/the-script-element/moving-between-documents | `assert_unreached: Script error event fired unexpectedly Reached unreachable code` |
| MSE and EME | 118 | 502 | encrypted-media | `undefined is not a function` |
| `display`, shadows, shapes, margins | 121 | 415 | css/css-box/margin-trim | `assert_equals:  <item data-offset-y="N" class="collapsed"></item> offsetTop expected N but` |
| CSS images and gradients | 77 | 1166 | css/css-images | `assert_not_equals: property should be set got disallowed value ""` |
| Scheduler | 118 | 341 | scheduler | `promise_test: Unhandled rejection with value: object "ReferenceError: TaskController is no` |
| Canvas fonts and text | 121 | 188 | html/canvas/offscreen/text | `assert_equals: ctx.letterSpacing === 'Npx' (got [undefined], expected Npx[string]) expecte` |
| Inline layout | 125 | 97 | css/css-inline/initial-letter | `assert_equals:  <span data-offset-y="N"></span> offsetTop expected N but got N` |
| Images, `<object>`, `<embed>`, image maps | 116 | 199 | png/progressive | `Test timed out` |
| Popover/dialog/interestfor/menu | 104 | 396 | html/semantics/interestfor | `assert_true: interestfor is not supported expected true got false` |
| Shadow focus, reference target | 110 | 265 | shadow-dom/focus | `assert_equals: expected Element node <div tabindex="N">aboveHost</div> but got Element nod` |
| Multicol | 120 | 58 | css/css-multicol | `assert_equals: expected N but got N` |
| HTML parser | 110 | 179 | html/syntax/speculative-parsing/generated/document-write | `Unhandled rejection: assert_not_equals: speculative case did not fetch got disallowed valu` |
| Content/counters/lists | 107 | 200 | css/css-content | `assert_equals: expected -N but got N` |
| Writing modes | 107 | 87 | css/css-writing-modes/forms | `assert_not_equals: got disallowed value N` |
| Alignment | 54 | 1126 | css/css-align/default-alignment | `assert_equals: expected N but got N` |
| Mouse and keyboard events, `inert`, input events | 95 | 296 | html/user-activation | `promise_test: Unhandled rejection with value: object "TypeError: Cannot read properties of` |
| Selectors | 95 | 282 | css/selectors | `assert_equals: expected "rgb(N, N, N)" but got "rgb(N, N, N)"` |
| Masks, filters, blending | 106 | 50 | html/canvas/offscreen/compositing | `assert_approx_equals: Red channel of the pixel at (N, N) expected N +/- N but got N` |
| `innerText` and other HTML DOM | 48 | 1136 | html/dom | `assert_equals: expected "abc\n  \ndef" but got "abc\n\ndef"` |
| Media elements | 97 | 142 | html/semantics/embedded-content/media-elements/media-playback-while-not-visible-permission-policy | `step_wait_func: waiting for play to be rejected Timed out waiting on condition` |
| Container queries | 82 | 413 | css/css-conditional/container-queries/scroll-state | `Error: assert_implements: Basic support for scroll-state container queries required undefi` |
| `content-visibility` and containment | 95 | 120 | css/css-contain/content-visibility | `assert_equals: #positioned should be anchored because #anchor is on-screen. expected N but` |
| Other CSS | 70 | 599 | css/css-syntax | `assert_equals: expected false but got true` |
| Mixed content, upgrade | 81 | 342 | mixed-content/gen/iframe-inherit.meta/unset | `assert_equals: The resource request should be 'allowed'. expected "allowed" but got "block` |
| Text selection | 79 | 381 | scroll-to-text-fragment | `assert_equals: Expected to scroll expected true but got false` |
| Scroll snap | 88 | 170 | css/css-scroll-snap | `assert_true: scrollsnapchanging not supported expected true got false` |
| Intersection/resize observer | 88 | 170 | intersection-observer | `assert_approx_equals: intersectionRatio expected N +/- N but got N` |
| Custom elements | 72 | 451 | custom-elements | `assert_equals: expected N but got N` |
| Positioning and sticky | 86 | 157 | css/css-position | `assert_equals: expected N but got N` |
| Subgrid | 82 | 190 | css/css-grid/subgrid | `assert_equals:  <div data-offset-y="N" class="item small last"></div> offsetTop expected N` |
| Events, scripts and `document.open` | 69 | 442 | html/webappapis/system-state-and-capabilities/the-navigator-object | `Test timed out` |
| CSP | 70 | 264 | content-security-policy/embedded-enforcement | `assert_unreached: No message should be sent from the frame. Reached unreachable code` |
| Quirks and compatibility | 60 | 373 | quirks | `assert_equals: quirks mode expected "Npx" but got "Npx"` |
| SVG and MathML | 61 | 277 | svg/styling | `assert_equals: expected N but got N` |
| Scroll bars, scroll anchoring, overscroll | 69 | 86 | css/css-scrollbars | `assert_equals: expected N but got N` |
| Webauthn | 52 | 365 | webauthn | `Unhandled rejection: add_virtual_authenticator() is not implemented by testdriver-vendor.j` |
| Windows and `window.open` | 55 | 261 | html/browsers/the-window-object/open-close | `Test timed out` |
| Media queries | 34 | 469 | css/mediaqueries | `assert_true: expected true got false` |
| Cascade, layers, `@scope`, variables, nesting | 35 | 323 | css/css-cascade | `assert_equals: expected "rgb(N, N, N)" but got "rgb(N, N, N)"` |
| Clipboard | 40 | 169 | clipboard-apis | `promise_test: Unhandled rejection with value: object "ReferenceError: ClipboardItem is not` |
| Encodings | 45 | 61 | encoding-detection | `assert_equals: Expected windows-N expected "windows-N" but got "windows-N"` |
| Notifications and push | 22 | 506 | background-fetch | `promise_test: Unhandled rejection with value: object "TypeError: Cannot read properties of` |
| Frames | 40 | 78 | html/anonymous-iframe | `assert_equals: expected "load" but got "block"` |
| XMLHttpRequest | 36 | 98 | xhr | `assert_equals: expected "timeout" but got "load"` |
| Fullscreen | 39 | 37 | fullscreen/api | `promise_test: Unhandled rejection with value: object "TypeError: Cannot enter fullscreen"` |
| `@property` | 6 | 407 | css/css-properties-values-api | `The initial value does not fit the syntax, or is not the same everywhere` |
| Service workers | 19 | 51 | service-workers/service-worker | `promise_test: Unhandled rejection with value: object "TypeError: Cannot read properties of` |
| Render blocking | 11 | 26 | html/dom/render-blocking | `Uncaught TypeError: undefined is not a function / Message { level: "error", text: "Uncaugh` |
| `zoom` and viewport | 7 | 2 | css/css-viewport/zoom | `assert_equals: expected "N" but got "N"` |
| `visualViewport` | 1 | 2 | visual-viewport |  |

## Used by few sites yet

| What | Tests | Subtests | Mostly in | Most common message |
| --- | --- | --- | --- | --- |
| Typed OM | 316 | 12446 | css/css-typed-om/the-stylepropertymap/properties | `Uncaught ReferenceError: CSSKeywordValue is not defined / Message { level: "error", text: ` |
| WebCodecs | 309 | 4384 | webcodecs | `promise_test: Unhandled rejection with value: object "ReferenceError: VideoEncoder is not ` |
| Other | 396 | 2425 | url | `Test timed out` |
| Paint/LCP/event/layout timing | 394 | 645 | layout-instability | `promise_test: Unhandled rejection with value: object "Error: Layout Instability API not su` |
| Corner-shape/border-shape | 190 | 934 | css/css-borders/corner-shape | `assert_array_approx_equals: property N, expected N +/- N, expected N but got N` |
| Sanitizer (setHTML) | 45 | 3473 | sanitizer-api | `undefined is not a function` |
| Select element styling | 177 | 284 | html/semantics/forms/the-select-element/customizable-select | `assert_equals: appearance:base-select must be supported in order to run this test. expecte` |
| Scroll markers/buttons | 172 | 188 | css/css-overflow/scroll-markers | `assert_equals: expected N but got N` |
| Integrity, trusted types, policies | 135 | 436 | html/document-isolation-policy | `assert_unreached: Should have rejected: undefined Reached unreachable code` |
| Sensors, battery, idle and similar | 103 | 686 | orientation-sensor | `assert_implements: AbsoluteOrientationSensor is not supported. undefined` |
| Templates that stream (`<template for>`) | 60 | 609 | html/semantics/scripting-1/the-template-element/template-for | `promise_test: Unhandled rejection with value: object "TypeError: undefined is not a functi` |
| Focusgroup | 77 | 233 | html/interaction/focus/focusgroup/tentative/sequential-navigation | `assert_equals: expected Element node <span id="itemN" tabindex="N">itemN</span> but got El` |
| Speech, credentials, casting, media capabilities | 42 | 761 | media-capabilities | `Cannot read properties of undefined (reading 'watchAvailability')` |
| Observable | 51 | 531 | dom/observable/tentative | `promise_test: Unhandled rejection with value: object "ReferenceError: Observable is not de` |
| Ruby | 64 | 26 | css/css-ruby | `assert_not_equals: property should be set got disallowed value ""` |
| Scoped custom elements | 41 | 467 | custom-elements/registries | `Illegal constructor` |
| Picture in picture | 43 | 131 | document-picture-in-picture | `promise_test: Unhandled rejection with value: object "ReferenceError: documentPictureInPic` |
| Mixins and functions in CSS | 21 | 351 | css/css-mixins/functions | `assert_equals: expected "PASS" but got "--f()"` |
| Grid lanes (masonry) | 27 | 144 | css/css-grid/grid-lanes/animation | `assert_true: 'subgrid [a] repeat(auto-fill, [b]) [c]' is a supported value for grid-templa` |
| Wasm | 5 | 9 | wasm/serialization/memory | `assert_throws_dom: function "() => {     new Notification("Bob: Hi", { data: [       { get` |
| Accessibility tree | 1 | 13 | wai-aria | `assert_array_equals: IDL-set elements survive content-attribute removal value is null, exp` |
| XPath | 0 | 4 | domxpath | `assert_throws_dom: function "() => {     document.evaluate("/foo:bar", document.documentEl` |

## Hardly used

| What | Tests | Subtests | Mostly in | Most common message |
| --- | --- | --- | --- | --- |
| WebNN | 552 | 13705 | webnn/conformance_tests | `assert_implements: missing navigator.ml undefined` |
| Gap decorations | 380 | 3815 | css/css-gaps/animation | `assert_not_equals: property should be set got disallowed value ""` |
| WebGPU/WebUSB/Bluetooth/other devices | 279 | 1931 | webusb | `assert_implements: FedCM is not supported undefined` |
| Prerender/prefetch rules | 352 | 450 | speculation-rules/prerender | `Error: assert_implements: Prerendering must be supported (document.prerendering) undefined` |
| XHTML entities | 2 | 4240 | html/the-xhtml-syntax/parsing-xhtml-documents | `assert_not_equals: XHTML Mobile N parsing the entity reference caused a parse error; got d` |
| WebXR | 154 | 1087 | webxr | `assert_implements: webglN not supported. undefined` |
| Signed exchanges, web bundles, allow lists | 176 | 403 | connection-allowlist/tentative | `Test timed out` |
| WebTransport | 120 | 1330 | webtransport | `promise_test: Unhandled rejection with value: object "ReferenceError: WebTransport is not ` |
| Drawing elements into canvas | 132 | 165 | html/canvas/element/manual/draw-element-image/privacy | `assert_implements: Missing canvas.requestPaint undefined` |
| Houdini paint/layout | 129 | 128 | css/css-paint-api | `promise_test: Unhandled rejection with value: object "TypeError: Cannot read properties of` |
| `<geolocation>`, `<install>` and other permission elements | 118 | 323 | html/semantics/permission-element/geolocation-element | `promise_test: Unhandled rejection with value: object "TypeError: undefined is not a functi` |
| Text-spacing-trim | 73 | 1050 | css/css-text/text-spacing-trim | `Error: assert_implements: undefined / ` |
| JPEG XL | 58 | 15 | jpegxl | `promise_test: Unhandled rejection with value: object "Error: image load failed: resources/` |
| Canvas layers/filters | 22 | 21 | html/canvas/element/manual/filters | `assert_throws_dom: canvas.toDataURL should throw SecurityError for SVG using visited color` |
