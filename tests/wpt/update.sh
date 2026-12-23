#!/bin/sh
# Saves the results in the log of a full tests/wpt/run.sh as the new baseline.
set -eu
cd "$(dirname "$0")"
sed '1,/^-----passing.txt.gz-----/d' "$1" | base64 -d | gzip -dc > passing.txt
grep '^|' "$1" > summary.md
