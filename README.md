<p align="center">
  <img width="120" src="icon.svg" />
  <h1 align="center">EteSync - Secure Data Sync</h1>
</p>

This is a CalDAV and CardDAV adapter for [EteSync](https://www.etesync.com)

![GitHub tag](https://img.shields.io/github/tag/etesync/etesync-dav.svg)
[![PyPI](https://img.shields.io/pypi/v/etesync-dav.svg)](https://pypi.python.org/pypi/etesync-dav/)
[![Chat with us](https://img.shields.io/badge/chat-IRC%20|%20Matrix%20|%20Web-blue.svg)](https://www.etebase.com/community-chat/)

This package provides a local CalDAV and CardDAV server that acts as an EteSync compatibility layer (adapter).
It's meant for letting desktop CalDAV and CardDAV clients such as Thunderbird, Outlook and Apple Contacts connect with EteSync.

If all you want is to access your data from a computer, you are probably better off using [the web app](https://pim.etesync.com).

> **This is an alpha release of a complete rewrite in Rust.** The rewrite was done with AI
> assistance. It is checked against a black-box CalDAV/CardDAV conformance suite that the
> previous (Python) version also runs, and it passes all of it, but it's new code: please report
> any problem you find. Version 0.37.0 of the Python implementation remains available.
> See [Upgrading from the Python version](#upgrading-from-the-python-version).

# Installation

The easiest way to start using etesync-dav is by getting one of the pre-built binaries from the [releases page](https://github.com/etesync/etesync-dav/releases).

These binaries are self-contained and can be run as-is, though they do not start automatically on boot. You'd need to either start them manually, or set up [autostart based on your OS](#autostart-on-system-boot).

For Linux users there's a [short installation guide](https://github.com/etesync/etesync-dav/wiki/Installing-EteSync-DAV-on-Linux) in the wiki.

# Configuration and running

1. Run `etesync-dav` and open the management UI in your browser: http://localhost:37358/
2. Add your EteSync user through the web UI.
3. Copy the DAV specific password by click the "Copy Password" button next to your newly added username.

For advanced usage and CLI instructions please refer to [the advanced usage section](#advanced-usage).

*Please note that some antivirus/internet security software may block the CalDAV/CardDAV service from running - make sure that etesync-dav is whitelisted.*

Don't forget to set up EteSync to automatically start on startup. Instructions for this are unfortunately OS dependent and out of scope for this README.

## Common environment variables

* `ETESYNC_LISTEN_ADDRESS`: a hostname or IP address to listen on. Requests to a different host/ip will be block for the admin UI. Uses as the default value for the next setting.
* `ETESYNC_SERVER_HOSTS`: defaults to `{ETESYNC_LISTEN_ADDRESS}:37358`. Otherwise, a list of IP masks, hostnames, and ports for the server to listen on. E.g. `0.0.0.0:37358,[::]:37358` for listening on all ipv4 and ipv6 addresses and port 37358, or `localhost:37358` to only allow requests from localhost.

All the environment variables:

| Variable | Default | |
|---|---|---|
| `ETESYNC_LISTEN_ADDRESS` | `localhost` | Address to listen on; also the host name the management UI answers to (besides `localhost`). |
| `ETESYNC_LISTEN_PORT` | `37358` | Port, when `ETESYNC_SERVER_HOSTS` isn't set. |
| `ETESYNC_SERVER_HOSTS` | `{ETESYNC_LISTEN_ADDRESS}:{ETESYNC_LISTEN_PORT}` | Comma-separated `host:port` list to listen on (all addresses of a name are used). |
| `ETESYNC_URL` | `https://api.etebase.com/partner/etesync/` | The etebase server for new accounts (self-hosting). |
| `ETESYNC_DATA_DIR` | see [Data files](#data-files) | Where accounts and the local cache are kept. |
| `ETESYNC_LOGFILE` | | Append the log to this file instead of the terminal. |
| `ETESYNC_NO_WEBUI` | | Set to disable the management UI. |
| `ETESYNC_DAV_URL` | `/` | Base of the collection links shown in the management UI (e.g. behind a reverse proxy). |
| `ETESYNC_LOG` | `info` (`debug` with `-D`) | Log filter, e.g. `etesync_dav_store=debug`. |
| `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY` | system settings | Proxy for talking to the etebase server (SOCKS supported). |
| `SSL_CERT_FILE`, `REQUESTS_CA_BUNDLE` | | Extra trusted certificates (PEM) for a self-hosted etebase server. |

# Setting up clients

You now need to set up your CalDAV/CardDAV client using your username and the password you got in the previous step.

Depending on the client you use, the server path should either be:

* `http://localhost:37358/`
* `http://localhost:37358/YOUR-USERNAME/`

On most clients this should automatically detect your collections (i.e.
calendars and address books).

If your client does not automatically detect your collections, you will
need to manually add them. You can find the links in the management UI
when you click on your username.

## Specific client notes and instructions

### Thunderbird

#### Thunderbird (using native CalDAV and CardDAV support available as of [Thunderbird 91](https://support.mozilla.org/en-US/kb/new-thunderbird-91)) - preferred

##### To add calendars
1. Add a calendar by hitting the "+" symbol in the toolbar that is usually on the left of Thunderbird's Calendar view, or right-click for the context menu and select "New Calendar"
2. Select the "On the Network" radio button
3. For Username put the name of your local Etesync account
4. For Location, you will get the information from Etesync. Head to http://localhost:37358/.web/login/ and log in
5. Then click the link to collection list
6. Then copy the link for the calendar you're trying to add, and put that in for Location in the Thunderbird dialog
7. Click "Find Calendars"
8. You will see a "Password Required" popup. You need to get the password from the Etesync web interface. Go back to http://localhost:37358/.web/ and click the "Copy Password" button. Paste this password in the Thunderbird popup.
9. Hit Subscribe and you are finished, that calendar is added
10. Repeat for any additional calendars

##### To add address books
1. Click the "Address Book" icon in Thunderbird's mail view to open the Address Book
2. Within the Address Book, click File-->New-->CardDAV Address Book
3. For Username put the name of your local Etesync account
4. For Location, you will get the information from Etesync. Head to http://localhost:37358/.web/login/ and log in
5. Then click the link to collection list
6. Then copy the link for the address book you're trying to add, and put that in for Location in the Thunderbird dialog
7. Click "Continue"
8. You will see a "Password Required" popup. You need to get the password from the Etesync web interface. Go back to http://localhost:37358/.web/ and click the "Copy Password" button. Paste this password in the Thunderbird popup.
9. Hit Subscribe and you are finished, that address book is added
10. Repeat for any additional address books

#### Thunderbird (using TbSync, for Thunderbird older than version 91)
1. Install [TbSync](https://addons.thunderbird.net/en-us/thunderbird/addon/tbsync/) and the accompanying [DAV provider](https://addons.thunderbird.net/en-us/thunderbird/addon/dav-4-tbsync/).
2. Open the TbSync window: Edit -> TbSync
3. Add new DAV account (choose manual configuration).
4. Use `http://localhost:37358/` for both servers, your EteSync username as the username and the DAV password you got in [configuration and running](#configuration-and-running) as the password.

**Note:** if you enabled SSL in etesync-dav, you should follow the [TbSync instructions for self-signed certificates](https://github.com/jobisoft/TbSync/wiki/How-to-use-TbSync-with-self-signed-or-otherwise-untrusted-certificates%3F).

#### Thunderbird (no additional add-ons, for Thunderbird older than version 91)
TbSync includes address book support (Lightning does not), automatically discovers all your calendars/address books/tasks, and just works better in general than this solution for versions of Thunderbird older than 91. However, you *can* also do the following:

1. Install a CardDAV add-on such as Cardbook if you want to sync your contacts
2. Open http://localhost:37358 in a browser, log in with your username and account password (not encryption password), and click on the link to your DAV colection to see a list of all the calendars, tasks lists, and address books in that collection
3. For each item in the collection that you want to sync, copy the \[link] address and subscribe to that address in Thunderbird using `File > New Calendar > On the Network > CalDav` for calendars and tasks, or `New Address Book > Remote > CardDav` in Cardbook for address books

### Evolution / GNOME Contacts / GNOME Calendar
GNOME Contacts does not support adding remote address books directly, but you can add them in Evolution and they will appear correctly in all the apps. GNOME Calendar does support adding webdav calendars directly in GNOME Calendar. Calendars can also be added in Evolution and they will appear correctly in all the apps.

1. Open Evolution and click File -> New -> Collection account
2. Put your username in the user field.
3. Click Advanced Options and use `http://localhost:37358/` as the server.
4. Make sure "Look up for a CalDAV/CardDAV server" is ticked, and untick all the rest.
5. Click "Look Up" and when prompted, the DAV password you got in [configuration and running](#configuration-and-running).
6. Click Next/Finish until done.

### Windows 10 (Outlook, Windows Calendar and Windows People)
While EteSync-DAV works great on Windows 10, due to bugs in Windows itself, the instructions require a few extra steps for syncing with Outlook, Windows Calendar and Windows people. Other clients, such as Thunderbird, do no require these extra steps.

Please take a look at the [Windows 10 instructions](https://github.com/etesync/etesync-dav/wiki/Windows-10-instructions) for more information.

### macOS (Contacts.app and Calendar.app)
While EteSync-DAV works great on macOS, due to bugs in macOS Mojave, the instructions require a few extra steps for syncing with Contacts.app and Calendar.app. Other clients, such as Thunderbird, do no require these extra steps.

Please take a look at the [macOS instructions](https://github.com/etesync/etesync-dav/wiki/MacOS-instructions) for more information.

### iOS

By default, iOS only syncs events 30 days old and newer, which may look as if
events are not showing. To fix this, got to: Settings -> Calendar -> Sync and
change to the wanted time duration.

Or better yet, just use the [EteSync iOS client](https://github.com/etesync/ios).

## Autostart on system boot

It's probably easier to just follow [these instructions](https://www.howtogeek.com/228467/how-to-make-a-program-run-at-startup-on-any-computer/) for setting up autostart. Alternatively, you can try following the instructions below.

### Linux (systemd)

Make sure you have `/usr/lib/systemd/user/etesync-dav.service` on your system (should be there when installing from your distro's package manager, or copy [examples/systemd-user/etesync-dav.service](examples/systemd-user/etesync-dav.service)), and then, to start the service:
`systemctl --user start etesync-dav`
To enable auto-start on boot:
`systemctl --user enable etesync-dav`

A hardened, sandboxed unit is in [examples/systemd-sandbox](examples/systemd-sandbox).

### macOS

Make sure you installed `etesync-dav.app` by dragging it to your `Applications` directory through finder.
Enable autostart by for example following [these instructions](https://www.howtogeek.com/228467/how-to-make-a-program-run-at-startup-on-any-computer/).

### Windows

Follow [these instructions](https://www.howtogeek.com/228467/how-to-make-a-program-run-at-startup-on-any-computer/).

# Alternative Installation Methods

## Docker

Run one time initial setup to persist the required configuration into a docker volume. Check out the configuration section for more information.

    docker run -it --rm -v etesync-dav:/data etesync/etesync-dav manage add USERNAME

Run etesync-dav in a background docker container with configuration from previous step. This will (re)start the container on boot and after crashes.

    docker run --name etesync-dav -d -v etesync-dav:/data -p 37358:37358 --restart=always etesync/etesync-dav

To update to the latest version of the docker image, run:

    docker pull etesync/etesync-dav

## Arch Linux

The package `etesync-dav` is [available on AUR](https://aur.archlinux.org/packages/etesync-dav/).

The package comes with a systemd unit. To see the status of the systemd service, run:

    systemctl --user status etesync-dav

To inspect the logs, run:

    journalctl --user -xeu etesync-dav

## PyPI (pip / uv)

The PyPI package ships the native binary (no Python code; wheels for Linux, macOS and Windows):

    uv tool install etesync-dav    # or: pipx install etesync-dav / pip install etesync-dav

While the Rust version is in alpha, it's published as a pre-release, which pip and uv only install
when asked: `uv tool install --prerelease allow etesync-dav` or `pip install --pre etesync-dav`.

Then run the etesync commands as explained in the [Configuration and running](#configuration-and-running) section:

    etesync-dav manage ...
    etesync-dav ...

## From source

You need a Rust toolchain ([rustup](https://rustup.rs)), and a C compiler and `make` (libsodium is
built from source):

    cargo install --git https://github.com/etesync/etesync-dav etesync-dav

or, from a checkout:

    cargo build --release
    ./target/release/etesync-dav

# Advanced usage

## CLI

1. Open a terminal and navigate to the binary's location by typing `cd /path/to/file` (most likely `cd ~/Downloads`).
2. Rename the binary to `etesync-dav` for ease of use, by e.g: `mv linux-amd64-etesync-dav etesync-dav`
3. Make it executable: `chmod +x etesync-dav`

You need to first add an EteSync user using `./etesync-dav manage`, for example:

`./etesync-dav manage add USERNAME`

*Substitute `USERNAME` with the username you use with your
EteSync account or self-hosted server.* You'll be asked for the account password (or pass `--password`).

and then run the server:
`./etesync-dav`

Other `manage` commands: `del USERNAME`, `get USERNAME` (show the DAV credentials) and `list`.

**Note:** legacy EteSync (1.0) accounts are no longer supported (`--legacy` was removed). Please migrate your account to EteSync 2.0.

## Self-hosting

If you are self-hosting the EteSync server, just enter your server URL when adding your account (or pass `--server-url` to `manage add`).
Alternatively, you can set the default URL to be used by setting the `ETESYNC_URL` environment
variable to the URL of your server when running etesync-dav.
By default it uses the official EteSync server at `etesync.com`.

## Using a proxy

EteSync-DAV should automatically use the system's proxy settings if set correctly. Alternatively, you can set the `HTTP_PROXY` and `HTTPS_PROXY` environment variables to manually set the proxy settings.

## Self Signed Certs

If the etesync backend server is using self signed certs, the DAV bridge may refuse to connect. To solve this, run the following commands prior to starting the DAV bridge.

`export REQUESTS_CA_BUNDLE=/path/to/your/certificate.pem`

or

`export SSL_CERT_FILE=/path/file.crt`

The system's trusted certificates are used as well.

Alternatively, if the security of certificate is not an issue (say the server is on a private network and not publicly accessible), you can ignore the certificate completely with the following commands prior to starting the DAV bridge.

```bash
export CURL_CA_BUNDLE='';
export REQUESTS_CA_BUNDLE='';
```

## HTTPS for the DAV server (macOS and Windows)

Contacts.app and Calendar.app on macOS, and Windows Calendar and People, insist on HTTPS. Click
"Setup SSL" in the management UI, or run:

    etesync-dav certgen

This creates a certificate for `localhost` in the data directory (valid for 825 days, as Apple
requires) and adds it to the system's trusted certificates; from then on etesync-dav serves
HTTPS. Use `certgen --force` to replace an existing certificate (e.g. one created by an older
version, which macOS may reject).

## Debugging

In order to put `etesync-dav` in debug mode so it print extra debug information please pass it the `-D` flag like so:

```bash
./etesync-dav -D
```

To keep the output in a file (e.g. when running in the background), set `ETESYNC_LOGFILE`:

```bash
set ETESYNC_LOGFILE=output.log
etesync-dav.exe -D
```

## Data files

`etesync-dav` stores data in the directory specified by the `ETESYNC_DATA_DIR`
environment variable. This includes a database and the credentials cache.

`ETESYNC_DATA_DIR` defaults to a subdirectory of the appropriate data directory
for your platform. For example:
1. `~/.local/share/etesync-dav` on Linux (`$XDG_DATA_HOME/etesync-dav`).
2. `~/Library/Application Support/etesync-dav` on macOS
3. `C:\Users\<User>\AppData\Local\etesync\etesync-dav` on Windows

The files:
* `htpaswd`: the generated DAV passwords,
* `etesync_creds`: the stored EteSync sessions,
* `etesync_dav_cache.sqlite3`: the local cache (encrypted items, as received from the server),
* `etesync.key`, `etesync.crt`: the HTTPS certificate, if set up.

All of them are created readable by your user only.

## Upgrading from the Python version

Just replace the binary (or package) and start it: it uses the same data directory, the same
`htpaswd` and `etesync_creds` files (so your DAV passwords stay the same), and imports the old
cache (`etebase_data.db`) on first start. Item names and ETags are kept, so clients don't
re-download or duplicate anything, and changes the old version hadn't uploaded yet are uploaded.
The old files are left in place, so you can go back to the Python version if needed.

What changes (beyond many bug fixes, listed in the [ChangeLog](ChangeLog.md)):
* contacts are served as vCard 3.0 by default (as before, for Apple Contacts), but properly
  converted, and clients that ask for vCard 4.0 get it unchanged;
* incremental sync (`sync-collection`) is supported, so clients sync much faster;
* calendars and address books can be created, renamed, recoloured and deleted from clients;
* legacy EteSync (1.0) accounts are no longer supported.

# Development

The code is a Rust workspace:

| Crate | |
|---|---|
| `crates/etesync-dav` | the binary: CLI, server, TLS |
| `crates/protocol` | the CalDAV/CardDAV protocol layer (a port of Radicale's semantics), on a storage trait |
| `crates/store` | accounts, the local cache, syncing with the etebase server (via [etebase-rs](https://github.com/etesync/etebase-rs)) |
| `crates/vobject` | iCalendar/vCard: validation, filters, recurrence, expand, free-busy, vCard 3/4 conversion |
| `crates/webui` | the management web UI |
| `dav-tests` | the black-box DAV conformance and regression suite, a separate workspace since it is implementation-agnostic ([dav-tests/README.md](dav-tests/README.md)) |

    cargo test                                   # unit tests
    cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings
    dav-tests/scripts/setup-test-env.sh          # once: etebase test server + Python baseline
    cargo build && cd dav-tests && DAV_TARGET=rust cargo test   # the DAV suite

The DAV suite runs against both this implementation and the last Python release (v0.37.0); any
difference in behaviour has to be declared in the test with a reason.

CI (`.github/workflows`): `ci.yml` (rustfmt, clippy, unit tests on Linux/macOS/Windows, MSRV, the
Docker image), `dav-tests.yml` (the DAV suite against both implementations) and `release.yml` (on
`v*` tags: binaries for Linux/Windows/macOS including `etesync-dav.app`, PyPI wheels, the Docker
Hub image and the GitHub release; tags like `v0.40.0-alpha.1` are published as pre-releases).

# License

GPL-3.0-only. Parts of the protocol layer and of the test suite are ports of
[Radicale](https://radicale.org) (GPL-3.0-or-later).
