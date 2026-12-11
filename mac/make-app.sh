#!/bin/sh
# Make SortWhale.app: opens the program on a database copy, shows it in Safari, stops it on quit.
#   mac/make-app.sh [program] [folder to put the app in]
# The program is the Mac build (cargo build --release); the default is the one in this repo's target.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
PROGRAM=${1:-${CARGO_TARGET_DIR:-$HERE/../target}/release/sortwhale}
DEST=${2:-/Applications}
[ -x "$PROGRAM" ] || { echo "No program at $PROGRAM: build it with cargo build --release" >&2; exit 1; }
APP="$DEST/SortWhale.app"
rm -rf "$APP"
osacompile -s -o "$APP" "$HERE/SortWhale.applescript"
cp "$PROGRAM" "$APP/Contents/Resources/sortwhale"
chmod 755 "$APP/Contents/Resources/sortwhale"
codesign --force --deep -s - "$APP" >/dev/null 2>&1 || true
echo "Made $APP"
