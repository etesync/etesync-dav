"""Fixtures for the web UI tests: a real etebase server, accounts with data, and etesync-dav.

The etebase server is ETEBASE_TEST_URL if set (CI uses the etesync/test-server Docker image), or
one started from .test-env/ (see dav-tests/scripts/setup-test-env.sh).
"""

import os
import secrets
import socket
import subprocess
import sys
import time
import uuid
from dataclasses import dataclass, field
from pathlib import Path

import etebase as Etebase
import pytest
import requests

REPO = Path(__file__).resolve().parents[2]


def wait_for(predicate, timeout=30.0, message="condition"):
    deadline = time.monotonic() + timeout
    while True:
        result = predicate()
        if result:
            return result
        if time.monotonic() > deadline:
            raise AssertionError(f"timed out waiting for {message}")
        time.sleep(0.2)


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def _is_up(url):
    try:
        return requests.get(url, timeout=2).status_code < 500
    except requests.ConnectionError:
        return False


@pytest.fixture(scope="session")
def etebase_url(tmp_path_factory):
    url = os.environ.get("ETEBASE_TEST_URL")
    if url:
        url = url.rstrip("/")
        wait_for(lambda: _is_up(f"{url}/api/v1/authentication/is_etebase/"), message=f"etebase at {url}")
        yield url + "/"
        return

    env_dir = REPO / ".test-env"
    python = env_dir / "server" / "bin" / "python"
    if not python.exists():
        pytest.skip("set ETEBASE_TEST_URL or run dav-tests/scripts/setup-test-env.sh")
    data_dir = tmp_path_factory.mktemp("etebase")
    for sub in ("static", "media"):
        (data_dir / sub).mkdir()
    env = {
        **os.environ,
        "ETEBASE_TEST_DATA_DIR": str(data_dir),
        "DJANGO_SETTINGS_MODULE": "etebase_test_settings",
        "PYTHONPATH": os.pathsep.join([str(env_dir / "server-src"), str(REPO / "dav-tests" / "harness")]),
    }
    subprocess.run([python, "-m", "django", "migrate", "-v0"], env=env, cwd=data_dir, check=True)
    port = free_port()
    log = open(data_dir / "etebase.log", "w")  # noqa: SIM115 - lives as long as the server
    proc = subprocess.Popen(
        [python, "-m", "uvicorn", "etebase_server.asgi:application", "--host", "127.0.0.1", "--port", str(port)],
        env=env,
        cwd=data_dir,
        stdout=log,
        stderr=subprocess.STDOUT,
    )
    url = f"http://127.0.0.1:{port}"
    try:
        wait_for(lambda: _is_up(f"{url}/api/v1/authentication/is_etebase/"), message="etebase server to start")
        yield url + "/"
    finally:
        proc.terminate()
        proc.wait(10)
        log.close()


@dataclass
class Account:
    username: str
    password: str
    etebase: Etebase.Account
    # display name -> collection uid
    collections: dict = field(default_factory=dict)

    def add_collection(self, col_type, name, items=()):
        col_mgr = self.etebase.get_collection_manager()
        col = col_mgr.create(col_type, {"name": name, "mtime": int(time.time() * 1000)}, b"")
        col_mgr.upload(col)
        item_mgr = col_mgr.get_item_manager(col)
        new_items = [
            item_mgr.create({"name": uid, "mtime": int(time.time() * 1000)}, content.encode()) for uid, content in items
        ]
        if new_items:
            item_mgr.batch(new_items)
        self.collections[name] = col.uid
        return col.uid


def signup(etebase_url):
    username = "test_user_webui_" + secrets.token_hex(4)
    password = "pw-" + secrets.token_urlsafe(16)
    client = Etebase.Client("etesync-dav-webui-tests", etebase_url)
    etebase = Etebase.Account.signup(client, Etebase.User(username, f"{username}@localhost"), password)
    return Account(username, password, etebase)


@pytest.fixture
def account(etebase_url):
    account = signup(etebase_url)
    yield account
    account.etebase.logout()


@pytest.fixture
def other_account(etebase_url):
    account = signup(etebase_url)
    yield account
    account.etebase.logout()


def vcard(name, email):
    uid = str(uuid.uuid4())
    return uid, (
        f"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:{uid}\r\nFN:{name}\r\nN:{name};;;;\r\nEMAIL:{email}\r\nEND:VCARD\r\n"
    )


def vevent(summary, start):
    uid = str(uuid.uuid4())
    return uid, (
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//etesync-dav//webui tests//EN\r\n"
        f"BEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20260101T000000Z\r\nDTSTART:{start}\r\n"
        f"SUMMARY:{summary}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )


@pytest.fixture
def account_with_data(account):
    account.add_collection(
        "etebase.vcard",
        "Friends",
        [vcard("Ada Lovelace", "ada@example.com"), vcard("Alan Turing", "alan@example.com")],
    )
    account.add_collection("etebase.vevent", "Work", [vevent("Quarterly planning", "20260302T090000Z")])
    account.add_collection("etebase.vtodo", "Chores")
    return account


@dataclass
class Dav:
    url: str
    env: dict
    log: Path

    def manage(self, *args):
        result = subprocess.run(
            [sys.executable, "-m", "etesync_dav", "manage", *args],
            env=self.env,
            capture_output=True,
            text=True,
            timeout=120,
        )
        assert result.returncode == 0, f"manage {' '.join(args)} failed:\n{result.stdout}\n{result.stderr}"
        return result.stdout

    def add(self, account):
        out = self.manage("add", account.username, "--password", account.password)
        return out.split("Password: ")[-1].strip()


@pytest.fixture
def dav(etebase_url, tmp_path):
    """A running etesync-dav with no accounts."""
    port = free_port()
    env = {
        **os.environ,
        "ETESYNC_DATA_DIR": str(tmp_path / "data"),
        "ETESYNC_URL": etebase_url,
        "ETESYNC_SERVER_HOSTS": f"127.0.0.1:{port}",
        # The web UI only answers requests for this host.
        "ETESYNC_LISTEN_ADDRESS": "127.0.0.1",
    }
    for var in ("ETESYNC_DAV_URL", "ETESYNC_NO_WEBUI", "ETESYNC_LOGFILE"):
        env.pop(var, None)
    log_path = tmp_path / "etesync-dav.log"
    # Create the data dir first, so the server doesn't try to open a browser on "first run".
    subprocess.run([sys.executable, "-m", "etesync_dav", "manage", "list"], env=env, check=True, capture_output=True)
    with open(log_path, "w") as log:
        proc = subprocess.Popen([sys.executable, "-m", "etesync_dav"], env=env, stdout=log, stderr=subprocess.STDOUT)
    url = f"http://127.0.0.1:{port}"

    def started():
        assert proc.poll() is None, "etesync-dav exited:\n" + log_path.read_text()
        return f"Listening on '127.0.0.1:{port}'" in log_path.read_text()

    try:
        wait_for(started, message="etesync-dav to start")
        yield Dav(url, env, log_path)
    finally:
        proc.terminate()
        try:
            proc.wait(10)
        except subprocess.TimeoutExpired:
            proc.kill()
        print(log_path.read_text())


@pytest.fixture
def browser_context_args(browser_context_args):
    return {**browser_context_args, "accept_downloads": True}
