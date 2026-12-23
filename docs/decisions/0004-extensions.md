# 4. Browser extensions

Spook will run existing extensions through the [WebExtensions](https://w3c.github.io/webextensions/specification/)
API, Manifest V3 first, rather than an API of its own. In order:

1. Isolated worlds, content scripts, messaging, `storage`, `tabs`, `scripting`, background workers, popups.
2. Installing from a file, showing what an extension may do and asking first.
3. Native messaging, which password managers use to reach their applications.
4. Request blocking, for content blockers.

This needs JavaScript in pages first. Extensions read private pages, so process isolation has to come before we
recommend them for daily use.

## Apple Passwords

Its extension talks to a helper that is part of macOS. The system kills that helper unless the browser starting it
either has the managed entitlement `com.apple.developer.web-browser.public-key-credential`, or is on
[Apple's list](https://github.com/apple/password-manager-resources#how-apple-uses-web-browser-extension-distribution-information)
by signing identifier and team. The entitlement also gives access to passkeys, and does not wait for a macOS update,
so that is the route to take. It takes an Apple Developer team, a signed and notarized build, and Apple's approval.
Pretending to be another browser is not an option.
