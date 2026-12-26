#!/bin/sh
set -eu
stage=$1
installed=$2
parent=$3
commit=$4
# The old image's mount disappears after shutdown. Never reuse its runtime paths.
unset APPIMAGE APPDIR ARGV0 OWD LD_LIBRARY_PATH LD_PRELOAD
# Fixed system PATH covering FHS distros and NixOS without trusting user directories.
PATH="/usr/bin:/bin:/run/current-system/sw/bin:/usr/local/bin"
export PATH
printf '%s\n' "$$" > "$stage/helper-ready"
while [ ! -f "$commit" ]; do
  if ! kill -0 "$parent" 2>/dev/null; then
    [ -f "$commit" ] && break
    exit 0
  fi
  sleep 1
done
count=0
while kill -0 "$parent" 2>/dev/null; do
  count=$((count + 1)); [ "$count" -lt 120 ] || exit 0
  sleep 1
done
backup="$stage/previous.AppImage"
# Keep the old inode recoverable while replacing the public path atomically.
ln "$installed" "$backup" || exit 1
if ! mv -f "$stage/package.AppImage" "$installed"; then
  "$installed" &
  exit 1
fi
"$installed" &
launched=$!
sleep 2
if ! kill -0 "$launched" 2>/dev/null; then
  mv -f "$backup" "$installed"
  "$installed" &
  exit 1
fi
rm -rf "$stage"
