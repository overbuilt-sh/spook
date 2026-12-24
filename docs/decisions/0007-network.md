# 7. The network

`ureq` was simple, but it speaks only HTTP/1.1 and blocks a thread for each request. Pages load dozens of files from a
few servers, so what counts is how many can be on their way at once, and how soon the first byte can be used.

| Job | Crate | Why |
|---|---|---|
| Sockets, timers | `tokio` | What the others need. One thread runs all of it. |
| HTTP/1.1 and HTTP/2 | `hyper` | Low-level: which connection a request takes stays our decision. |
| TLS | `rustls` with `aws-lc-rs` | Its other provider, `ring`, has no post-quantum key exchange. `ureq` used the same. |
| HTTP/3 | `quinn`, `h3` | QUIC that works, and the only HTTP/3 for it. `h3` calls itself experimental, so all of it is in one file that can go again. |
| Brotli, gzip | `brotli-decompressor`, `flate2` | Fonts need them already. |
| Zstandard | `ruzstd` | Written in Rust. Servers choose what it reads, so not in C. |

We write what makes a browser's network: which requests may share a connection, when to open one, what to do first, the
cache, and everything that Fetch says. `reqwest` and the client of `hyper-util` make those choices themselves, and know
nothing of sites.

- Connections, TLS sessions and known names are separate for each site, and for requests with and without credentials.
  Servers could recognize the user otherwise.
- `Client::start` tells what arrives when it does. `Client::fetch` blocks, for those who need everything at once.
- TLS 1.3 could send a request along with the first message to a known server. Someone on the way can repeat such a
  message, so we do not.
- HTTP/3 is used once a server has offered it, at the same host only. If it does not connect within 200 ms, the usual
  way is tried as well, and the server is left alone with it for five minutes.
- Connections also belong to one part of the network: the internet, the local network or this machine. Answers in the
  cache remember theirs, so neither leads pages from the internet further in.
- The cache is separate in the same way as connections, on disk only with a profile, and readable only by the user.
- Documents are read twice at the same time: ahead, to ask for what they need, and by the page, which waits for scripts.
- Parsed style sheets stay in memory for the next page of the same site, which saves 0.1 s for each page of YouTube.
  Scripts do not: syntax trees take far more memory than the text, for at most 0.3 s of parsing. Compiling functions
  only once they are called would save more, also on the first visit.
- A link under the mouse gets a connection. Pages are loaded ahead only where a site has speculation rules for it, and
  only from its own origin.
