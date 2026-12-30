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

import os
import threading
from contextlib import contextmanager

from etesync_dav import config

from ..local_cache import Etebase
from .creds import Credentials


def no_session_message(user):
    return (
        f"The account {user} can't be served: it has no EteSync 2.0 session (legacy EteSync 1.0 accounts are "
        f"no longer supported). Remove it (`etesync-dav manage del {user}`) and add it again."
    )


class EteSyncCache:
    def __init__(self, creds_path):
        self._etesync_cache = {}
        self.creds = None
        self.creds_path = os.path.expanduser(creds_path)

    def etesync_for_user(self, user):
        if self.creds:
            # Always attempt a reload
            self.creds.load()

            # Used the cached etesync for the user unless the stored session has changed.
            if user in self._etesync_cache:
                etesync = self._etesync_cache[user]
                if etesync.stored_session == self.creds.get_etebase(user):
                    return etesync, False
                else:
                    del self._etesync_cache[user]
        else:
            self.creds = Credentials(self.creds_path)

        stored_session = self.creds.get_etebase(user)
        if stored_session is None:
            raise Exception(no_session_message(user))

        etesync = Etebase(user, stored_session, self.creds.get_server_url(user))
        self._etesync_cache[user] = etesync

        return etesync, True


_etesync_cache = EteSyncCache(creds_path=config.CREDS_FILE)


_get_etesync_lock = threading.RLock()


@contextmanager
def etesync_for_user(user):
    with _get_etesync_lock:
        ret = _etesync_cache.etesync_for_user(user)

    yield ret
