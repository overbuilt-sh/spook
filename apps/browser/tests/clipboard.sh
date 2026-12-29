#!/bin/sh
# On Linux: sh apps/browser/tests/clipboard.sh target/release/spook-browser
# Use a private display without a clipboard manager. Never touch the user's clipboard.
set -eu
unset WAYLAND_DISPLAY WAYLAND_SOCKET
xvfb-run -a timeout 45s sh -seu -- "$1" <<'SH'
work=$(mktemp -d)
app=
trap 'if [ -n "$app" ]; then kill "$app" 2>/dev/null || true; fi; rm -rf "$work"' EXIT
cat > "$work/page.html" <<'HTML'
<!doctype html><title>Loading</title>
<input id="field" value="draft">
<script>
const field = document.querySelector("input");
field.oninput = e => document.title = e.inputType === "historyUndo" ? "Undo" + field.value : field.value || "Empty";
field.onkeydown = e => {
    if (!e.ctrlKey || e.key.toLowerCase() !== "v") return;
    if (e.shiftKey) {
        e.preventDefault();
        document.title = "Cancelled";
    } else if (field.value === "external") {
        // Let another key arrive while the page is handling paste.
        const end = performance.now() + 250;
        while (performance.now() < end) {}
    }
};
requestAnimationFrame(() => { field.focus(); field.select(); document.title = "Ready"; });
</script>
HTML
SPOOK_PROFILE="$work/profile" "$1" "file://$work/page.html" &
app=$!
title() {
    timeout 8s xdotool search --sync --onlyvisible --name "^$1$" windowfocus --sync
}
key() {
    xdotool key --clearmodifiers --delay 80 "$1"
}
copied() {
    timeout 5s sh -c 'until [ "$(xclip -selection clipboard -o 2>/dev/null)" = "$1" ]; do sleep .05; done' sh "$1"
}

title Ready
key ctrl+c
copied draft
key End
key ctrl+v
title draftdraft
key ctrl+a
key ctrl+x
title Empty
copied draftdraft

# The next paste must see a new owner, even if Spook made the previous copy.
printf external | xclip -selection clipboard
key ctrl+v
title external
key ctrl+shift+v
title Cancelled
xdotool key --delay 20 ctrl+v ctrl+z
title Undoexternal
key ctrl+q
wait "$app"
app=
SH
