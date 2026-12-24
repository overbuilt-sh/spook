# 18. Editing

What the user writes in `contenteditable` elements and documents with `designMode` is changed by the code in
`crates/bindings/src/editing/`, which scripts also reach with `execCommand`.

- It follows the [execCommand draft](https://w3c.github.io/editing/docs/execCommand/), which browsers never agreed on
  in all points. Where Web Platform Tests expect what browsers do now, we do that.
- An `Editor` makes all changes for one command. It works on a range of its own, notes each change so that it can be
  undone, and sets the real selection once, at the end.
- Keys, input methods, and pasting send `beforeinput` and `input` with target ranges, and do nothing if a script
  cancels the first. Commands from scripts only send `input`. Editors that keep their own model of the text, as most do
  now, need no more than these events and the selection.
- Text typed at either end of a link is not part of it, and an address that is typed does not become a link.
- Pasted markup is cleaned first: nothing in it can run, load or restyle the page (`html/clipboard.rs`). What scripts
  insert is not.
- A new line keeps how the text looks. Lines are `<div>` elements unless the page asks for `<p>`, and just line breaks
  in hosts that cannot have blocks.
- Line breaks leave an empty text in the layout, and an editable block without any lines gets one, so that the caret has
  a place there and the arrow keys find it.

Known gaps: the white space styles of paragraphs that are joined are not kept with extra `<span>` elements, target
ranges do not tell of shadow trees, and arrow keys go the wrong way in text from right to left.
