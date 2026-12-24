#!/bin/bash
# sync.sh MACHINE DIR : brings DIR on a sandbox to the state of the git worktree you are in.
# The commit goes through GitHub (branch work/<worktree>), uncommitted and new files as a small compressed diff.
# DIR is cloned once by the sandbox itself and kept, with its target directory; only files that differ are written.
# MACHINE: bx_... (boat) or the name of an instabox. PRIVATE=1: nothing goes to GitHub, all as a diff against main.
set -euo pipefail
M=$1 D=$2 URL=https://github.com/overbuilt-sh/spook.git MAX=${MAX:-1000000}
cd "$(git rev-parse --show-toplevel)"; name=$(basename "$PWD"); W=$(mktemp -d); trap 'rm -rf "$W"' EXIT
C=$(git rev-parse HEAD)
if [ -z "$(git for-each-ref --contains "$C" --count=1 refs/remotes/origin)" ]; then
  if [ -n "${PRIVATE:-}" ]; then C=$(git merge-base HEAD origin/main)
  else SPOOK_LAND=1 git push -q --force origin "$C:refs/heads/work/$name"; fi
fi
cp "$(git rev-parse --git-path index)" "$W/index"; export GIT_INDEX_FILE=$W/index
git add -A; git diff --cached --binary "$C" | gzip -9 > "$W/diff.gz"; unset GIT_INDEX_FILE
n=$(wc -c < "$W/diff.gz" | tr -d ' ')
[ "$n" -le "$MAX" ] || { echo "sync: the diff has $n bytes, more than $MAX: commit first, or keep big files out"; exit 1; }
R="set -e; D='$D'; C=$C; case \$D in /*) ;; *) D=\$HOME/\$D;; esac; mkdir -p \"\$D\"; cd \"\$D\"; cat > /tmp/sync.\$\$.gz
new=; [ -e .git ] || { git init -q; git remote add origin $URL; new=1; }
if ! git cat-file -e \$C^{commit} 2>/dev/null; then
  if [ -n \"\$new\" ] || [ \"\$(git rev-parse --is-shallow-repository)\" = true ]; then git fetch -q --depth 1 $URL \$C; else git fetch -q $URL \$C; fi; fi
[ -z \"\$new\" ] || { git update-ref --no-deref HEAD \$C; git read-tree \$C; git update-index -q --refresh > /dev/null || true; }
export GIT_INDEX_FILE=\$(git rev-parse --absolute-git-dir)/sync-index; git read-tree \$C
[ -z \"\$(gzip -dc /tmp/sync.\$\$.gz | head -c 1 | tr -d '\\0')\" ] || gzip -dc /tmp/sync.\$\$.gz | git apply --cached --whitespace=nowarn -
t=\$(git write-tree); rm -f \"\$GIT_INDEX_FILE\" /tmp/sync.\$\$.gz; unset GIT_INDEX_FILE
export GIT_AUTHOR_NAME=sync GIT_AUTHOR_EMAIL=sync@localhost GIT_COMMITTER_NAME=sync GIT_COMMITTER_EMAIL=sync@localhost
if [ \$t = \$(git rev-parse \$C^{tree}) ]; then N=\$C; else N=\$(git commit-tree \$t -p \$C -m 'Uncommitted work'); fi
git checkout -q -f --detach \$N; git clean -fdq crates apps; echo \"SYNCED \$(git rev-parse --short HEAD) on \$(git rev-parse --short \$C) tree \$t\""
want=$(GIT_INDEX_FILE=$W/index git write-tree)
case $M in
  bx_*) out=$(BOAT_NO_UPDATE=1 boat ssh "$M" "$R" < "$W/diff.gz" 2>&1) || { echo "$out" | tail -5; exit 1; } ;;
  *) out=$(instabox exec --timeout 300 --stdin "$M" -- "$R" < "$W/diff.gz" 2>&1) || { echo "$out" | tail -5; exit 1; } ;;
esac
echo "$out" | grep -q "tree $want" || { echo "$out" | tail -5; echo "sync: the sandbox has another state"; exit 1; }
echo "$(echo "$out" | grep SYNCED) ($n bytes sent)"
