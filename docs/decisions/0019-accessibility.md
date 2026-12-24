# 19. Accessibility

Screen readers, voice control and tests get to know pages, and the browser's own interface, as a tree of roles, names,
states and values.

- `crates/accessibility` makes that tree from a document and its styles, by HTML-AAM, SVG-AAM, ARIA and accname. What
  only the engine knows, such as places and what takes the focus, it asks through the `Host` trait.
- Nothing is made until something asks. After that, each `Update` only has the nodes that are different, and updates
  are plain messages, so that they can come from another process (see [0015](0015-process-isolation.md)). A page that
  always changes tells about it now and then, in a small share of its time.
- Each document has a tree of its own. The node of a frame names the document in it.
- Places count from the corner of the document and there is one number for how far it is scrolled, so scrolling does not
  change every node. Texts and fields have their lines, with how far along them each character goes, and the selection
  is two places in the tree. The browser finds lines and words from that without asking the page.
- The interface is made of documents too, which are written anew whenever something changes. `Steady` gives their
  nodes the same ids each time.
- In the browser, `accessible/scene.rs` joins windows, interface and pages, and says what happened as events that every
  system has in some form. The connection to a system is behind `Link`, and all it can do is an `Act`.
- On Linux that is AT-SPI over D-Bus (`accessible/atspi/`), in one thread that answers messages as they come. Text is
  not an object there: what is around it has it, with U+FFFC where other objects are. The connection is only there
  while the desktop says that something listens.
- Everything in the interface can be reached with Tab (`browser/stepping.rs`): it goes through the controls in the
  order that they are read, and past the last one to the page. F6 goes from the page to the address and back. Dialogs
  keep the keys until they close, and what had them before gets them back.
- Pages are not told that a screen reader is used, and cannot tell its clicks from those of a keyboard.
- Tests read the computed role and name from this same tree's rules.

On macOS, `accessible/voiceover` answers AppKit. What it answers is worked out by code that is the same on every system
and has its tests there; only `element.rs` knows Objective-C, and has unsafe code, as there is no other way to declare a
class. The view of a window gets a class of its own that only says what is in it. Nothing is read from pages before the
first question. Web pages are gone through by searches and by places in their text, which is what VoiceOver uses.

Pages and the interface hear when the system asks for less movement or more contrast. On Linux that comes from the
desktop portal.

Known gaps: updates still look at the whole document to find what is different, fonts and
colors of texts are not passed on, and texts in SVG have no lines.
