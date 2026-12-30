# Copyright © 2017 Tom Hacohen
#
# This program is free software: you can redistribute it and/or modify
# it under the terms of the GNU General Public License as published by
# the Free Software Foundation, version 3.
#
# This library is distributed in the hope that it will be useful,
# but WITHOUT ANY WARRANTY; without even the implied warranty of
# MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the
# GNU General Public License for more details.
#
# You should have received a copy of the GNU General Public License
# along with this program. If not, see <http://www.gnu.org/licenses/>.

import logging
import posixpath
import threading
import time
from contextlib import contextmanager

from radicale import pathutils
from radicale.storage import BaseStorage

from ..local_cache import COL_TYPES, DoesNotExist
from .etesync_cache import etesync_for_user
from .storage_etebase_collection import Collection

logger = logging.getLogger("etesync-dav")


# How often we should sync automatically, in seconds
SYNC_INTERVAL = 15 * 60
# Minimum time to wait between syncs
SYNC_MINIMUM = 30


class SyncThread(threading.Thread):
    def __init__(self, user, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self._force_sync = threading.Event()
        self._done_syncing = threading.Event()
        self._done_syncing.set()  # We are done before we start.
        self.user = user
        self.last_sync = None

    def force_sync(self):
        self._force_sync.set()
        self._done_syncing.clear()

    def request_sync(self):
        if self.last_sync and time.time() - self.last_sync >= SYNC_MINIMUM:
            self.force_sync()

    @property
    def forced_sync(self):
        return self._force_sync.is_set()

    def wait_for_sync(self, timeout=None):
        return self._done_syncing.wait(timeout)

    def run(self):
        while True:
            try:
                with etesync_for_user(self.user) as (etesync, _):
                    self.last_sync = time.time()
                    self._done_syncing.clear()

                    etesync.sync()
            except Exception as e:
                # Print errors but keep on syncing in the background, serving requests from the cache.
                logger.exception(e)
            finally:
                self._force_sync.clear()
                self._done_syncing.set()

            self._force_sync.wait(SYNC_INTERVAL)


def _get_attributes_from_path(path):
    sane_path = pathutils.sanitize_path(path).strip("/")
    attributes = sane_path.split("/", 2)
    if not attributes[0]:
        attributes.pop()

    return attributes


class Storage(BaseStorage):
    """Collection stored in several files per calendar."""

    _sync_thread_lock = threading.RLock()
    # Per-object lock for the "global" user and etesync
    _etesync_user_lock = None

    def __init__(self, configuration):
        self.user = None
        self.etesync = None
        self._etesync_user_lock = threading.RLock()
        super().__init__(configuration)

    def discover(self, path, depth="0", child_context_manager=None, user_groups=frozenset()):
        """Discover a list of collections under the given ``path``.

        If ``depth`` is "0", only the actual object under ``path`` is
        returned.

        If ``depth`` is anything but "0", it is considered as "1" and direct
        children are included in the result.

        The ``path`` is relative.

        The root collection "/" must always exist.

        """

        # Path should already be sanitized
        attributes = _get_attributes_from_path(path)
        if len(attributes) == 3:
            if path.endswith("/"):
                # XXX Workaround UIDs with slashes in them - just continue as if path was one step above
                path = posixpath.join("/", attributes[0], attributes[1], "")
                attributes = _get_attributes_from_path(path)
            else:
                # XXX We would rather not rewrite urls, but we do it if urls contain /
                attributes[-1] = attributes[-1].replace("/", ",")
                path = posixpath.join("/", *attributes)

        try:
            if len(attributes) == 3:
                # If an item, create a collection for the item.
                item = attributes.pop()
                path = "/".join(attributes)
                collection = Collection(self, path)
                yield collection._get(item)
                return

            collection = Collection(self, path)
        except DoesNotExist:
            return

        yield collection

        if depth == "0":
            return

        if len(attributes) == 0:
            yield Collection(self, posixpath.join(path, self.user))
        elif len(attributes) == 1:
            for collection in self.etesync.list():
                if collection.col_type in COL_TYPES:
                    yield Collection(self, posixpath.join(path, collection.uid))
        elif len(attributes) == 2:
            for href in collection._list():
                yield collection._get(href)

        elif len(attributes) > 2:
            raise RuntimeError("Found more than one attribute. Shouldn't happen")

    def move(self, item, to_collection, to_href):
        """Move an object.

        ``item`` is the item to move.

        ``to_collection`` is the target collection.

        ``to_href`` is the target name in ``to_collection``. An item with the
        same name might already exist.

        """
        raise NotImplementedError

    def create_collection(self, href, items=None, props=None):
        """Create a collection.

        ``href`` is the sanitized path.

        If the collection already exists and neither ``collection`` nor
        ``props`` are set, this method shouldn't do anything. Otherwise the
        existing collection must be replaced.

        ``collection`` is a list of vobject components.

        ``props`` are metadata values for the collection.

        ``props["tag"]`` is the type of collection (VCALENDAR or
        VADDRESSBOOK). If the key ``tag`` is missing, it is guessed from the
        collection.

        """

        # We don't want to allow this
        raise NotImplementedError

    @contextmanager
    def acquire_lock(self, mode, user=None, *args, **kwargs):
        """Set a context manager to lock the whole storage.

        ``mode`` must either be "r" for shared access or "w" for exclusive
        access.

        ``user`` is the name of the logged in user or empty.

        """
        if not user:
            return

        with etesync_for_user(user) as (etesync, _):
            with self.__class__._sync_thread_lock:
                if not hasattr(etesync, "sync_thread"):
                    etesync.sync_thread = SyncThread(user, daemon=True)
                    etesync.sync_thread.start()
                else:
                    etesync.sync_thread.request_sync()

        # At most wait for 5 seconds before returning stale data
        etesync.sync_thread.wait_for_sync(5)

        with self._etesync_user_lock, etesync_for_user(user) as (etesync, _):
            self.user = user
            self.etesync = etesync

            yield

            # Always push changes if we made changes
            if mode == "w":
                etesync.sync_thread.force_sync()

            self.etesync = None
            self.user = None
