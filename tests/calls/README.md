# Calls with other browsers

`call.py` lets two browsers on this computer call each other, with simulated cameras and microphones. The first of a
pair makes the offer. It tests data, sound, pictures, turning both off and on, ICE restarts and hanging up:

```sh
cargo build --release -p spook-engine --example visit
python3 tests/calls/call.py spook-spook spook-chrome chrome-spook --chrome google-chrome
python3 tests/calls/call.py spook-firefox --firefox ~/firefox/firefox --minutes 10
```

Signals go through a server on 127.0.0.1 that only lives as long as the test. With `--minutes`, both stay in the call,
and it prints how much work and memory each of them needs, and how long sound waits. It needs Linux and Python 3.11.

Other browsers are not part of Spook, and nothing of them belongs in here.
