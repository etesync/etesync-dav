import os
import threading
from contextlib import contextmanager

import peewee as pw

database_proxy = pw.Proxy()

# SQLite has a single writer. Our own threads queue for it here, so a transaction never has to
# upgrade from reading to writing (which fails with "database is locked" instead of waiting).
# Other processes (the CLI) are waited for by SQLite's busy timeout.
_write_lock = threading.RLock()
_init_lock = threading.Lock()
_database = None


class BaseModel(pw.Model):
    class Meta:
        database = database_proxy


def init(db_path, tables):
    """Open the database at ``db_path`` once per process and create ``tables`` in it."""
    global _database
    with _init_lock:
        if _database is not None:
            if _database.database != db_path:
                raise RuntimeError(f"The cache database is already open at {_database.database}")
            return
        directory = os.path.dirname(db_path)
        if directory:
            os.makedirs(directory, exist_ok=True)
        _database = pw.SqliteDatabase(
            db_path,
            timeout=30,
            pragmas={
                "journal_mode": "wal",
                "foreign_keys": 1,
                # Removed accounts must not stay readable in the file.
                "secure_delete": 1,
            },
        )
        database_proxy.initialize(_database)
        with write():
            _database.create_tables(tables, safe=True)


@contextmanager
def write():
    """A write transaction. Never make network requests inside one: every other writer waits."""
    with _write_lock, database_proxy.atomic("IMMEDIATE"):
        yield
