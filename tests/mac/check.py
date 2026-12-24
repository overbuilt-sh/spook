"""Uses the signed app on a Mac as a person would, with a site of its own.

python3 check.py APP MAIN_APP OUT: what it finds is in OUT, as pictures, logs and
report.md. Fails if anything does not work.
"""
import re
import socketserver
import base64, ctypes, hashlib, http.server, json, os, pathlib, plistlib, random, shutil, signal, statistics
import subprocess, sys, threading, time, traceback, urllib.parse

APP, MAIN, OUT = (pathlib.Path(a).resolve() for a in sys.argv[1:4])
HERE = pathlib.Path(__file__).resolve().parent
ACT = str(OUT / "act")
WORK = pathlib.Path(os.environ["RUNNER_TEMP"]) / "check"
HOME, DOWNLOADS = pathlib.Path.home(), pathlib.Path.home() / "Downloads"
PORT = 8123
SITE = f"http://127.0.0.1:{PORT}"
for folder in (OUT, WORK, DOWNLOADS):
    folder.mkdir(parents=True, exist_ok=True)
BIG = random.Random(1).randbytes(20_000_000)
UPLOAD = random.Random(2).randbytes(3_000_000)
MEDIA = HERE.parent.parent / "crates/media/tests"
CODES = dict(zip("asdfhgzxcvbqweryt123465=97-80]ou[ip", [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30,
    31, 32, 33, 34, 35])) | dict(l=37, j=38, k=40, n=45, m=46) | {",": 43, "/": 44, ".": 47}
CODES |= {"return": 36, "tab": 48, "space": 49, "escape": 53, "left": 123, "right": 124, "down": 125, "up": 126}

# The site.

LOG, LOCK = [], threading.Lock()
DRAWN = "requestAnimationFrame(()=>requestAnimationFrame(()=>fetch('/drawn'+location.search)))"
FULL = "<style>html,body{margin:0;height:100%;font:40px sans-serif}#a{display:block;width:100%;height:100%;background:"


def page(title, body, script=""):
    return f"<!DOCTYPE html><title>{title}</title>{body}<script>{script};{DRAWN}</script>"


HEAVY = "".join(
    f"<div style='display:inline-block;margin:4px;padding:8px;border-radius:9px;box-shadow:0 1px 4px #888;"
    f"background:hsl({n * 7 % 360} 60% 85%)'><b>Card {n}</b><p>Some words about the number {n}.</p></div>"
    for n in range(2000))
PAGES = {
    "/page": page("It works", "<h1>It works</h1><p>A page of the web, in a process of its own."),
    "/type": page("Typing", "<input id=i autofocus style='font:40px serif;width:90%'>",
                  "i.oninput=()=>fetch('/typed?v='+encodeURIComponent(i.value))"),
    "/click": page("Clicking", FULL + "gold}</style><div id=a>Click here</div>", "a.onclick=()=>fetch('/clicked')"),
    "/scroll": page("Scrolling", "<div style='height:9000px;background:linear-gradient(red,blue)'>Scroll</div>",
                    "onscroll=()=>{if(scrollY>100){onscroll=null;fetch('/scrolled')}}"),
    "/login": page("Log in", "<h1>Log in</h1><form method=post action=/login><input name=user autofocus>"
                   "<input name=pass type=password><button>Go</button></form>"),
    "/home": page("Home", "<h1>You are logged in</h1>",
                  "fetch('/seen?c='+encodeURIComponent(document.cookie))"),
    "/whoami": page("Who", "<h1>Who are you here?</h1>"),
    "/store": page("Stores", "<h1>Stores</h1>", """let q=new URLSearchParams(location.search);
        if(q.get('set')){localStorage.a=q.get('set');let r=indexedDB.open('d');
        r.onupgradeneeded=()=>r.result.createObjectStore('s');
        r.onsuccess=()=>{let t=r.result.transaction('s','readwrite');t.objectStore('s').put(q.get('set'),1);
        t.oncomplete=()=>fetch('/stored')}}else{let r=indexedDB.open('d');
        r.onupgradeneeded=()=>r.result.createObjectStore('s');
        r.onsuccess=()=>{let g=r.result.transaction('s').objectStore('s').get(1);
        g.onsuccess=()=>fetch('/kept?l='+localStorage.a+'&i='+g.result)}}"""),
    "/many": page("Many files", FULL + "pink}</style><div id=a>Files without being asked</div>",
                  "for(let n=0;n<15;n++){let l=document.createElement('a');l.download='many-'+n+'.txt';"
                  "l.href=URL.createObjectURL(new Blob(['file '+n]));document.body.append(l);l.click()}"),
    "/upload": page("Upload", "<input type=file id=f hidden>" + FULL +
                    "lightgreen}</style><div id=a>Choose a file</div>",
                    "a.onclick=()=>f.click();f.onchange=async()=>{await fetch('/took?name='+f.files[0].name,"
                    "{method:'POST',body:f.files[0]});a.textContent='Sent '+f.files[0].name}"),
    "/video": page("Video", FULL + "#ddd}video{width:50%}</style><div id=a>Play<br><video id=v src=/flash.webm>"
                   "</video></div>",
                   "a.onclick=()=>v.play().then(()=>fetch('/plays'),e=>fetch('/fails?'+e));"
                   "v.onended=()=>fetch('/ended?t='+v.currentTime+'&m='+v.muted);v.onerror=()=>fetch('/fails?v')"),
    "/heavy": page("Heavy", HEAVY),
    "/form": page("Form", "<input autofocus style='font:30px serif;width:90%'>" + HEAVY),
}


class Site(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def answer(self, body=b"", status=200, kind="text/html; charset=utf-8", **headers):
        body = body.encode() if isinstance(body, str) else body
        self.send_response(status)
        for name, value in ({"Content-Type": kind, "Content-Length": str(len(body)),
                             "Cache-Control": "no-store"} | headers).items():
            self.send_header(name.replace("_", "-"), value)
        self.end_headers()
        self.wfile.write(body)

    def note(self, body=b""):
        entry = dict(at=time.monotonic(), method=self.command, path=self.path, cookie=self.headers["Cookie"],
                     auth=self.headers["Authorization"], size=len(body), sha=hashlib.sha256(body).hexdigest(),
                     text=body[:200].decode("latin-1"))
        with LOCK:
            LOG.append(entry)

    def do_POST(self):
        self.note(self.rfile.read(int(self.headers.get("Content-Length", 0))))
        if self.path == "/login":
            return self.answer(status=303, Location="/home",
                               Set_Cookie="session=abc; HttpOnly; Path=/; Max-Age=99999; SameSite=Lax")
        self.answer("ok")

    def do_GET(self):
        self.note()
        path = self.path.split("?")[0]
        if path == "/auth" and not self.headers["Authorization"]:
            return self.answer("no", 401, WWW_Authenticate='Basic realm="Test site"')
        if path == "/auth":
            return self.answer(PAGES["/page"])
        if path == "/big.bin":
            return self.answer(BIG, kind="application/octet-stream",
                               Content_Disposition='attachment; filename="big.bin"')
        if path == "/flash.webm":
            return self.answer((MEDIA / "flash-vp9-opus.webm").read_bytes(), kind="video/webm")
        if path in PAGES:
            return self.answer(PAGES[path])
        self.answer("ok", 404 if path == "/favicon.ico" else 200, "text/plain")


def mark():
    with LOCK:
        return len(LOG)


def wait_for(path, since=0, seconds=20, test=lambda entry: True):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        with LOCK:
            for entry in LOG[since:]:
                if (entry["path"] == path or entry["path"].startswith(path + "?")) and test(entry):
                    return entry
        time.sleep(0.02)
    return None


# The Mac.

def run(*command, **options):
    done = subprocess.run([str(part) for part in command], capture_output=True, text=True, timeout=60, **options)
    return (done.stdout + done.stderr).strip()


def key(name, held=""):
    run(ACT, "key", CODES[name], held)
    time.sleep(0.15)


def type_text(text):
    for letter in text:
        key(letter)


def paste(text):
    subprocess.run(["pbcopy"], input=text.encode(), check=True)
    key("v", "c")


def until(test, seconds=15):
    end = time.monotonic() + seconds
    while True:
        result = test()
        if result or time.monotonic() > end:
            return result
        time.sleep(0.1)


libc = ctypes.CDLL(None, use_errno=True)
sandbox = ctypes.CDLL("/usr/lib/system/libsystem_sandbox.dylib")
sandbox.sandbox_check.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int]


def is_boxed(pid):
    return sandbox.sandbox_check(pid, None, 0) == 1


def may(pid, what, path=None):
    """Whether the sandbox of a process lets it do something."""
    no_report = 0x40000000
    if path is None:
        return sandbox.sandbox_check(pid, what.encode(), no_report) == 0
    return sandbox.sandbox_check(pid, what.encode(), no_report | 1, ctypes.c_char_p(str(path).encode())) == 0


class Timebase(ctypes.Structure):
    _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]


BASE = Timebase()
libc.mach_timebase_info(ctypes.byref(BASE))


def usage(pid):
    """Its memory in bytes, as Activity Monitor counts it, and its processor time in seconds."""
    buffer = (ctypes.c_uint64 * 64)()
    if libc.proc_pid_rusage(pid, 4, buffer) != 0:
        return 0, 0.0
    return buffer[9], (buffer[2] + buffer[3]) * BASE.numer / BASE.denom / 1e9


def processes():
    rows = [line.split(None, 2) for line in run("ps", "-axo", "pid=,ppid=,args=").splitlines()]
    return [(int(row[0]), int(row[1]), row[2]) for row in rows if len(row) == 3]


class App:
    count = 0

    def __init__(self, path, profile, *arguments, trace=None):
        App.count += 1
        self.path, self.log = path, OUT / f"app-{App.count}.log"
        self.log.touch()
        command = ["open", "-n", "-a", path, "--stderr", self.log, "--stdout", self.log,
                   "--env", f"SPOOK_PROFILE={profile}", *(["--env", f"SPOOK_TRACE={trace}"] if trace else [])]
        self.start = time.monotonic()
        said = run(*command, "--args", *arguments)
        self.pid = until(self.find)
        if not self.pid:
            raise Exception(f"the app did not start: {said}")

    def find(self):
        own = str(self.path / "Contents/MacOS/Spook")
        found = [pid for pid, _, args in processes() if args.startswith(own) and "--pages" not in args]
        return max(found, default=None)

    def pages(self):
        return [pid for pid, parent, args in processes() if parent == self.pid and "--pages" in args]

    def is_alive(self):
        return any(pid == self.pid for pid, _, args in processes() if "Spook" in args)

    def windows(self):
        rows = [line.split("\t") for line in run(ACT, "windows", self.pid).splitlines()]
        return [(int(r[0]), int(r[1]), [float(n) for n in r[2:6]], r[6]) for r in rows if len(r) >= 7]

    def center(self):
        window = next(w for w in self.windows() if w[1] == 0 and w[2][3] > 200)
        x, y, width, height = window[2]
        return x + width / 2, y + height * 0.6

    def mouse(self, what):
        run(ACT, what, *self.center())
        time.sleep(0.3)

    def go(self, path, seconds=20):
        since = mark()
        key("l", "c")
        time.sleep(0.3)
        paste(SITE + path)
        time.sleep(0.2)
        key("return")
        return wait_for("/drawn", since, seconds)

    def menu(self, menu, item):
        return run("osascript", "-e", f'tell application "System Events" to tell (first process whose unix id is '
                   f'{self.pid}) to click menu item "{item}" of menu "{menu}" of menu bar item "{menu}" of menu bar 1')

    def end(self):
        pages = self.pages()
        os.kill(self.pid, signal.SIGTERM)
        until(lambda: not self.is_alive())
        for pid in pages:
            until(lambda: not any(pid == other for other, _, _ in processes()), 5)


# What is tried.

RESULTS, NUMBERS, SHOTS = [], [], [0]


def check(name, is_fine, detail=""):
    RESULTS.append((name, bool(is_fine), str(detail)))
    print("ok    " if is_fine else "FAILED", name, detail, flush=True)
    return is_fine


def picture(name):
    SHOTS[0] += 1
    run("screencapture", "-x", OUT / f"{SHOTS[0]:02}-{name}.png")


STEPS = []


def step(function):
    STEPS.append(function)
    return function


APPS = {}


@step
def opens(profile=WORK / "profile"):
    app = APPS["app"] = App(APP, profile, SITE + "/page?n=1")
    check("the app opens a page and draws it", wait_for("/drawn", 0, 40))
    time.sleep(1)
    picture("first-page")
    pages = app.pages()
    check("the page is in a process of its own", pages, f"browser {app.pid}, pages {pages}")
    check("that process is in the sandbox, the browser is not",
          pages and all(map(is_boxed, pages)) and not is_boxed(app.pid))
    secret = HOME / "secret.txt"
    secret.write_text("a")
    for pid in pages[:1]:
        for what, path in [("file-read-data", secret), ("file-write-data", secret), ("file-write-create", HOME / "x"),
                           ("process-exec", "/bin/ls"), ("network-outbound", None), ("process-fork", None)]:
            check(f"pages may not: {what} {path or ''}", not may(pid, what, path))
    check("(the same questions, about the browser itself)", may(app.pid, "file-read-data", secret))


@step
def follows_the_user():
    app = APPS["app"]
    app.go("/type?")
    time.sleep(0.5)
    since = mark()
    type_text("hello")
    check("letters arrive in a field", wait_for("/typed", since, 10, lambda e: e["path"].endswith("v=hello")))
    app.go("/click?")
    since = mark()
    app.mouse("click")
    check("a click arrives", wait_for("/clicked", since, 10))
    app.go("/scroll?")
    since = mark()
    app.mouse("wheel")
    check("the wheel scrolls", wait_for("/scrolled", since, 10))
    picture("scrolled")


@step
def logs_in():
    app = APPS["app"]
    app.go("/login?")
    time.sleep(0.5)
    since = mark()
    type_text("me")
    key("tab")
    type_text("secret")
    key("return")
    sent = wait_for("/login", since, 10, lambda e: e["method"] == "POST")
    check("a form sends the name and the password", sent and sent["text"] == "user=me&pass=secret",
          sent and sent["text"])
    home = wait_for("/home", since, 10)
    check("the login is there on the next page", home and home["cookie"] == "session=abc", home and home["cookie"])
    seen = wait_for("/seen", since, 10)
    check("scripts do not see its cookie", seen and seen["path"] == "/seen?c=", seen and seen["path"])
    picture("logged-in")


@step
def answers_servers():
    app = APPS["app"]
    key("l", "c")
    since = mark()
    paste(SITE + "/auth?")
    key("return")
    wait_for("/auth", since, 10)
    time.sleep(1.5)
    picture("server-asks")
    type_text("me")
    key("tab")
    type_text("secret")
    key("return")
    got = wait_for("/auth", since, 10, lambda e: e["auth"])
    check("a server that asks gets the name and the password",
          got and got["auth"] == "Basic " + base64.b64encode(b"me:secret").decode(), got and got["auth"])


@step
def keeps_spaces_apart():
    app = APPS["app"]
    before = set(app.pages())
    said = app.menu("Spaces", "New Space…")
    time.sleep(1)
    picture("new-space")
    type_text("work")
    key("return")
    time.sleep(1.5)
    since = mark()
    app.go("/whoami?s=work")
    who = wait_for("/whoami", since, 10)
    check("another space has no login", who and who["cookie"] is None, (who and who["cookie"], said[:200]))
    new = set(app.pages()) - before
    check("it has a process of its own", new and all(map(is_boxed, new)), f"{sorted(before)} and then {sorted(new)}")
    picture("another-space")
    key("left", "co")
    time.sleep(1)
    since = mark()
    app.go("/whoami?s=first")
    who = wait_for("/whoami", since, 10)
    check("the first space still has it", who and who["cookie"] == "session=abc", who and who["cookie"])


@step
def private_windows():
    app = APPS["app"]
    before = set(app.pages())
    key("n", "cs")
    time.sleep(1.5)
    since = mark()
    app.go("/whoami?s=private")
    who = wait_for("/whoami", since, 10)
    check("a private window has no login", who and who["cookie"] is None, who and who["cookie"])
    new = set(app.pages()) - before
    check("it has a process of its own ", new, f"{sorted(before)} and then {sorted(new)}")
    picture("private")
    key("w", "cs")
    check("that ends with the window", until(lambda: not new & set(app.pages()), 10))


@step
def downloads():
    app = APPS["app"]
    for old in DOWNLOADS.glob("*"):
        if old.name.startswith(("big", "many")):
            old.unlink()
    key("l", "c")
    paste(SITE + "/big.bin?")
    key("return")
    file = DOWNLOADS / "big.bin"
    until(lambda: file.exists() and file.stat().st_size == len(BIG), 30)
    check("a download of 20 MB arrives whole", file.exists() and file.read_bytes() == BIG)
    check("macOS knows that it is from the internet", "com.apple.quarantine" in run("xattr", file))
    time.sleep(1)
    picture("downloaded")
    app.go("/many?")
    time.sleep(8)
    count = len(list(DOWNLOADS.glob("many-*.txt")))
    check("a page saves at most 10 files by itself", 0 < count <= 10, f"{count} of 15")


@step
def uploads():
    app = APPS["app"]
    file = WORK / "photo.bin"
    file.write_bytes(UPLOAD)
    app.go("/upload?")
    since, before = mark(), len(app.windows())
    app.mouse("click")
    # The first dialog takes seconds on such a Mac.
    until(lambda: len(app.windows()) > before, 20)
    time.sleep(6)
    picture("file-dialog")
    key("g", "cs")
    time.sleep(5)
    paste(str(file))
    time.sleep(3)
    picture("file-typed")
    key("return")
    time.sleep(3)
    key("return")
    got = wait_for("/took", since, 15)
    check("a file that the user chooses arrives whole",
          got and got["sha"] == hashlib.sha256(UPLOAD).hexdigest(), got and (got["path"], got["size"]))
    picture("uploaded")
    if not got:
        key("escape")
        key("escape")


@step
def prints():
    app = APPS["app"]
    app.go("/page?print")
    before = {w[0] for w in app.windows()}
    key("p", "c")
    dialog = until(lambda: {w[0] for w in app.windows()} - before, 15)
    time.sleep(3)
    check("the dialog for printing opens", dialog, app.windows())
    picture("print")
    key("escape")
    time.sleep(1.5)
    papers = lambda: [file for file in (HOME / "Documents").glob("*.pdf") if file.stat().st_size]
    for file in papers():
        file.unlink()
    app.menu("File", "Save as PDF…")
    time.sleep(8)
    picture("save-pdf")
    # Under the name that is there already.
    key("return")
    until(papers, 20)
    time.sleep(1)
    saved = papers()
    check("a page is saved as PDF", saved and saved[0].read_bytes()[:5] == b"%PDF-", saved)
    if saved:
        shutil.copy(saved[0], OUT / "saved.pdf")
    else:
        key("escape")
        key("escape")


@step
def plays():
    app = APPS["app"]
    app.go("/video?")
    since = mark()
    app.mouse("click")
    check("a video with sound starts", wait_for("/plays", since, 10))
    picture("video")
    ended = wait_for("/ended", since, 40)
    check("it plays to its end", ended, ended and ended["path"])
    NUMBERS.append("Sound devices: " + " ".join(run("system_profiler", "SPAudioDataType").split())[:400])


@step
def files():
    app = APPS["app"]
    file = WORK / "own.html"
    file.write_text(f"<!DOCTYPE html><title>Own</title><h1>A file</h1><img src='{SITE}/drawn?file'>")
    before, since = set(app.pages()), mark()
    run("open", "-a", APP, file)
    check("a file opens that the system hands over",
          wait_for("/drawn", since, 15, lambda e: e["path"] == "/drawn?file"))
    time.sleep(1)
    new = set(app.pages()) - before
    check("files have a process apart from the web", new and all(map(is_boxed, new)), sorted(new))
    picture("file")
    check("the web opens in that tab afterwards", app.go("/page?after-file"))
    check("the process for files ends then", until(lambda: not new & set(app.pages()), 10))


@step
def survives():
    app = APPS["app"]
    app.go("/page?before-crash")
    killed = app.pages()
    for pid in killed:
        os.kill(pid, signal.SIGKILL)
    time.sleep(3)
    check("the browser goes on when the process of a page is killed", app.is_alive(), killed)
    picture("crashed")
    again = app.pages()
    time.sleep(3)
    check("nothing starts again and again", app.pages() == again, again)
    since = mark()
    key("r", "c")
    check("the page comes back when it is loaded again", wait_for("/drawn", since, 15))
    check("in a new process in the sandbox",
          app.pages() and not set(app.pages()) & set(killed) and all(map(is_boxed, app.pages())), app.pages())
    picture("loaded-again")


@step
def quits():
    app = APPS["app"]
    since = mark()
    app.go("/store?set=x7")
    check("a page stores something", wait_for("/stored", since, 10))
    pages = app.pages()
    key("q", "c")
    check("the app quits", until(lambda: not app.is_alive(), 15))
    check("no process is left", until(lambda: not {p for p, _, _ in processes()} & set(pages), 5))
    app = APPS["app"] = App(APP, WORK / "profile", SITE + "/whoami?s=again")
    since_start = wait_for("/whoami", since, 30, lambda e: "again" in e["path"])
    check("the login is still there after a new start", since_start and since_start["cookie"] == "session=abc")
    since = mark()
    app.go("/store?")
    kept = wait_for("/kept", since, 10)
    check("so is what the page stored last", kept and kept["path"] == "/kept?l=x7&i=x7", kept and kept["path"])
    key("q", "c")
    if not until(lambda: not app.is_alive(), 15):
        app.end()


@step
def has_a_switch():
    since = mark()
    app = APPS["app"] = App(APP, WORK / "switch", "--no-sandbox", SITE + "/page?switch")
    check("with --no-sandbox, pages show as well", wait_for("/drawn", since, 30))
    check("and are not in the sandbox", app.pages() and not any(map(is_boxed, app.pages())))
    app.end()


@step
def compares():
    apps = {"main": MAIN, "this": APP}
    times = {name: [] for name in apps}
    for turn in range(9):
        for name, path in list(apps.items())[:: 1 if turn % 2 else -1]:
            since = mark()
            app = App(path, WORK / f"start-{name}", SITE + f"/page?start={turn}")
            drawn = wait_for("/drawn", since, 40, lambda e: e["path"].endswith(f"start={turn}"))
            if drawn and turn:
                times[name].append((drawn["at"] - app.start) * 1000)
            app.end()
            time.sleep(0.5)
    for name, all_of in times.items():
        if all_of:
            NUMBERS.append(f"Start until the first page is drawn, {name}: median {statistics.median(all_of):.0f} ms, "
                           f"{min(all_of):.0f} to {max(all_of):.0f}, {len(all_of)} starts")
    check("both start each time", all(len(all_of) == 8 for all_of in times.values()))
    memory = {}
    for round_ in range(3):
        for count in (1, 10):
            for name, path in list(apps.items())[:: 1 if round_ % 2 else -1]:
                since = mark()
                app = App(path, WORK / f"memory-{name}-{count}-{round_}", *[f"{SITE}/heavy?{n}" for n in range(count)])
                wait_for("/drawn", since, 40)
                time.sleep(15)
                own = [app.pid, *app.pages()]
                before = [usage(pid) for pid in own]
                time.sleep(10)
                after = [usage(pid) for pid in own]
                busy = sum(b[1] - a[1] for a, b in zip(before, after)) / 10 * 100
                memory.setdefault((count, name), []).append(([size / 1e6 for size, _ in after], busy))
                if round_ == 0:
                    picture(f"{count}-tabs-{name}")
                app.end()
    for (count, name), all_of in sorted(memory.items()):
        parts, busy = sorted(all_of, key=lambda one: sum(one[0]))[len(all_of) // 2]
        totals = ", ".join(f"{sum(one):.0f}" for one, _ in all_of)
        NUMBERS.append(f"Memory with {count} tab(s) of 2000 cards, {name}: median {sum(parts):.0f} MB "
                       f"({' + '.join(f'{part:.0f}' for part in parts)}; all: {totals}), at rest {busy:.1f} % of a core")


def traced(path):
    """The lines of a SPOOK_TRACE log: when, what, and the rest."""
    # The last line may not be whole yet, and two processes write here.
    text = path.read_text(errors="replace").rpartition("\n")[0] if path.exists() else ""
    rows = [line.split() for line in text.splitlines()]
    rows = [row for row in rows if len(row) > 2 and re.fullmatch(r"\d{10}\.\d+", row[0])]
    return [(float(row[0]), row[1], row[2:]) for row in rows if len(row) > 2]


def spread(values, unit="ms"):
    values = sorted(values)
    if not values:
        return "nothing measured"
    at = lambda part: values[min(len(values) - 1, int(len(values) * part))]
    return f"median {at(0.5):.1f}, 95% {at(0.95):.1f}, most {values[-1]:.1f} {unit}, {len(values)} times"


@step
def feels():
    """How long input takes to the window. In the sandbox, pages cannot write the log, so it is off here;
    messages and frames go the same way."""
    found = {}
    for round_ in range(4):
        for name, path in list({"main": MAIN, "this": APP}.items())[:: 1 if round_ % 2 else -1]:
            log = OUT / f"trace-{name}-{round_}.txt"
            since = mark()
            app = App(path, WORK / f"feel-{name}-{round_}", "--no-sandbox", SITE + "/page?feel", trace=log)
            wait_for("/drawn", since, 40)
            time.sleep(1)
            for what in ("scroll", "heavy"):
                app.go(f"/{what}?")
                time.sleep(2)
                start = time.time()
                run(ACT, "wheel", *app.center(), 240)
                time.sleep(0.5)
                rows = [row for row in traced(log) if start <= row[0]]
                shown = [float(rest[0]) for _, kind, rest in rows if kind == "shown" and rest[1] in ("wheel", "ahead")]
                draws = [at for at, kind, _ in rows if kind == "draw"]
                drew = [float(rest[0]) for _, kind, rest in rows if kind == "draw"]
                one = found.setdefault((what, name), dict(shown=[], drew=[], gaps=[], rates=[]))
                one["shown"] += shown
                one["drew"] += drew
                one["gaps"] += [(b - a) * 1000 for a, b in zip(draws, draws[1:])]
                if len(draws) > 1:
                    one["rates"].append((len(draws) - 1) / (draws[-1] - draws[0]))
            for what in ("type", "form"):
                app.go(f"/{what}?")
                time.sleep(1)
                start = time.time()
                for letter in "the quick brown dog has a cat and a bird".replace(" ", ""):
                    run(ACT, "key", CODES[letter])
                time.sleep(0.5)
                keys = [float(rest[0]) for at, kind, rest in traced(log)
                        if at >= start and kind == "shown" and rest[1] == "key"]
                found.setdefault((what, name), dict(shown=[]))["shown"] += keys
            app.end()
    titles = dict(scroll="Wheel, a light page", heavy="Wheel, 2000 cards", type="Letters, a small page",
                  form="Letters, 2000 cards")
    for (what, name), one in sorted(found.items()):
        NUMBERS.append(f"{titles[what]}, {name}: input to window {spread(one['shown'])}")
        if one.get("drew"):
            NUMBERS.append(f"{titles[what]}, {name}: {statistics.median(one['rates']):.0f} frames a second, "
                           f"between frames {spread(one['gaps'])}; to draw one {spread(one['drew'])}")
    check("input was measured in both", all(one["shown"] for one in found.values()),
          {key: len(one["shown"]) for key, one in found.items()})


class Server(http.server.ThreadingHTTPServer):
    def server_bind(self):
        # Without asking for the name of this Mac, about which macOS asks the user.
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


def main():
    print(run("swiftc", "-O", HERE / "act.swift", "-o", ACT))
    server = Server(("127.0.0.1", PORT), Site)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    reports = HOME / "Library/Logs/DiagnosticReports"
    old = set(reports.glob("*")) if reports.exists() else set()
    signed = run("codesign", "-dv", "--entitlements", "-", APP)
    check("the app is signed for the hardened runtime", "runtime" in signed, signed.replace("\n", "; ")[:300])
    only = os.environ.get("STEPS", "").split()
    for function in STEPS:
        if only and function.__name__ not in only:
            continue
        print("==", function.__name__, flush=True)
        try:
            function()
        except Exception:
            check(f"{function.__name__} runs through", False, traceback.format_exc()[-600:])
            picture(f"{function.__name__}-stopped")
    crashed = [p for p in reports.glob("*") if p not in old and "pook" in p.name] if reports.exists() else []
    for report in crashed:
        shutil.copy(report, OUT)
    check("macOS wrote no crash reports", not crashed, [p.name for p in crashed])
    said = [f"{log.name}: {line}" for log in sorted(OUT.glob("app-*.log")) for line in log.read_text().splitlines()]
    broken = [line for line in said if "pages were ended" in line or "panicked" in line]
    check("no process of pages broke a rule", not broken, broken[:5])
    lines = ["# The app on GitHub's Mac", "", run("sw_vers").replace("\n", ", "), run("csrutil", "status"), "",
             *(f"- {'ok' if fine else '**FAILED**'}: {name}" + (f" ({detail[:300]})" if detail and not fine else "")
               for name, fine, detail in RESULTS), "", "## Numbers", "", *(f"- {n}" for n in NUMBERS),
             "", "## What the app said", "", *(f"    {line}" for line in said[:80])]
    (OUT / "report.md").write_text("\n".join(lines) + "\n")
    (OUT / "details.json").write_text(json.dumps([RESULTS, NUMBERS, LOG], indent=1))
    os.remove(ACT)
    print("\n".join(lines))
    sys.exit(not all(fine for _, fine, _ in RESULTS))


main()
