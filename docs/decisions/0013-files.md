# 13. Files of a site

`navigator.storage.getDirectory()` gives a site directories and files that only it can see. Databases compiled to WebAssembly
keep their data there, so files must be fast to read and write at any position, and must not break.

## How it is made

- `crates/storage` has the files next to the [caches](0012-caches.md). They share one queue for each storage key, one total and
  the way that everything is cleared.
- What is in files is in files of the system, as nothing is faster. **Their names are numbers.** The names and directories that
  a site makes up are in an index in redb, so whatever it calls something, no path of the system depends on it.
- A handle is a list of names, as the [specification](https://fs.spec.whatwg.org/) has it, and not something that is
  open. It can lead nowhere, and be stored or passed on.
- Every entry counts for 256 bytes and its name besides what is in it, or a site could have any number of empty files.

## Writing

- `createWritable()` writes to a copy. Closing it saves the copy and then changes one number in the index, so whoever reads the
  file sees the old one or the new one, also after a crash. Files that the index no longer names are only removed once the index
  is saved.
- `createSyncAccessHandle()`, which only dedicated workers have, reads and writes the file itself in the thread of the worker,
  without the queue. `flush()` waits until the file and the index are saved.
- A file that is open is locked as the specification says. A stream that failed gives its lock back at once, and one
  that nobody has any more when it is collected.
- When everything is cleared, those who still have a file open go on with one that nobody finds, and that is gone when they end.

## What to know

- What a script asks for is done in order. A file that is opened right after `move()` or `remove()` was called, without
  waiting for that, is not found, while other browsers say that it is locked.
- `getFile()` reads the whole file into memory.
- `FileSystemObserver`, storage buckets and the pickers for files of the person are missing.
