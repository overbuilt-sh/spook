"""Runs the Python handlers of Web Platform Tests with WPT's own server.

usage: handlers.py <wpt checkout> <port> <second port> <HTTPS port> <second HTTPS port>

The ports are those of the server in front, which passes requests for handlers
on. It also does the encryption, so this has one port for what came over HTTP
and one for HTTPS, for handlers to see the scheme. Prints both, and ends with the
standard input.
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
from wptserve.server import BaseWebTestRequestHandler, WebTestHttpd  # noqa: E402

NAMES = ["www", "www1", "www2", "天気の良い日", "élève"]


# Answers come in several pieces, and each would wait for the last to arrive.
BaseWebTestRequestHandler.disable_nagle_algorithm = True


def main():
    ports = [int(port) for port in sys.argv[2:6]]
    http, https = ports[:2], ports[2:]
    logger = logging.getLogger()
    logger.setLevel(logging.CRITICAL)
    settings = ConfigBuilder(
        logger,
        subdomains={*NAMES, *(f"{a}.{b}" for a in NAMES for b in NAMES)},
        not_subdomains={"nonexistent"},
        browser_host="web-platform.test",
        alternate_hosts={"alt": "not-web-platform.test"},
        doc_root=root,
        ports={"http": http, "https": https, "ws": [1], "wss": [1], "h2": https[:1]},
        check_subdomains=False,
        ssl={"type": "none"},
    )
    routes = [("*", "*.py", handlers.python_script_handler), ("GET", "*.asis", handlers.as_is_handler)]
    with settings as config, stash.StashServer():
        # Left out above, as the settings know of no certificate.
        config.ports.update(https=https, wss=[1])
        servers = [WebTestHttpd(port=0, doc_root=root, routes=routes, config=config) for _ in range(2)]
        servers[1].httpd.scheme = "https"
        for server in servers:
            server.start()
        print(*(server.port for server in servers), flush=True)
        sys.stdin.read()
    # Threads may still wait for clients. The stash has processes of its own,
    # which have ended by now.
    os._exit(0)


if __name__ == "__main__":
    main()
