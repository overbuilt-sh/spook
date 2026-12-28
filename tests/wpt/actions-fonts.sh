#!/bin/bash
# Spook scans directories directly, bypassing Fontconfig. Give just the WPT
# processes machine.sh's font tree, without deleting any runner files.
set -euo pipefail
[[ $GITHUB_ACTIONS == true && $WPT_RUNNER == github-hosted && $RUNNER_OS == Linux ]]
source /etc/os-release
[[ $ID == ubuntu && $VERSION_ID == 24.04 ]]

root=$(mktemp -d "$RUNNER_TEMP/wpt-fonts.XXXXXXXX")
while read -r sum path; do
    [[ -z $sum || $sum == \#* ]] && continue
    curl -fsSL --retry 3 --max-time 90 -o "$root/package.deb" "https://archive.ubuntu.com/ubuntu/$path"
    echo "$sum  $root/package.deb" | sha256sum -c --quiet
    dpkg-deb -x "$root/package.deb" "$root/unpacked"
done < tests/wpt/fonts.txt

mkdir -p "$root/empty" "$root/home/.fonts"
cp "$WPT_WORK/wpt/fonts/Ahem.ttf" "$root/home/.fonts/"
sudo unshare --mount --propagation private bash -ec '
    root=$1
    shift
    mount --bind "$root/unpacked/usr/share/fonts" /usr/share/fonts
    if [[ -d /usr/local/share/fonts ]]; then
        mount --bind "$root/empty" /usr/local/share/fonts
    fi
    exec sudo -u "$SUDO_USER" env HOME="$root/home" "$@"
' fonts "$root" WPT_WORK="$WPT_WORK" SHARD="$SHARD" SUITE="$SUITE" COMMIT="$COMMIT" "$@"
