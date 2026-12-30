#!/bin/sh
# On Linux: sh apps/browser/tests/focus-keys.sh target/release/spook-browser
# Set up the held keys on a disposable display, never on the user's desktop.
set -eu
unset WAYLAND_DISPLAY WAYLAND_SOCKET
xvfb-run -a timeout 40s sh -seu -- "$1" <<'SH'
work=$(mktemp -d)
app=
other=
trap 'if [ -n "$app" ]; then kill "$app" 2>/dev/null || true; fi; if [ -n "$other" ]; then kill "$other" 2>/dev/null || true; fi; rm -rf "$work"' EXIT
cat > "$work/page.html" <<'HTML'
<!doctype html><title>Loading</title>
<input id="draft" value="draft">
<iframe srcdoc="<input id=city><input id=zip>"></iframe>
<button id="send">Send</button>
<script>
const field = document.getElementById("draft");
const frame = document.querySelector("iframe");
const send = document.getElementById("send");
let sequence = 0, presses = 0, releases = 0, clicks = 0, spaces = 0;
send.onclick = () => clicks++;
function key(event) {
    if (event.key === "F8") {
        if (event.type === "keyup") {
            const current = document.activeElement === frame ? frame.contentDocument : document;
            document.title = [++sequence, current.activeElement.id, field.value, field.selectionStart,
                field.selectionEnd, presses, releases, clicks, spaces, +send.matches(":active")].join("-");
        }
    } else if (event.key === "Tab") {
        if (event.type === "keydown") presses++;
        else releases++;
    } else if (event.key === " " && event.type === "keyup") {
        spaces++;
    }
}
onload = () => {
    for (const doc of [document, frame.contentDocument]) {
        doc.addEventListener("keydown", key);
        doc.addEventListener("keyup", key);
    }
    field.focus();
    field.select();
    document.title = "Ready";
};
</script>
HTML
xmessage -title Other -buttons OK Other &
other=$!
away=$(xdotool search --sync --onlyvisible --name '^Other$')
SPOOK_PROFILE="$work/profile" "$1" "file://$work/page.html" &
app=$!
window=$(xdotool search --sync --onlyvisible --name '^Ready$')
held() {
    # A key depressed in another window must not act as a new press here.
    xdotool windowfocus --sync "$away" keydown "$1" windowfocus --sync "$window" sleep .15 keyup "$1"
}
check() {
    xdotool key F8
    if ! timeout 4s xdotool search --sync --onlyvisible --name "^$1$" >/dev/null; then
        echo "expected $1, saw $(xdotool getwindowname "$window")" >&2
        exit 1
    fi
}
held x
check 1-draft-draft-0-5-0-0-0-0-0
held Tab
check 2-draft-draft-0-5-0-1-0-0-0
xdotool key --delay 60 Tab
check 3-city-draft-0-5-1-2-0-0-0
xdotool key --delay 60 Tab Tab
check 4-send-draft-0-5-3-4-0-0-0
held Return
check 5-send-draft-0-5-3-4-0-0-0
# Leaving while a button is pressed must cancel it, without sending keyup
# or clicking. The real release goes to the other window.
xdotool keydown space sleep .09 windowfocus --sync "$away" sleep .12 keyup space windowfocus --sync "$window"
check 6-send-draft-0-5-3-4-0-0-0
xdotool key --delay 60 space
check 7-send-draft-0-5-3-4-1-1-0
xdotool key --delay 60 Return shift+Tab
check 8-zip-draft-0-5-4-5-2-1-0
xdotool key ctrl+q
wait "$app"
app=
SH
