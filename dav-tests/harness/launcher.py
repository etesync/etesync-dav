"""Launch etesync-dav under the test harness.

Usage: python launcher.py <path to installed etesync-dav script> [args...]

ETESYNC_TEST_SYNC_MINIMUM (seconds) overrides storage.SYNC_MINIMUM (default 30s), so changes made
directly on the etebase server become visible over DAV without waiting. Timing only, no change in
behaviour.
"""

import faulthandler
import os
import runpy
import signal
import sys

import etesync_dav.radicale.storage as storage

if "ETESYNC_TEST_SYNC_MINIMUM" in os.environ:
    storage.SYNC_MINIMUM = float(os.environ["ETESYNC_TEST_SYNC_MINIMUM"])

# `kill -USR1` dumps every thread's stack into the log, for debugging hangs.
faulthandler.register(signal.SIGUSR1, all_threads=True)

script = sys.argv[1]
sys.argv = [script, *sys.argv[2:]]
runpy.run_path(script, run_name="__main__")
