from contextlib import contextmanager
from unittest import TestCase, mock

from etebase import etebase_python

from etesync_dav.local_cache import Etebase
from etesync_dav.manage import Manager
from etesync_dav.radicale.storage import SyncThread


class TokenRefreshTest(TestCase):
    def test_reauth_saves_session_after_explicit_login(self):
        manager = Manager.__new__(Manager)
        manager.creds = mock.Mock()
        manager.creds.get_server_url.return_value = "https://example.test"
        manager.creds.get_etebase.return_value = "previous"
        with mock.patch("etesync_dav.manage.Etebase.Client") as client, mock.patch(
            "etesync_dav.manage.Etebase.Account.login"
        ) as login:
            login.return_value.save.return_value = "replacement"
            manager.refresh_token("alice", "password")

        login.assert_called_once_with(client.return_value, "alice", "password")
        manager.creds.set_etebase.assert_called_once_with("alice", "replacement", "https://example.test")
        manager.creds.save.assert_called_once_with()

    def test_failed_login_leaves_session_untouched(self):
        manager = Manager.__new__(Manager)
        manager.creds = mock.Mock()
        with mock.patch("etesync_dav.manage.Etebase.Client"), mock.patch(
            "etesync_dav.manage.Etebase.Account.login", side_effect=ValueError("login failed")
        ), self.assertRaises(ValueError):
            manager.refresh_token("alice", "password")
        manager.creds.set_etebase.assert_not_called()
        manager.creds.save.assert_not_called()

    @mock.patch("etesync_dav.radicale.storage.etesync_for_user")
    def test_rejected_session_requires_sign_in(self, for_user):
        account = mock.Mock(spec=Etebase)
        account.sync.side_effect = etebase_python.Error("Invalid token.")

        @contextmanager
        def session():
            yield account, False

        for_user.return_value = session()
        with self.assertLogs("etesync-dav", "WARNING") as logs, self.assertRaises(etebase_python.Error):
            SyncThread("alice").sync_once()
        self.assertIn("manage reauth", logs.output[0])
        account.sync.assert_called_once_with()
