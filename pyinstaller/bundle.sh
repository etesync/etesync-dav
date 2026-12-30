#!/bin/sh

set -e

ICON=ic_launcher.icns
if [ "$RUNNER_OS" = "Windows" ]; then
    ICON=ic_launcher.ico
fi

# Icon is used on Mac and ignored on Linux
pyinstaller \
    --collect-submodules radicale \
    --collect-submodules etesync_dav \
    --additional-hooks-dir ./hooks \
    --onefile \
    --windowed \
    --icon $ICON \
    ../scripts/etesync-dav

# Radicale loads its plugins by name when the server starts, so a missing module only shows then.
smoke_test() {
    data=$(mktemp -d)
    export ETESYNC_DATA_DIR="$data" ETESYNC_SERVER_HOSTS=127.0.0.1:37998
    ./dist/etesync-dav manage list  # creates the data dir, so it doesn't open a browser
    ./dist/etesync-dav > "$data/log" 2>&1 &
    pid=$!
    for _ in $(seq 60); do
        grep -q "Radicale server ready" "$data/log" && break
        kill -0 $pid 2>/dev/null || break
        sleep 1
    done
    kill $pid 2>/dev/null || true
    unset ETESYNC_DATA_DIR ETESYNC_SERVER_HOSTS
    if ! grep -q "Radicale server ready" "$data/log"; then
        cat "$data/log"
        exit 1
    fi
}

mkdir -p deploy
ARCH=$(uname -m)
if [ "$RUNNER_OS" = "Linux" ]; then
    ./dist/etesync-dav --version  # Sanity test on Linux and mac, can't do on windows
    smoke_test
    if [ "$ARCH" = "x86_64" ]; then
        mv dist/etesync-dav "deploy/linux-amd64-etesync-dav"
    elif [ "$ARCH" = "aarch64" ]; then
        mv dist/etesync-dav "deploy/linux-arm64-etesync-dav"
    else
        echo "Unsupported architecture: $ARCH"
        exit 1
    fi

fi
if [ "$RUNNER_OS" = "macOS" ]; then
    ./dist/etesync-dav --version  # Sanity test on Linux and mac, can't do on windows
    smoke_test
    cd dist
    zip -r mac-etesync-dav.zip *
    mv mac-etesync-dav.zip ../deploy/
    cd ../
fi
if [ "$RUNNER_OS" = "Windows" ]; then
    mv dist/etesync-dav.exe deploy/
fi
