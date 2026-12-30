#!/usr/bin/env bash
# Set up a local etebase reference server for the DAV test suite, under <repo>/.test-env/:
#
#   server-src/   https://github.com/etesync/server, or a symlink to an existing checkout
#   server/       a venv with the server's dependencies
#
# Not needed when the suite is pointed at a running server with ETEBASE_TEST_URL (e.g. the
# etesync/test-server Docker image, as CI does).
#
# Usage: dav-tests/scripts/setup-test-env.sh
#   ETEBASE_SERVER_SRC=/path/to/server   use an existing server checkout (symlinked)
#   ETEBASE_SERVER_REF=<git ref>         server version to clone (default: master)
#
# Needs git and uv on PATH.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
ENV_DIR="$REPO/.test-env"
ETEBASE_SERVER_REF="${ETEBASE_SERVER_REF:-master}"
mkdir -p "$ENV_DIR"

echo "==> etebase server source"
rm -rf "$ENV_DIR/server-src"
if [ -n "${ETEBASE_SERVER_SRC:-}" ]; then
  ln -s "$(cd "$ETEBASE_SERVER_SRC" && pwd)" "$ENV_DIR/server-src"
else
  git clone -q --depth 1 --branch "$ETEBASE_SERVER_REF" https://github.com/etesync/server.git "$ENV_DIR/server-src"
fi

echo "==> etebase server venv"
rm -rf "$ENV_DIR/server"
UV_PROJECT_ENVIRONMENT="$ENV_DIR/server" uv sync -q --locked --no-dev --python 3.13 --project "$ENV_DIR/server-src"

echo
echo "Done. Run the suite with:  uv sync && cd dav-tests && cargo test"
