#!/bin/sh
# Removes Routarr from this Mac: sudo /usr/local/routarr/uninstall.sh
# The daemon, the program and the installer's receipt go. The library, its keys, its backups and
# its settings stay in /Library/Application Support/Routarr, the log in /Library/Logs/Routarr,
# and the account _routarr that owns them, so a later install takes them back. With --purge they
# go too.
set -eu

LABEL=app.routarr
NAME=_routarr
DATA="/Library/Application Support/Routarr"

case "${1:-}" in
  "") purge=false ;;
  --purge) purge=true ;;
  *)
    echo "Usage: sudo $0 [--purge]" >&2
    exit 2
    ;;
esac
if [ "$(id -u)" -ne 0 ]; then
  echo "Run it as an administrator: sudo $0 $*" >&2
  exit 1
fi

launchctl bootout "system/$LABEL" 2>/dev/null || true
# bootout may answer before the process has ended, which the plist gives 30 s.
waited=0
while launchctl print "system/$LABEL" >/dev/null 2>&1 && [ "$waited" -lt 40 ]; do
  sleep 1
  waited=$((waited + 1))
done
rm -f "/Library/LaunchDaemons/$LABEL.plist"
rm -rf /usr/local/routarr
pkgutil --forget "$LABEL" >/dev/null 2>&1 || true

if [ "$purge" = true ]; then
  rm -rf "$DATA" /Library/Logs/Routarr
  dscl . -delete "/Users/$NAME" 2>/dev/null || true
  dscl . -delete "/Groups/$NAME" 2>/dev/null || true
  echo "Routarr is removed, with its library, its log and its account."
else
  echo "Routarr is removed. Its library and its settings stay in $DATA."
fi
