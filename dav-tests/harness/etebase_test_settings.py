"""Django settings for running the etebase reference server under the DAV test harness.

Wraps the server's own settings so the server checkout itself is never modified:
everything is stored in ETEBASE_TEST_DATA_DIR and signups are allowed (the stock
settings block them; the server's docker test image does the same via sed).
"""

import os

from etebase_server.settings import *  # noqa: F403

_data_dir = os.environ["ETEBASE_TEST_DATA_DIR"]

DEBUG = True
ALLOWED_HOSTS = ["*"]
SECRET_FILE = os.path.join(_data_dir, "secret.txt")
MEDIA_ROOT = os.path.join(_data_dir, "media")
STATIC_ROOT = os.path.join(_data_dir, "static")
DATABASES = {
    "default": {
        "ENGINE": "django.db.backends.sqlite3",
        "NAME": os.path.join(_data_dir, "db.sqlite3"),
        # Tests sign up many users in parallel: WAL + immediate transactions avoid
        # "database is locked" errors from SQLite lock upgrades.
        "OPTIONS": {
            "timeout": 60,
            "transaction_mode": "IMMEDIATE",
            "init_command": "PRAGMA journal_mode=WAL;",
        },
    }
}
ETEBASE_CREATE_USER_FUNC = None
