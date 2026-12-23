# 10. IndexedDB

Sites keep mail, documents and sessions in IndexedDB. It needs ordered records, transactions that see one state while
others write, and files that survive a crash.

## What stores the records

[redb](https://github.com/cberner/redb) 5, a B-tree in one file, written in Rust. It has snapshots for
readers next to a writer, checksums, and a stable file format.

- **SQLite** is what other browsers use. It is proven, but it is C, and we would use little more than its B-tree.
- **A store of our own** would have to learn again what others know about disks and crashes, and nothing in it would be
  about the web.
- **fjall** is a log-structured store. It keeps a directory of files and threads that tidy up for each database, which is
  much for a site that stores a few kilobytes.

redb needs Rust 1.90, so the workspace does now as well.

## How it is made

- `crates/databases` knows nothing of JavaScript. It has the keys, the schema, the files, and whose turn it is.
- Each storage key, so each origin within each top-level site, has one file. Sites cannot slow each other down,
  and clearing one is removing a file.
- Keys become bytes that compare like the keys do. All records are in one table: the number of the database, the store
  and the index, then the key.
- A transaction keeps what it writes in memory and reads through it. When it commits, a thread writes everything at once.
  Nothing needs to be undone after an abort or a crash.
- Requests run on the thread of the page, one in each task. Most take microseconds, less than going to another
  thread and back would.
- Values are the bytes of a structured clone, in a format of ours that starts with its version.

## What to know

- A commit is flushed to the disk within a second, unless the transaction asks for `strict`. After a power cut the last
  second may be missing, but never half of a transaction.
  This is what the specification calls `relaxed`.
- Very large transactions need as much memory as they write.
- A second process with the same profile gets databases in memory, as only one may write a file.
- An origin may store 10 GiB. Nothing is thrown away on its own when the disk is full.
