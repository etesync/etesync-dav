#!/usr/bin/env bash
# Create the environments the DAV test suite runs against, under <repo>/.test-env/:
#
#   server-src/   the etebase reference server (github.com/etesync/server), or a symlink to a checkout
#   server/       a venv with the server's dependencies
#   legacy-src/   etesync-dav at $LEGACY_REF (the regression baseline, default: v0.37.0, the last
#                 Python release)
#   legacy/       a venv with that version installed with its own pinned dependencies (uv.lock,
#                 or requirements.txt for versions before 0.37.0)
#
# Usage: dav-tests/scripts/setup-test-env.sh
#   ETEBASE_SERVER_SRC=/path/to/server   use an existing server checkout (symlinked)
#   ETEBASE_SERVER_REF=<git ref>         server version to clone (default: master)
#   LEGACY_REF=<git ref>                 etesync-dav version to use as the baseline (default: v0.37.0)
#
# Needs: git and `uv` on PATH (python3.13 + python3 >= 3.11 suffice for baselines before 0.37.0,
# which have a requirements.txt). The legacy baseline doesn't support Python 3.14, hence 3.13.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
ENV_DIR="$REPO/.test-env"
LEGACY_REF="${LEGACY_REF:-v0.37.0}"
ETEBASE_SERVER_REF="${ETEBASE_SERVER_REF:-master}"
mkdir -p "$ENV_DIR"

have() { command -v "$1" >/dev/null 2>&1; }

make_venv() { # make_venv <dir> <python version>
  local dir="$1" version="$2"
  rm -rf "$dir"
  if have uv; then
    uv venv -q --python "$version" "$dir"
  elif have "python$version"; then
    "python$version" -m venv "$dir"
  else
    echo "error: need uv or python$version to create $dir" >&2
    exit 1
  fi
}

pip_install() { # pip_install <venv> <args...>
  local venv="$1"; shift
  if have uv; then
    VIRTUAL_ENV="$venv" uv pip install -q --python "$venv/bin/python" "$@"
  else
    "$venv/bin/python" -m pip install -q "$@"
  fi
}

echo "==> etebase server source"
rm -rf "$ENV_DIR/server-src"
if [ -n "${ETEBASE_SERVER_SRC:-}" ]; then
  ln -s "$(cd "$ETEBASE_SERVER_SRC" && pwd)" "$ENV_DIR/server-src"
else
  git clone -q --depth 1 --branch "$ETEBASE_SERVER_REF" https://github.com/etesync/server.git "$ENV_DIR/server-src"
fi

echo "==> etebase server venv"
if have uv; then make_venv "$ENV_DIR/server" 3.13; else make_venv "$ENV_DIR/server" 3; fi
pip_install "$ENV_DIR/server" "$ENV_DIR/server-src"

echo "==> legacy etesync-dav ($LEGACY_REF)"
rm -rf "$ENV_DIR/legacy-src"
mkdir -p "$ENV_DIR/legacy-src"
if git -C "$REPO" rev-parse -q --verify "$LEGACY_REF^{commit}" >/dev/null; then
  git -C "$REPO" archive "$LEGACY_REF" | tar -x -C "$ENV_DIR/legacy-src"
else
  git clone -q --depth 1 --branch "$LEGACY_REF" https://github.com/etesync/etesync-dav.git "$ENV_DIR/legacy-src"
fi
if [ -f "$ENV_DIR/legacy-src/uv.lock" ]; then
  # 0.37.0 and later: install exactly what its lockfile pins.
  if ! have uv; then
    echo "error: need uv to install $LEGACY_REF (it pins its dependencies in uv.lock)" >&2
    exit 1
  fi
  rm -rf "$ENV_DIR/legacy"
  UV_PROJECT_ENVIRONMENT="$ENV_DIR/legacy" uv sync -q --locked --no-dev --no-editable \
    --python 3.13 --project "$ENV_DIR/legacy-src"
else
  make_venv "$ENV_DIR/legacy" 3.13
  pip_install "$ENV_DIR/legacy" -r "$ENV_DIR/legacy-src/requirements.txt"
  pip_install "$ENV_DIR/legacy" --no-deps "$ENV_DIR/legacy-src"
fi

echo
echo "Done. Run the suite with:  cd dav-tests && cargo test"
