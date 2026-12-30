#!/bin/sh
# Linux: sh apps/browser/tests/form-session.sh target/release/spook-browser
# Only send keystrokes to a disposable display. No external account or network.
set -eu
unset WAYLAND_DISPLAY WAYLAND_SOCKET
xvfb-run -a timeout 60s python3 - "$1" <<'PY'
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
import subprocess as sp
import sys
import tempfile
import threading
from urllib.parse import parse_qsl


login = b"""<!doctype html><title>Loading</title>
<style>button:default { opacity: 0.6 }</style>
<button id=enter form=login name=action value=login disabled>Sign in</button>
<form id=login method=post action=/login>
  <input name=user id=user type=email required><input name=pin type=password id=pin required>
  <button name=action value=other>Other action</button>
</form>
<script>
const userField = document.getElementById('user');
const pinField = document.getElementById('pin');
const button = document.getElementById('enter');
let clicks = 0;
button.onclick = event => {
    if (++clicks === 1) {
        event.preventDefault();
        document.title = 'Canceled';
    }
};
pinField.onkeyup = event => {
    if (event.key === 'Enter' && button.disabled && clicks === 0) {
        button.disabled = false;
        document.title = 'Enabled';
    }
};
pinField.onfocus = () => document.title = 'Pin';
onload = () => {
    userField.focus();
    document.title = getComputedStyle(button).opacity === '0.6' ? 'Ready' : 'NoDefaultStyle';
};
</script>"""

checkout = b"""<!doctype html><title>Loading</title>
<style>input:user-invalid + small { opacity: 0.8 }</style>
<form method=post action=/confirm>
  <input type=checkbox id=mail name=mail>
  <input name=city id=city required><small id=notice>Required</small>
  <input name=delivery id=delivery type=date value=2026-12-29 required>
  <input id=adjustment name=adjustment type=hidden step=0.01 required>
  <input name=shipping value=unavailable type=radio disabled checked>
  <input name=shipping value=standard type=radio id=standard>
  <input name=shipping value=express type=radio id=express>
  <select name=country id=country required>
    <option disabled selected value="">Destination</option>
    <optgroup hidden label="Previous"><option value=old>France</option></optgroup>
    <option hidden value=other>Other</option>
    <option value=fi>Finland</option><option value=fr label=France>FR</option>
  </select>
</form>
<script>
const mailField = document.getElementById('mail');
const cityField = document.getElementById('city');
const dateField = document.getElementById('delivery');
const amount = document.getElementById('adjustment');
const note = document.getElementById('notice');
// A fast redirect can deliver the release of the sign-in key here.
let enteredHere = false;
mailField.onkeydown = e => {
    if (e.key === 'Enter') enteredHere = true;
};
mailField.onkeyup = e => {
    if (enteredHere && e.key === 'Enter' && document.activeElement === mailField &&
        !cityField.matches(':user-invalid')) document.title = 'NoSubmit';
    if (e.key === ' ' && !mailField.checked && !mailField.matches(':active')) {
        document.title = 'MailSkipped';
    }
    enteredHere = false;
};
mailField.onclick = () => document.title = 'MailClicked';
cityField.onfocus = () => document.title = 'City';
cityField.oninvalid = () => {
    if (getComputedStyle(note).opacity === '0.8') document.title = 'Required';
};
cityField.oninput = () => {
    if (cityField.matches(':user-valid') && getComputedStyle(note).opacity === '1') {
        // The initial form exercises Enter without a submitter. Once a city
        // is provided, a date can submit using the new default button.
        if (!cityField.form.querySelector('button')) {
            amount.type = 'number';
            const confirmOrder = document.createElement('button');
            confirmOrder.textContent = 'Confirm order';
            cityField.form.append(confirmOrder);
        }
        document.title = 'Corrected';
    }
};
dateField.onfocus = () => document.title = 'Delivery';
dateField.oninvalid = () => {
    if (!dateField.value && dateField.validity.badInput) document.title = 'InvalidDate';
};
dateField.oninput = () => {
    if (dateField.matches(':user-valid') && dateField.value === '2028-02-29') document.title = 'LeapDay';
};
amount.onfocus = () => document.title = 'Adjustment';
amount.oninvalid = () => {
    if (amount.validity.badInput && amount.value === '') document.title = 'InvalidAmount';
};
amount.oninput = () => {
    if (amount.value === '-12.50' && amount.valueAsNumber === -12.5 && amount.validity.valid)
        document.title = 'AmountCorrect';
    if (amount.value === '-12.49') document.title = 'Raised';
    if (amount.value === '-12.51') document.title = 'Lowered';
};
document.getElementById('standard').onfocus = () => document.title = 'Shipping';
document.getElementById('express').onchange = event => {
    if (event.target.checked && event.target === document.activeElement) document.title = 'Express';
};
const countryField = document.getElementById('country');
let selected = '';
countryField.onfocus = () => document.title = 'Country';
countryField.oninput = () => selected += 'i';
countryField.onchange = () => {
    selected += 'c';
    if (selected === 'ic' && countryField.value === 'fi') document.title = 'Finland';
    if (selected === 'icic' && countryField.value === 'fr') document.title = 'France';
};
countryField.form.onsubmit = event => {
    if (selected !== 'icic') {
        event.preventDefault();
        document.title = 'UnexpectedChoiceEvents';
    }
};
onload = () => {
    mailField.focus();
    if (!document.cookie.includes('orderSession')) document.title = 'SignedIn';
};
</script>"""

posts = []


class Site(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, status, body=b"", headers=()):
        self.send_response(status)
        for name, value in headers:
            self.send_header(name, value)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def signed_in(self):
        return self.headers.get("Cookie") == "orderSession=fixture"

    def do_GET(self):
        if self.path == "/":
            self.reply(200, login)
        elif self.path == "/checkout" and self.signed_in():
            self.reply(200, checkout)
        else:
            self.reply(404)

    def do_POST(self):
        posts.append(self.path)
        body = parse_qsl(self.rfile.read(int(self.headers["Content-Length"])).decode(),
                         keep_blank_values=True)
        if self.path == "/login" and body == [
                ("action", "login"), ("user", "demo@example.org"), ("pin", "1234")]:
            self.reply(303, headers=[("Location", "/checkout"),
                                     ("Set-Cookie", "orderSession=fixture; HttpOnly; Path=/")])
        elif self.path == "/confirm" and self.signed_in() and body == [
                ("city", "paris"), ("delivery", "2028-02-29"), ("adjustment", "-12.51"),
                ("shipping", "express"), ("country", "fr")]:
            self.reply(200, b"<!doctype html><title>Confirmed</title>")
        else:
            self.reply(400, b"<!doctype html><title>Unexpected</title>")


def x(*args):
    return sp.check_output(["xdotool", *args], text=True, timeout=8).strip()


def expect(title):
    try:
        x("search", "--sync", "--onlyvisible", "--name", "^" + title + "$", "windowfocus", "--sync")
    except sp.TimeoutExpired:
        windows = sp.run(["xdotool", "search", "--onlyvisible", "--name", ".+",
                          "getwindowname", "%@"], capture_output=True, text=True, timeout=3)
        raise AssertionError((title, windows.stdout.strip(), posts)) from None
    print("pass", title, flush=True)


with ThreadingHTTPServer(("127.0.0.1", 0), Site) as site, tempfile.TemporaryDirectory() as profile:
    threading.Thread(target=site.serve_forever, daemon=True).start()
    app = sp.Popen([sys.argv[1], f"http://127.0.0.1:{site.server_port}/"],
                   env={**os.environ, "SPOOK_PROFILE": profile})
    try:
        expect("Ready")
        x("type", "--delay", "40", "  demo@example.org  ")
        x("key", "Tab")
        expect("Pin")
        x("type", "--delay", "40", "1234")
        for key, title in [("Return", "Enabled"), ("Return", "Canceled"), ("Return", "SignedIn"),
                           ("Return", "NoSubmit")]:
            x("key", "--delay", "70", key)
            expect(title)
        x("keydown", "space")
        try:
            x("key", "Tab")
            expect("City")
            x("key", "shift+Tab")
        finally:
            x("keyup", "space")
        expect("MailSkipped")
        for key, title in [("Tab", "City"), ("Return", "Required")]:
            x("key", "--delay", "70", key)
            expect(title)
        assert posts == ["/login"], posts
        x("type", "--delay", "40", "paris")
        expect("Corrected")
        x("key", "Tab")
        expect("Delivery")
        x("type", "--delay", "40", "02")
        x("key", "Return")
        expect("InvalidDate")
        assert posts == ["/login"], posts
        x("key", "End")
        x("type", "--delay", "40", "2028")
        expect("LeapDay")
        x("key", "Tab")
        expect("Adjustment")
        x("type", "--delay", "40", "--", "-12.50")
        expect("AmountCorrect")
        x("key", "e", "Return")
        expect("InvalidAmount")
        assert posts == ["/login"], posts
        x("key", "BackSpace")
        expect("AmountCorrect")
        x("key", "Up")
        expect("Raised")
        x("key", "Down", "Down")
        expect("Lowered")
        x("key", "Tab")
        expect("Shipping")
        x("key", "Right")
        expect("Express")
        x("key", "Tab")
        expect("Country")
        x("key", "Down")
        expect("Finland")
        x("type", "--delay", "40", "fr")
        expect("France")
        x("key", "Tab")
        x("key", "Return")
        expect("Confirmed")
        x("key", "ctrl+q")
        assert app.wait(timeout=8) == 0
        assert posts == ["/login", "/confirm"], posts
    finally:
        if app.poll() is None:
            app.terminate()
            app.wait(timeout=6)
        site.shutdown()
PY
