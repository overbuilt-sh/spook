# 12. Caches

`caches` keeps responses for as long as a site wants, mostly so that it works without a network. They can be many and large,
and unlike anything else that is stored, some of them are not for the site to read.

## How it is made

- `crates/storage` has the caches, without JavaScript, and joins them with the databases of
  [IndexedDB](0010-indexed-db.md), so that both have one total and are cleared together.
- Each storage key, so each origin within each top-level site, has one file of redb, for the same reasons as there. It goes
  away once it has no caches.
- A site's caches have a queue, and one thread that does what is in it, in order, for as long as there is something to do.
  Pages never wait for the disk.
- Entries are found by their address without its query, so `ignoreSearch` is no slower. Bodies are in parts of 64 KiB, as
  redb would take up to twice the space for long values.
- What `addAll` stores is written at once or not at all. As with databases, the last second may be missing after a power cut.
- A cache that was deleted still works for scripts that have it. It is removed when the last of them lets go, or the next
  time that the file is opened.

## Responses of other sites

A page may load `https://bank.example/account` with `no-cors` and store the answer, but must learn nothing about it.

- `Response` keeps the real answer in a field that no script can reach, and shows an empty one. The two are only split where
  the object is made, so an answer from a cache is as hidden as one from the network.
- Errors do not depend on what is hidden. For example, `put` refuses responses with the status 206 or `Vary: *`, but
  not if they are hidden, and `add` refuses all hidden ones in the same way.
- **Their size is hidden too.** The total in `navigator.storage.estimate()` would otherwise tell how long the answer is, and
  so perhaps whether someone is logged in there. The [Storage Standard](https://storage.spec.whatwg.org/#usage-and-quota)
  allows and encourages this, but does not say how.

Each hidden response counts for a multiple of 4 MiB, and never for less than its size. Adding something random each time
would be simpler, but whoever stores the same answer a thousand times could take the average. Instead, where the steps begin is
shifted by an amount that is secret, different whenever the browser starts, and the same for all answers of one origin.
Storing something again then tells nothing new. An answer can still turn out to be on the other side of a
step, which for a difference of 100 KB happens in one of forty cases.

The limit uses the same numbers as the total, as it would tell the difference otherwise. A site can have at most 2560
hidden responses in its 10 GiB. The list of site data for people shows how much space is really used.

## What to know

- Responses are in memory as a whole while they are stored or read.
- `Cross-Origin-Resource-Policy` is not checked when a hidden response is taken out, as we do not have
  `Cross-Origin-Embedder-Policy` yet, which it depends on there.
- Storage buckets are missing.
