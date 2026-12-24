# 19. Spaces

A window shows the tabs of one space at a time. Each space has logins and data of its own, so that the same site can
know the user as someone else in each.

- A space is a directory with the same files as a whole profile, and a `Session` of its own in the engine. So nothing
  that sites could recognize the user by is shared, and that needs no space in any key: cookies, stored data, service
  workers, answers in the cache, connections, encrypted sessions, strict hosts, logins, locks and channels. The
  alternative was one store with the space in every key, where a single forgotten one would be a leak.
- The history, bookmarks, closed tabs, downloads, zoom and permissions belong to a space as well, as they tell what the
  user did there. Settings are for all of them, and files go to the same directory. The list of downloads keeps the
  last 200 of each space, without passwords in addresses, and goes along with the history when that is cleared.
- Once there are several, the window around the page has a little of the color of its space. Its small letters stay as
  easy to read as before, which a test calculates for every color. A single space looks as it always did.
- The first space is the profile as it was before there were others, with its files where they were. Nothing had to be
  moved, so nothing can be lost on the way, and earlier versions still find it. They do not see the others, and leave
  them alone.
- A space comes into being by renaming a directory that is complete. One that the user deletes gets a note first, and
  is renamed before it is removed, as pages that are late could write into it otherwise. What was interrupted is
  finished at the next start. What cannot be understood is kept.
- Tabs of spaces that are not shown go on as they are, but cannot ask for anything. What they open stays in their
  space. Once a window closes, its other spaces keep their tabs for later.
- Private windows are in no space. They share data among themselves only, until the last one closes, and see the
  bookmarks and history of the space that they were opened from. Sites do not learn there what a space allows them, and
  cannot show notifications, which the system would write down. Links from other applications open in other windows.
- No process of a page may ever serve two spaces, or a space and private windows. Today all pages share one, see
  [15](0015-process-isolation.md).

An earlier version can open the profile at any time. It shows the first space with all that it has, writes to it as it
always did, and neither shows nor touches the others, which are there again in a later version. This was tried with
builds of both, back and forth, and by killing the new one 40 times while it opened an old profile. A profile that the
last version without spaces wrote is among the tests, in `apps/browser/tests/profile`. There are two exceptions, both
after the user deleted the first space: an earlier version starts over with an empty one, and if the browser ended
before the files were gone, it still shows them, until a later version removes them along with what was added since.

Known gaps: caches of glyphs and of the system's fonts are shared, and tabs cannot be moved to another space.
