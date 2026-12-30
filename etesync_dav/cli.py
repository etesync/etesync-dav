# Copyright © 2017-2024 Tom Hacohen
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

"""Command line entry point for etesync-dav."""

import argparse
import getpass
import logging
import os
import sys
import webbrowser
from threading import Thread

import radicale
from radicale.__main__ import run as run_radicale

from etesync_dav import __version__
from etesync_dav.config import DATA_DIR, HTPASSWD_FILE, SERVER_HOSTS, SSL_CERT_FILE, SSL_KEY_FILE
from etesync_dav.mac_helpers import has_ssl
from etesync_dav.manage import Manager

logger = logging.getLogger("etesync-dav")


def print_credentials(username: str, password: str) -> None:
    print(f"User: {username}\nPassword: {password}")


def manage(argv: list[str]) -> None:
    manager = Manager()

    parser = argparse.ArgumentParser(prog="etesync-dav manage")
    parser.add_argument(
        "command",
        choices=("add", "del", "get", "list"),
        help="Either add to add a user, del to remove a user, get to show login creds, or list to list all users.",
    )
    parser.add_argument("username", nargs="?", help="The username used with EteSync")
    parser.add_argument("--legacy", default=False, action="store_true", help="Use the legacy EteSync backend")
    parser.add_argument("--password", help="Your EteSync account password")
    parser.add_argument(
        "--login-password", help="The password to login to the EteSync server (only valid in legacy mode)"
    )
    parser.add_argument("--encryption-password", help="The encryption password (only valid in legacy mode)")
    args = parser.parse_args(args=argv)

    if args.command == "add":
        exists = manager.validate_username(args.username)
        if exists:
            raise RuntimeError("User already exists. Delete first if you'd like to override settings.")

        if args.legacy:
            login_password = args.login_password or getpass.getpass(prompt="Please enter the EteSync login password: ")
            encryption_password = args.encryption_password or getpass.getpass(
                prompt="Please enter your encryption password: "
            )

            print_credentials(args.username, manager.add(args.username, login_password, encryption_password))
        else:
            if args.login_password or args.encryption_password:
                raise RuntimeError("--encryption-password and --login-password are only valid in legacy mode!")

            password = args.password or getpass.getpass(prompt="Please enter the EteSync account password: ")

            print_credentials(args.username, manager.add_etebase(args.username, password))

    elif args.command == "del":
        print("Deleting user")
        manager.delete(args.username)

    elif args.command == "get":
        print_credentials(args.username, manager.get(args.username))

    elif args.command == "list":
        for user in manager.list():
            print(user)


def certgen(argv: list[str]) -> None:
    from etesync_dav.mac_helpers import generate_cert, trust_cert

    generate_cert()
    trust_cert()


def _mac_event_loop() -> None:
    try:
        from PyObjCTools import AppHelper  # ty: ignore[import-not-found]

        AppHelper.runConsoleEventLoop()
    except ImportError:
        pass


def serve(argv: list[str]) -> None:
    logfilename = os.getenv("ETESYNC_LOGFILE", None)
    if logfilename:
        logfile = open(logfilename, "a", encoding="utf-8")  # noqa: SIM115 - lives for the whole process
        sys.stdout = logfile
        sys.stderr = logfile

    radicale_args = [
        "--hosts",
        SERVER_HOSTS,
        "--config",
        "",  # Prevent radicale from loading the default config
        "--auth-type",
        "htpasswd",
        "--auth-htpasswd-filename",
        HTPASSWD_FILE,
        "--auth-htpasswd-encryption",
        "plain",
        "--storage-type",
        "etesync_dav.radicale.storage",
        "--rights-type",
        "etesync_dav.radicale.rights",
        # Radicale's default of 8 is too few for clients syncing several collections at once: past
        # it, connections wait in a small kernel queue and time out. Requests queue in the storage
        # instead, which is cheap.
        "--server-max-connections",
        "64",
    ]

    if not os.getenv("ETESYNC_NO_WEBUI", None):
        radicale_args.extend(["--web-type", "etesync_dav.radicale.web"])
    else:
        radicale_args.extend(["--web-type", "none"])

    if has_ssl():
        radicale_args += [
            "--ssl",
            "--server-key",
            SSL_KEY_FILE,
            "--server-certificate",
            SSL_CERT_FILE,
        ]

    # If first run:
    if not os.path.exists(DATA_DIR):
        # Init data if no data dir
        Manager()
        # Attempt to run the default web browser
        scheme = "https" if has_ssl() else "http"
        url = "localhost:37358"  # Not good to have it hardcoded, but will work for most people
        admin_interface = f"{scheme}://{url}"
        try:
            webbrowser.open(admin_interface)
        except Exception as e:
            logger.exception(e)

    if sys.platform == "darwin":
        Thread(target=_mac_event_loop, daemon=True).start()

    sys.argv = [sys.argv[0], *radicale_args, *argv]
    run_radicale()


def main(argv: list[str] | None = None) -> None:
    # Everything etesync-dav writes (credentials, stored sessions, the local cache database, the
    # TLS private key) is private to the user: create files owner-only regardless of the umask.
    os.umask(0o077)

    if argv is None:
        argv = sys.argv[1:]

    command = argv[0] if argv else None

    if command == "manage":
        manage(argv[1:])
    elif command == "certgen":
        certgen(argv[1:])
    elif command == "--version":
        print("EteSync DAV version: ", __version__)
        print("Radicale version: ", radicale.VERSION)
    else:
        serve(argv)

    sys.exit(0)


if __name__ == "__main__":
    main()
