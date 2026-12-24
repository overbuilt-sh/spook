# 14. Service workers

A service worker is a script that a site leaves with the browser. It runs without a page, and answers the requests of the
site's pages, so that they work without a network. It decides what every later visit shows, so mistakes here last.

## Parts

- **`crates/storage` keeps registrations** next to [caches](0012-caches.md) and [files](0013-files.md), in the same way: by storage
  key, with one queue. A registration has its scope, what `updateViaCache` says, when it was last checked, the settings of
  navigation preload, and up to two workers. A worker has its address, type, policies, the events that it listens to,
  and all of its scripts as they were loaded, so it starts without a network.
- **`crates/bindings` runs them.** `ServiceWorkers` is one object for all pages of a session, like `Stores`. It knows the
  registrations, the workers that run and all clients, and carries out the algorithms of the
  [specification](https://w3c.github.io/ServiceWorker/). None of them blocks: each waits for its next message.
- **`crates/net` asks them.** A request can carry a `Controller`, which is a trait there, as `crates/net` must not know about
  scripts. `http::fetch` asks it before anything else, also before a CORS preflight and the cache, as the
  [Fetch Standard](https://fetch.spec.whatwg.org/#http-fetch) says. The answer is a response, an error, or that the network
  should be used.

So stylesheets, pictures and fonts, which the engine loads, need no code of their own. They only have to carry the
controller of their document, which is set where the document's other properties are.

A worker is never asked for what plugins, reports or service workers load themselves. Pages that were loaded ahead of a
click are not used if a worker would answer, as it did not see them. Everything else falls back to the network if
no worker listens for `fetch`, and no thread is started for it.

## Workers

- A service worker has a thread and a world, like [other workers](../../crates/bindings/src/workers), and a third kind of
  global scope. It starts when there is an event for it.
- It ends after 30 seconds without events. One event may take five minutes, and a script that does not return
  for 30 seconds is stopped. Events that come while it ends wait for it to start again.
- What it writes to the console, and errors that nobody handles, show in the page that it controls and that was used last.
- `blob:` addresses and broadcast channels belong to the session, so tabs and service workers share them. Both are kept
  apart by storage key, and the addresses end with the page or worker that made them.
- What goes between threads are copies: requests, responses and messages. Bodies of responses are passed on piece by piece.

## Routes

A worker can say while it is installed which requests should go straight to the network or to a cache, or to both the network
and the worker at once. These routes are stored with the worker and looked at before it is started, so such requests do
not wait for its thread.

- Patterns for addresses are [`URLPattern`](../../crates/bindings/src/url_pattern), without regular expressions of
  their own. All routes together get a fixed number of steps for one request, after which no pattern matches anymore, as
  others wait for the same thread.
- In a race the first good answer wins. If the worker leaves the request to the network, the request that is already on its way
  is used. One that needs a CORS preflight is not raced, and only asked for if the worker does not answer.
- `fetch(event.request)` in a worker that is in a race asks the server a second time.

## Clients

Each window and worker registers as a client when it is made, with an identifier that cannot be guessed, its address and
its post box, and leaves when it ends. It is announced before that, when its document or script is asked for, so the worker
that answers can already name it: `resultingClientId` for documents, for which `clientId` is empty. A redirect to another
origin makes a new identifier, so that nobody can follow it. Its controller is chosen once:

- For a document or a worker that is loaded, by storage key and address, before the request is sent, and again after each
  redirect. The longest scope that fits wins. If a redirect leads to where no scope fits, the last one stays.
- What has no address of its own, like `about:blank` or `blob:`, has that of its creator, if the origins are the same.
- `clients.claim()` changes it, and nothing else does.

## Rules that keep people safe

- Only secure contexts have service workers. The script has to be of the same origin, with a type for JavaScript and without
  redirects, and controls no more than its directory unless `Service-Worker-Allowed` says so.
- **A worker never controls the same site inside of another one,** as registrations belong to a storage key.
- A response keeps its type on the way. One that a page may not read is still hidden in the worker and in the page that gets it from
  there, and a request with CORS does not accept it. `crates/net` checks this, so no worker can go around it.
- The policies of the page are checked before the worker is asked, and again for the address that the answer has.
- A worker that passes a navigation on without a change does so in the name of whoever asked. Servers see where it came
  from, and cookies with `SameSite` are left out as they would be without a worker. Once it changes anything, it asks for
  itself.
- What a hidden response says is never shown to scripts, but a worker can pass it on. Its size and errors are hidden too.
- Scripts are checked for changes when a page is opened, at least every 24 hours past the HTTP cache. So a broken worker
  can always be replaced. Reloading with the shift key goes around it.
- Clearing the data of a site ends its workers at once and makes them redundant, also with `Clear-Site-Data`.
- Registrations and scripts count for the total of the site.

## Cookies

A worker reads and sets cookies as a page at the address of its script could, so never those with `HttpOnly`. It hears of
changes only for what its registration subscribed to, and only of cookies that a script at both the scope and the
subscribed address could read. Subscriptions are stored with the registration. As workers need a page to know how to load
things, a site that was not opened since the browser started hears of nothing.

## When the browser starts again

Each storage key has one file with its registrations and all scripts, which `crates/storage` writes as a whole whenever
something changes. It is read when the first page of the site is asked for, so other sites cost nothing.

That page has no worker yet that could be asked how to load things, so navigations carry what is needed. How far into the
network a worker may reach is stored with it, as an answer that never came from a server cannot tell. A worker that was
waiting takes over then, as no page can have the old one anymore.

## Order

1. Registering, installing, activating, updating and removing; messages; clients.
2. Fetch events for what pages load, then for navigations and workers.
3. Navigation preload, which asks the server for a page while its worker starts, and storage across restarts. Then
   static routes. All of this is done.
4. Changes of cookies, and notifications. A page of the site shows those, as only pages have a place on the screen: the
   one that was used last. What the user does with them wakes the worker, which may then open or show one tab. Without
   an open page there are none. Push messages need a decision of their own.
