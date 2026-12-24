# Fonts of the system are mapped, not copied

Fonts with all Chinese, Japanese and Korean letters have 20 MB and more, and a page like a long Wikipedia article uses
several of them. Spook copied each one, once for every face in a file, and kept the copies until it was closed.

Now the system maps the file (`memmap2`, MIT or Apache-2.0, which many Rust programs with fonts use). It reads only the
parts that are used, can forget them whenever it needs the room, and all faces in a file share them.

Mapping is `unsafe`, as the bytes must not change meanwhile. So only files that the user of the browser cannot write to
are mapped: those that came with the system or were installed for all users. Others are copied, as before. If an
administrator cuts such a file short in place, instead of putting a new one there, the browser can crash.

Fonts with pictures in an `sbix` table, which are the emoji of macOS, still have their pictures read one at a time.
