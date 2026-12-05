"""Launch the legacy (Python) etesync-dav under the test harness.

Usage: python legacy_launcher.py <path to installed etesync-dav script> [args...]

Test-only adjustments, applied before the real entry point runs:
  * ETESYNC_TEST_SYNC_MINIMUM (seconds) overrides storage.SYNC_MINIMUM (default 30s)
    so changes made directly on the etebase server become visible to DAV without
    waiting 30 seconds. This only changes timing, not behaviour.
  * radicale.log.set_level is made to accept the arguments etesync-dav passes to it,
    whatever the Radicale version: 3.2.0 takes one argument (and etesync-dav 0.36.0's
    `--debug` passes two, which crashes it), 3.2.3 (pinned by 0.37.0) takes two. Needed only
    to get tracebacks while debugging.
"""

import inspect
import os
import runpy
import sys

import radicale.log

_orig_set_level = radicale.log.set_level


_set_level_arity = len(inspect.signature(_orig_set_level).parameters)


def _set_level(level, *args):
    args = (*args, True)[: _set_level_arity - 1]
    return _orig_set_level(level, *args)


radicale.log.set_level = _set_level

import etesync_dav.radicale.storage as storage  # noqa: E402

if "ETESYNC_TEST_SYNC_MINIMUM" in os.environ:
    storage.SYNC_MINIMUM = float(os.environ["ETESYNC_TEST_SYNC_MINIMUM"])

script = sys.argv[1]
sys.argv = [script, *sys.argv[2:]]
runpy.run_path(script, run_name="__main__")
