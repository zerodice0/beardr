#!/bin/bash
set -euo pipefail

staging=$1
output=$2
variant=$3
: "${SOURCE_DATE_EPOCH:?Set SOURCE_DATE_EPOCH to the tagged commit timestamp}"

# Normalize ownership, permissions and times. Disable AppleDouble metadata.
umask 022
export LC_ALL=C TZ=UTC COPYFILE_DISABLE=1
find "$staging" -type d -exec chmod 755 {} +
find "$staging" -type f -exec chmod 644 {} +
chmod 755 "$staging/beardr-gateway"
case $variant in
    gnu)
        tar --format=ustar --sort=name --mtime="@$SOURCE_DATE_EPOCH" \
            --owner=0 --group=0 --numeric-owner -cf - -C "$staging" . | gzip -n > "$output"
        ;;
    bsd)
        stamp=$(date -r "$SOURCE_DATE_EPOCH" +%Y%m%d%H%M.%S)
        find "$staging" -exec touch -h -t "$stamp" {} +
        (cd "$staging" && find . -print | sort | tar --format=ustar --no-recursion \
            --uid 0 --gid 0 --uname root --gname root -cf - -T -) | gzip -n > "$output"
        ;;
    *) exit 2 ;;
esac
