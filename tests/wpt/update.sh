#!/bin/sh
# Saves the results in the logs of a full tests/wpt/run.sh, one for each shard,
# as the new baseline.
set -eu
export LC_ALL=C
for log in "$@"; do
    grep -q '^-----passing.txt.gz-----' "$log" || { echo "$log is of a run that did not finish" >&2; exit 1; }
done
here=$(dirname "$0")
for log in "$@"; do
    sed '1,/^-----passing.txt.gz-----/d' "$log" | base64 -d | gzip -dc
done | sort > "$here/passing.txt"
# Adds up the tables.
cat "$@" | grep '^|' | awk -F' *[|] *' '
    $2 == "Area" { head = $0; next }
    $2 == "---" { rule = $0; next }
    {
        if (!($2 in seen)) { seen[$2] = 1; order[++rows] = $2 }
        for (i = 4; i <= 9; i++) sum[$2, i] += $i
        split($10, part, " of ")
        passed[$2] += part[1]; all[$2] += part[2]
    }
    END {
        print head; print rule
        for (r = 1; r <= rows; r++) {
            name = order[r]; total = 0; cells = ""
            for (i = 4; i <= 9; i++) { total += sum[name, i]; cells = cells " " sum[name, i] " |" }
            printf "| %s | %.1f%% |%s %d of %d |\n", name, sum[name, 4] * 100 / total, cells, passed[name], all[name]
        }
    }' > "$here/summary.new"
# The parts can have areas in other orders.
{ head -3 "$here/summary.new"; tail -n +4 "$here/summary.new" | sort; } > "$here/summary.md"
rm "$here/summary.new"
