"""Drives Spook and Helium with the same steps."""

import base64
import json
import os
import pathlib
import queue
import subprocess
import tempfile
import threading
import time
import urllib.request

SIZE = (1280, 800)
HELIUM = os.environ.get("HELIUM", "/opt/helium/helium")
SPOOK = os.environ.get("SPOOK", "target/release/examples/visit")

# Helium blocks ads unless told otherwise, and then pages differ for that reason.
PREFERENCES = {
    "extensions": {"settings": {"blockjmkbacgjkknlgpkjjiijinjdanf": {"disable_reasons": [1]}}},
    "helium": {"completed_onboarding": True, "services": {"enabled": False, "user_consented": True}},
}


class Gone(Exception):
    """The browser crashed or no longer answers."""


class Spook:
    name = "spook"

    def __init__(self):
        self.messages, self.failed, self.url = [], [], ""
        self.stderr = tempfile.TemporaryFile("w+")
        self.process = subprocess.Popen(
            [os.path.abspath(SPOOK), *map(str, SIZE)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.stderr, text=True,
        )
        self.answers = queue.Queue()
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.process.stdout:
            self.answers.put(line)
        self.answers.put(None)

    def step(self, *step, limit: float = 60):
        try:
            self.process.stdin.write(json.dumps(step) + "\n")
            self.process.stdin.flush()
            line = self.answers.get(timeout=limit)
        except queue.Empty:
            raise Gone(f"no answer to {step[0]} within {limit:.0f} s") from None
        except OSError:
            line = None
        if line is None:
            self.stderr.seek(0)
            raise Gone("crashed: " + self.stderr.read()[-1500:])
        answer = json.loads(line)
        self.messages += answer["messages"]
        self.failed += answer["failed"]
        self.url = answer["url"] or ""
        if answer["error"]:
            raise RuntimeError(answer["error"])
        return answer["result"]

    def open(self, url):
        self.step("open", url)

    def wait(self, seconds):
        self.step("wait", seconds, limit=seconds + 60)

    def run(self, script):
        return self.step("run", script)

    def click(self, x, y):
        self.step("click", x, y)

    def wheel(self, x, y, by):
        self.step("wheel", x, y, by)

    def type(self, text):
        self.step("type", text)

    def key(self, name):
        self.step("key", name)

    def back(self):
        self.step("back")

    def picture(self, path):
        self.step("picture", str(path))

    def close(self):
        self.process.kill()
        self.process.wait()


class Helium:
    """Over the DevTools protocol, in a window on a virtual screen."""

    name = "helium"

    def __init__(self):
        import websocket

        self.messages, self.failed, self.url = [], [], ""
        self.requests, self.count = {}, 0
        self.profile = tempfile.TemporaryDirectory(prefix="visit-", ignore_cleanup_errors=True)
        profile = pathlib.Path(self.profile.name)
        (profile / "Default").mkdir()
        (profile / "Default/Preferences").write_text(json.dumps(PREFERENCES))
        self.process = subprocess.Popen(
            [HELIUM, f"--user-data-dir={profile}", "--no-first-run", "--no-default-browser-check",
             "--password-store=basic", "--disable-gpu", "--remote-debugging-port=0", "--remote-allow-origins=*",
             "about:blank"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True,
        )
        port = profile / "DevToolsActivePort"
        for _ in range(200):
            if port.exists() and port.read_text().strip():
                break
            time.sleep(0.1)
        address = f"http://127.0.0.1:{port.read_text().split()[0]}/json"
        for _ in range(100):
            pages = [p for p in json.load(urllib.request.urlopen(address)) if p["type"] == "page"]
            if pages:
                break
            time.sleep(0.1)
        self.socket = websocket.create_connection(pages[0]["webSocketDebuggerUrl"], timeout=60)
        for domain in ("Page", "Runtime", "Network", "Log"):
            self.call(f"{domain}.enable")
        self.call("Emulation.setDeviceMetricsOverride", width=SIZE[0], height=SIZE[1], deviceScaleFactor=1, mobile=False)

    def call(self, method, **params):
        self.count += 1
        self.socket.send(json.dumps({"id": self.count, "method": method, "params": params}))
        while True:
            answer = json.loads(self.socket.recv())
            if answer.get("id") == self.count:
                if "error" in answer:
                    raise RuntimeError(answer["error"]["message"])
                return answer["result"]
            self.hear(answer)

    def hear(self, event):
        method, params = event.get("method"), event.get("params", {})
        if method == "Runtime.exceptionThrown":
            details = params["exceptionDetails"]
            text = details.get("exception", {}).get("description") or details["text"]
            self.messages.append(["error", f"Uncaught {text}"])
        elif method == "Runtime.consoleAPICalled":
            text = " ".join(str(a.get("value", a.get("description", ""))) for a in params["args"])
            self.messages.append([params["type"], text])
        elif method == "Network.requestWillBeSent":
            self.requests[params["requestId"]] = (params.get("type", ""), params["request"]["url"])
        elif method == "Network.responseReceived" and params["response"]["status"] >= 400:
            self.failed.append([params["type"].lower(), params["response"]["url"], str(params["response"]["status"])])
        elif method == "Network.loadingFailed" and not params.get("canceled"):
            kind, url = self.requests.get(params["requestId"], ("", ""))
            self.failed.append([kind.lower(), url, params["errorText"]])
        elif method == "Page.javascriptDialogOpening":
            self.count += 1
            self.socket.send(json.dumps({"id": self.count, "method": "Page.handleJavaScriptDialog", "params": {"accept": True}}))

    def open(self, url):
        self.call("Page.navigate", url=url)

    def wait(self, seconds):
        end = time.time() + seconds
        while (left := end - time.time()) > 0:
            self.socket.settimeout(left)
            try:
                self.hear(json.loads(self.socket.recv()))
            except Exception as error:
                if "timed out" not in str(error):
                    raise
        self.socket.settimeout(60)
        self.url = self.run("location.href")

    def run(self, script):
        result = self.call("Runtime.evaluate", expression=script, returnByValue=True)
        if "exceptionDetails" in result:
            raise RuntimeError(result["exceptionDetails"].get("exception", {}).get("description", "error"))
        return result["result"].get("value")

    def click(self, x, y):
        self.call("Input.dispatchMouseEvent", type="mouseMoved", x=x, y=y)
        for kind in ("mousePressed", "mouseReleased"):
            self.call("Input.dispatchMouseEvent", type=kind, x=x, y=y, button="left", clickCount=1)

    def wheel(self, x, y, by):
        self.call("Input.dispatchMouseEvent", type="mouseWheel", x=x, y=y, deltaX=0, deltaY=by)

    def type(self, text):
        for c in text:
            self.call("Input.dispatchKeyEvent", type="keyDown", key=c, text=c)
            self.call("Input.dispatchKeyEvent", type="keyUp", key=c)

    def key(self, name):
        code = {"Escape": 27}.get(name, 0)
        for kind in ("keyDown", "keyUp"):
            self.call("Input.dispatchKeyEvent", type=kind, key=name, code=name, windowsVirtualKeyCode=code)

    def back(self):
        self.run("history.back()")

    def picture(self, path):
        pathlib.Path(path).write_bytes(base64.b64decode(self.call("Page.captureScreenshot")["data"]))

    def close(self):
        try:
            self.call("Browser.close")
            self.process.wait(10)
        except Exception:
            self.process.kill()
            self.process.wait()
        self.profile.cleanup()
