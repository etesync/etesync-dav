import unittest

from etesync_dav.radicale.rights import Rights


class RightsAuthorizationTest(unittest.TestCase):
    def setUp(self):
        self.rights = Rights(None)

    def test_radicale_3_9_call_with_user_groups(self):
        # Radicale >= 3.9 calls authorization(user, user_groups, path).
        self.assertEqual(self.rights.authorization("", set(), "/"), "")
        self.assertEqual(self.rights.authorization("user", set(), "/"), "R")
        self.assertEqual(self.rights.authorization("user", set(), "/user/"), "RW")
        self.assertEqual(self.rights.authorization("user", set(), "/other/"), "")

    def test_older_radicale_call_without_user_groups(self):
        # Older Radicale calls authorization(user, path).
        self.assertEqual(self.rights.authorization("", "/"), "")
        self.assertEqual(self.rights.authorization("user", "/"), "R")
        self.assertEqual(self.rights.authorization("user", "/user/"), "RW")
        self.assertEqual(self.rights.authorization("user", "/other/"), "")


if __name__ == "__main__":
    unittest.main()
