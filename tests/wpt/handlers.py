"""Runs the Python handlers of Web Platform Tests with WPT's own server.

usage: handlers.py <wpt checkout> <port> <second port> <HTTPS port> <second HTTPS port> <HTTP/2 port>
    <certificate with key>

The ports are those of the server in front, which passes requests for handlers
on. It also does the encryption, so this has one port for what came over HTTP
and one for HTTPS, for handlers to see the scheme. Those of WebSockets have
servers of their own, which clients reach directly: one for ws and one for wss.
Prints all four own ports, and ends with the standard input.
"""

import logging
import os
import sys
import threading

root = os.path.abspath(sys.argv[1])
sys.path.insert(0, os.path.join(root, "tools"))
sys.path.insert(1, root)
import localpaths  # noqa: E402,F401

from pywebsocket3 import standalone  # noqa: E402
from wptserve import handlers, stash  # noqa: E402
from wptserve.config import ConfigBuilder  # noqa: E402
from wptserve.server import BaseWebTestRequestHandler, WebTestHttpd  # noqa: E402

NAMES = ["www", "www1", "www2", "天気の良い日", "élève"]


# Answers come in several pieces, and each would wait for the last to arrive.
BaseWebTestRequestHandler.disable_nagle_algorithm = True


def serve_sockets(certificate=None):
    """Starts a server for websockets/handlers, and returns its port."""
    arguments = ["-p", "0", "-d", root, "-w", os.path.join(root, "websockets", "handlers")]
    if certificate:
        arguments += ["--tls", "--private-key", certificate, "--certificate", certificate]
    # With a name, there would be one socket for IPv4 and one for IPv6, each with
    # a port of its own.
    options, _ = standalone._parse_args_and_config(["-H", "127.0.0.1", *arguments])
    options.cgi_directories = []
    options.is_executable_method = None
    server = standalone.WebSocketServer(options)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server._sockets[0][0].getsockname()[1]


def main():
    ports = [int(port) for port in sys.argv[2:7]]
    http, https, http2 = ports[:2], ports[2:4], ports[4:]
    logger = logging.getLogger()
    logger.setLevel(logging.CRITICAL)
    settings = ConfigBuilder(
        logger,
        subdomains={*NAMES, *(f"{a}.{b}" for a in NAMES for b in NAMES)},
        not_subdomains={"nonexistent"},
        browser_host="web-platform.test",
        alternate_hosts={"alt": "not-web-platform.test"},
        doc_root=root,
        ports={"http": http, "https": https, "ws": [1], "wss": [1], "h2": http2},
        check_subdomains=False,
        ssl={"type": "none"},
    )
    routes = [("*", "*.py", handlers.python_script_handler), ("GET", "*.asis", handlers.as_is_handler)]
    with settings as config, stash.StashServer():
        # Some handlers of sockets want the stash as soon as they are loaded.
        sockets = [serve_sockets(), serve_sockets(sys.argv[7])]
        # Left out above, as the settings know of no certificate.
        config.ports.update(https=https, ws=sockets[:1], wss=sockets[1:])
        servers = [WebTestHttpd(port=0, doc_root=root, routes=routes, config=config) for _ in range(2)]
        servers[1].httpd.scheme = "https"
        for server in servers:
            server.start()
        print(*(server.port for server in servers), *sockets, flush=True)
        sys.stdin.read()
    # Threads may still wait for clients. The stash has processes of its own,
    # which have ended by now.
    os._exit(0)


if __name__ == "__main__":
    main()
