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
- Backspace and Delete join list items on one line and only move the first line of an item that has more. Scripted
  `delete` keeps their lines apart with a `<br>` and moves whole items, as `editing/data/delete.js` expects. One plan
  (`editing/lists.rs`) gives both the target range and the change, so that events tell of what is deleted.
- Scripts can join lines that have `contenteditable=false` elements in them, which move along. Backspace and Delete
  leave such lines apart, but delete such elements if they are selected.

The tentative `input-events-get-target-ranges-*` tests contradict themselves or each other here, and we do not follow
them:

- After `item1<br><br>`, Backspace is to report both line breaks though one stays, and Delete before them is to join the
  next item though it is not at the end of its own.
- The start for Backspace is the end of the text, but the end of the item if the next one has a second line.
- `<li>[item1</li><li><ul><li>item2]` is to keep the nested item, unlike the same selection without the `<li>` between.
- One test expects `ist-item3` and `ist-item4` from a list that only has `list-item3`.
- `join_1_1` and `join_2_1` for `<dl>` have ranges that are not those of their selection and result, and the test for
  `<dl>` beside other lists has a tag with one `}` too many.

Some tests in `editing/run` expect what the `execCommand` draft says and no browser does. We do what browsers do, or
keep the markup valid:

- `inserthorizontalrule` is to leave a selected `contenteditable=false` element where it was. It goes with the rest.
- `insertorderedlist` in a nested `<ul>` is to change the lists around it too, or take it out of its item. Only the
  nested list changes.
- `outdent` is to put what is left of a nested list right into the outer list. It stays in an item.

Lines that join another one keep what their white space did, in a `style` attribute and with a `<span>` for plain text.
That is not so for a `<pre>` which the page has no rule for, as in other browsers.

Known gaps: target ranges do not tell of shadow trees, and arrow keys go the wrong way in text from right to left.
