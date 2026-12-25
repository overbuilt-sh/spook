import json, os, pathlib, struct, subprocess, sys, tempfile, time
browser, out = sys.argv[1], pathlib.Path(sys.argv[2])
PAGE = """<!doctype html><title>Looks</title><style>body{font:18px Helvetica;margin:24px;height:3000px;LOOK}
i{display:inline-block;width:80px;height:80px;margin:4px}b{position:absolute;width:60px;height:60px;border-radius:9px;background:#28f}</style><b id=b></b>
""" + "".join(f'<i style="background:rgb({i*37%256},{i*91%256},{i*53%256})"></i>' for i in range(40)) + "<p>Some words that fill a line. " * 60 + """
<script>let n=0;let k=setInterval(()=>{n++;b.style.left=n*7%600+'px';b.style.top=n*5%230+'px';if(n%30==0)scrollTo(0,n);if(n==120)clearInterval(k)},16)</script>"""
def act(*words):
    r = subprocess.run(["/tmp/act", *map(str, words)], capture_output=True, text=True, timeout=60)
    return (r.stdout + r.stderr).strip()
def picture(path):
    subprocess.run(["sips", "-s", "format", "bmp", str(path), "--out", "/tmp/x.bmp"], capture_output=True)
    d = open("/tmp/x.bmp", "rb").read()
    s, = struct.unpack_from("<I", d, 10); w, h = struct.unpack_from("<ii", d, 18); n = struct.unpack_from("<H", d, 28)[0] // 8
    st = (w * n + 3) // 4 * 4
    rows = [d[s + y * st:][:w * n] for y in range(abs(h))]
    return w, n, rows[::-1] if h > 0 else rows
def windows(pid): return [[float(x) for x in l.split()] for l in act("list", pid).splitlines()]
notes = []
def session(way, theme, scale):
    shots = {}
    with tempfile.TemporaryDirectory() as directory:
        d = pathlib.Path(directory); (d / "profile").mkdir()
        (d / "profile/settings.json").write_text(json.dumps({"knows_risks": True, "appearance": theme}))
        (d / "page.html").write_text(PAGE.replace("LOOK", "background:#fff" if theme == "light" else "background:#112;color:#dde"))
        env = os.environ | {"SPOOK_CARD": "0", "SPOOK_WHOLE": "0" if way == "new" else "1", "SPOOK_PROFILE": str(d / "profile"), "SPOOK_TRACE": str(d / "trace")}
        act("move", 5, 500)
        p = subprocess.Popen([browser, (d / "page.html").as_uri()], env=env); pid = p.pid
        def take(state, is_main=True):
            # A caret may blink, so there are some to choose from. One of the window with its edges, one of the screen.
            time.sleep(1.5); ws = windows(pid); shots[state] = []
            if not ws: notes.append(f"{way} {theme} {scale} {state}: no window"); return
            for i in range(4):
                a, b = out / f"{state}-{theme}-{scale}-{way}-{i}.png", out / "screen.png"
                subprocess.run(["screencapture", "-x", "-o", f"-l{int(ws[0][0])}", str(a)]); subprocess.run(["screencapture", "-x", str(b)])
                if not is_main: one = picture(a); shots[state].append((one, one)); time.sleep(.27); continue
                x, y, w, h = (int(v * scale) for v in ws[0][1:]); sw, n, rows = picture(b)
                part = [r[max(x, 0) * n:(x + w) * n] for r in rows[max(y, 0):y + h]]
                shots[state].append((picture(a), (len(part[0]) // n, n, part))); time.sleep(.27)
                if i: a.unlink()
        try:
            time.sleep(9); act("front", pid); take("first")
            before = windows(pid)[0][0]
            notes.append(act("choose", pid, "New Window")); time.sleep(5)
            ids = [w[0] for w in windows(pid)]; notes.append(f"windows {ids}, first was {before}")
            if len(ids) == 2:
                take("second")
                # The new one comes first in the list, so this is the one behind it.
                real = globals()["windows"]
                globals()["windows"] = lambda pid: [w for w in real(pid) if w[0] == before]
                try: take("behind")
                finally: globals()["windows"] = real
                act("choose", pid, "Close Window"); time.sleep(3); notes.append(f"then {len(windows(pid))}"); take("left")
        finally:
            p.terminate(); p.wait()
        trace = [l.split(" ", 1)[1] for l in (d / "trace").read_text().splitlines() if " surfaces " in l]
        notes.append(f"{way}: {trace}")
        ok = trace and all(t == f"surfaces {'true' if way == 'new' else 'false'}" for t in trace) or way != "new"
        if not ok: notes.append("BAD: the new way was not used")
    return shots, bool(ok)
def differ(a, b, where=None):
    # Where the system draws: the line around a window with its corners, and the three buttons.
    (w, n, x), (v, _, y) = a, b
    if (w, len(x)) != (v, len(y)): return (10**9, 0, f"sizes {w}x{len(x)} {v}x{len(y)}")
    bad = [(c, r) for r in range(len(x)) if x[r] != y[r] for c in range(w) if x[r][c*n:c*n+n] != y[r][c*n:c*n+n]]
    if where:
        k, h = where, len(x)
        edge = lambda c, r: min(c, r, w - 1 - c, h - 1 - r) < k or (min(c, w - 1 - c) < 14 * k and min(r, h - 1 - r) < 14 * k)
        rest = [(c, r) for c, r in bad if not edge(c, r) and not (c < 70 * k and r < 32 * k)]
        text = f"inside {len(rest)}, at the edge and buttons {len(bad) - len(rest)}"
        if bad: text += f" by {max(abs(i - j) for c, r in bad for i, j in zip(x[r][c*n:c*n+n], y[r][c*n:c*n+n]))}"
        return (len(rest), len(bad), text)
    if not bad: return (0, "")
    most = max(abs(i - j) for c, r in bad for i, j in zip(x[r][c*n:c*n+n], y[r][c*n:c*n+n]))
    return (len(bad), f"by {most} at most in {min(c for c,_ in bad)},{min(r for _,r in bad)} to {max(c for c,_ in bad)},{max(r for _,r in bad)}")
print("trusted", act("trusted")); print("modes", act("modes")); bad = 0
def round(scale):
    global bad
    for theme in ("light", "dark"):
        (old, _), (new, ok), (again, _) = session("old", theme, scale), session("new", theme, scale), session("again", theme, scale); bad += not ok
        for state in old:
            for kind, name in ((0, "window"), (1, "screen")):
                k = 1 if state == "moved" else scale
                near = lambda one, two: min((differ(a[kind], b[kind], k) for a in one for b in two), default=(10**9, 0, "nothing to compare"))
                best, control, back = near(old[state], new.get(state, [])), near(old[state], again.get(state, [])), near(again.get(state, []), new.get(state, []))
                w, n, rows = new[state][0][kind] if new.get(state) else (0, 4, [])
                colors = {r[c*n:c*n+n] for r in rows[::3] for c in range(0, w, 3)}
                good = best[0] == 0 and len(colors) > 1; bad += not good
                print(f"{'ok ' if good else 'BAD'} {scale}x {theme:5} {state:8} {name} {w}x{len(rows)} colors {len(colors)} | old-new {best[-1]} | old-old {control[-1]} | new-old {back[-1]}", flush=True)
        # They have to be different states, or nothing was tried.
        seen = {s: new[s][0][0] for s in new if new[s]}
        for a, b in (("first", "second"), ("second", "behind")):
            if a not in seen or b not in seen or differ(seen[a], seen[b])[0] == 0: print(f"BAD {scale}x {theme} {a} looks like {b}"); bad += 1
print(act("plain"), flush=True); time.sleep(5)
round(1)
twice = subprocess.Popen(["/tmp/virtual"], stdout=subprocess.PIPE, text=True)
print("retina", r := twice.stdout.readline().strip(), flush=True)
try:
    if r.startswith("retina"): round(2)
    else: print("BAD there is no screen with two pixels per point"); bad += 1
finally: twice.kill()
print("\n".join("note " + n for n in notes)); print("BAD in all", bad); sys.exit(bool(bad))
