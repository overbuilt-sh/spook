"""Runs the Python handlers of Web Platform Tests with WPT's own server.

usage: handlers.py <wpt checkout> <port> <second port> <HTTPS port> <second HTTPS port>

The ports are those of the server in front, which passes requests for handlers
on. Prints the port of this one, and ends with the standard input.
"""

import logging
import os
import sys

root = os.path.abspath(sys.argv[1])
sys.path.insert(0, os.path.join(root, "tools"))
sys.path.insert(1, root)
import localpaths  # noqa: E402,F401

from wptserve import handlers, stash  # noqa: E402
from wptserve.config import ConfigBuilder  # noqa: E402
from wptserve.server import WebTestHttpd  # noqa: E402

NAMES = ["www", "www1", "www2", "天気の良い日", "élève"]


def main():
    ports = [int(port) for port in sys.argv[2:6]]
    http, https = ports[:2], ports[2:]
    logger = logging.getLogger()
    logger.setLevel(logging.CRITICAL)
    settings = ConfigBuilder(
        logger,
        subdomains={*NAMES, *(f"{a}.{b}" for a in NAMES for b in NAMES)},
        not_subdomains={"nonexistent"},
        browser_host="localhost",
        alternate_hosts={"alt": "alt.localhost"},
        doc_root=root,
        ports={"http": http, "https": https, "ws": [1], "wss": [1], "h2": https[:1]},
        check_subdomains=False,
        ssl={"type": "none"},
    )
    routes = [("*", "*.py", handlers.python_script_handler), ("GET", "*.asis", handlers.as_is_handler)]
    with settings as config, stash.StashServer():
        server = WebTestHttpd(port=0, doc_root=root, routes=routes, config=config)
        server.start()
        print(server.port, flush=True)
        sys.stdin.read()
    # Threads may still wait for clients. The stash has processes of its own,
    # which have ended by now.
    os._exit(0)


if __name__ == "__main__":
    main()
