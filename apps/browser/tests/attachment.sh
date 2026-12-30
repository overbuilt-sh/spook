#!/bin/sh
# Linux: sh apps/browser/tests/attachment.sh target/release/spook-browser
# Only synthetic file data, a temporary profile and a private display.
set -eu
unset WAYLAND_DISPLAY WAYLAND_SOCKET
xvfb-run -a timeout 55s python3 - "$1" <<'PY'
from email.parser import BytesParser
from email.policy import default
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
import subprocess as sp
import sys
import tempfile
import threading


page = b"""<!doctype html><title>Loading</title>
<form id=order method=post action=/send enctype=multipart/form-data>
  <input type=file id=upload name=attachment required>
  <input type=image id=send name=send style="display:block;width:95vw;height:75vh;padding:0;border:none"
         src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='200' height='100'%3E%3Crect width='200' height='100' fill='blue'/%3E%3C/svg%3E">
  <input type=hidden name=pointer id=point>
</form>
<script>
onload = () => {
    const transfer = new DataTransfer();
    const first = new File(['draft'], 'draft.txt');
    const finalFile = new File([new Uint8Array([0, 1, 10, 13, 255, 0])], 'final.bin',
                               {type: 'application/octet-stream', lastModified: 77});
    const item = transfer.items.add(first);
    upload.files = transfer.files;
    const saved = new FormData(order);
    transfer.items.remove(0);
    if (item.getAsFile() || upload.files.length || !upload.matches(':invalid')) return;
    transfer.items.add(finalFile);
    if (saved.get('attachment') !== first || upload.files[0] !== finalFile ||
        new FormData(order).get('attachment') !== finalFile || !upload.matches(':valid')) return;
    send.onclick = e => { point.value = [Math.round(e.offsetX), Math.round(e.offsetY)].join(',') };
    document.title = 'Attached';
};
</script>"""

requests = []


class Site(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, status, body):
        self.send_response(status)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.reply(200, page) if self.path == "/" else self.reply(404, b"")

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        header = ("Content-Type: " + self.headers["Content-Type"] + "\r\n\r\n").encode()
        parsed = BytesParser(policy=default).parsebytes(header + body)
        entries = [(part.get_param("name", header="Content-Disposition"), part.get_filename(),
                    part.get_content_type(), part.get_payload(decode=True)) for part in parsed.iter_parts()]
        requests.append((self.path, entries))
        self.reply(200, b"<!doctype html><title>Received</title>")


def x(*args):
    return sp.check_output(["xdotool", *args], text=True, timeout=12).strip()


with ThreadingHTTPServer(("127.0.0.1", 0), Site) as server, tempfile.TemporaryDirectory() as profile:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    app = sp.Popen([sys.argv[1], f"http://127.0.0.1:{server.server_port}/"],
                   env={**os.environ, "SPOOK_PROFILE": profile})
    try:
        win = x("search", "--onlyvisible", "--sync", "--name", "^Attached$").splitlines()[0]
        x("windowfocus", "--sync", win)
        print("pass live selection and retained snapshot", flush=True)
        geometry = dict(line.split("=", 1) for line in x("getwindowgeometry", "--shell", win).splitlines())
        x("mousemove", "--window", win, str(int(geometry["WIDTH"]) // 2),
          str(int(geometry["HEIGHT"]) // 2), "click", "1")
        x("search", "--onlyvisible", "--sync", "--name", "^Received$")
        x("key", "ctrl+q")
        assert app.wait(timeout=8) == 0
        assert len(requests) == 1 and requests[0][0] == "/send", requests
        parts = requests[0][1]
        assert [p[0] for p in parts] == ["attachment", "send.x", "send.y", "pointer"], parts
        assert parts[0][1:] == ("final.bin", "application/octet-stream", bytes([0, 1, 10, 13, 255, 0])), parts
        print("pass one ordered multipart request with exact file bytes", flush=True)
        coordinates = [p[3] for p in parts[1:3]]
        assert all(int(n) > 0 for n in coordinates) and b",".join(coordinates) == parts[3][3], parts
        print("pass both submitted coordinates match the click", flush=True)
    finally:
        if app.poll() is None:
            app.terminate()
            app.wait(timeout=6)
        server.shutdown()
PY
