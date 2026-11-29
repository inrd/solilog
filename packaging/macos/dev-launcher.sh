#!/bin/sh
# The executable of "Solilog Dev.app" (`make dev-app`): a debug build with
# its own name and bundle id (dev.solilog.Solilog.dev), so it can run next
# to the installed Solilog and be told apart from it (window switchers,
# screen-control tools).
#
# It never opens the real database: without SOLILOG_DB it uses a demo
# database in a temporary directory (made on first launch; `make dev`
# starts over with a fresh one), with its own config directory.
# @REPO@ is filled in by `make dev-app`.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
if [ -z "${SOLILOG_DB:-}" ]; then
    dir="$(getconf DARWIN_USER_TEMP_DIR)solilog-dev"  # as DEV_DIR in the Makefile
    export SOLILOG_DB="$dir/solilog.db"
    export SOLILOG_CONFIG_DIR="${SOLILOG_CONFIG_DIR:-$dir/config}"
    if [ ! -e "$SOLILOG_DB" ]; then
        mkdir -p "$dir"
        SOLILOG="$here/solilog" "@REPO@/scripts/demo-db.sh" "$SOLILOG_DB" > /dev/null
    fi
fi
exec "$here/solilog" "$@"
