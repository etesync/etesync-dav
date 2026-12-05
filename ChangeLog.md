# Changelog

## Version 0.40.0-alpha.1

**This is an alpha.** etesync-dav has been rewritten from scratch in Rust, and the rewrite is
completely AI-written and experimental. Please keep a backup of your data directory and report any
issues. That said, it is a big step up from the Python version:

* **Compatibility conformance suite.** A black-box CalDAV/CardDAV test suite (`dav-tests/`, ~200
  tests, including Radicale's own DAV tests ported over) runs against both the old Python
  implementation and the new one. The Rust implementation passes all of it, and the suite pins
  down every behaviour where it deliberately differs (always a fix).
* **The important code uses the hand-written etebase libraries.** All the crypto and sync talk to
  the EteSync server goes through `etebase-rs`, the same official library the other EteSync clients
  rely on, so the critical core is the well-tested, hand-written code, not new code.
* **No more Radicale.** The Python version depended on specific Radicale (and vobject, peewee, …)
  versions, which made it very finicky to install, especially on Linux distributions packaging it
  against the system's Radicale. etesync-dav is now a single self-contained binary with no runtime
  dependencies.
* **Much faster and lighter** (500 events in one calendar, same machine and server):

  | | 0.37.0 (Python) | 0.40.0 (Rust) |
  |---|---|---|
  | startup | 0.22 s | 0.05 s |
  | PROPFIND depth 1 (all ETags) | 373 ms | 6.9 ms |
  | calendar-multiget (all items) | 389 ms | 6.8 ms |
  | calendar-query (one month) | 293 ms | 3.1 ms |
  | sync-collection | unsupported | 5.3 ms |
  | PUT (one item) | 30 ms | 24 ms |
  | memory (RSS) | 74 MB | 21 MB |

* **"database is locked" is fixed.** The local cache uses one SQLite connection in WAL mode with
  short transactions, and no network I/O ever happens while the database is held.
* **Upgrading is automatic.** The first start imports the existing data directory: the same DAV
  password, the same hrefs, the same ETags (so clients don't re-download everything), and changes
  that weren't pushed to the server yet are pushed. See "Upgrading from the Python version" in the
  README.

### New
* `sync-collection` (RFC 6578) support: clients sync only what changed instead of comparing every
  ETag.
* Creating calendars, task lists and address books from clients (MKCALENDAR, MKCOL, extended
  MKCOL), renaming/recolouring them (PROPPATCH) and deleting them.
* Free-busy reports (`free-busy-query`) and correct `expand` for recurring events (overrides,
  EXDATE/RDATE, per-instance DTSTART, custom VTIMEZONEs).
* vCard 4.0 negotiation (RFC 6352 `address-data` version and `supported-address-data`); 3.0 is still
  served by default. The 4.0→3.0 conversion is now a proper one (photos, URLs, TEL URIs, PREF,
  year-less birthdays, …) and contacts are stored as the client sent them.
* MOVE between collections.
* `etesync-dav certgen --force` regenerates the certificate; the server picks it up without a
  restart. Certificates are valid for 825 days with the serverAuth usage, so macOS and iOS accept
  them.
* `REQUESTS_CA_BUNDLE`/`SSL_CERT_FILE` (and `HTTP(S)_PROXY`/`ALL_PROXY`, including SOCKS) are
  honoured when talking to a self-hosted EteSync server.
* Right after adding an account, requests wait for its collection list (one quick request), so
  clients never see an account without calendars and address books; items are served as they
  arrive, and the web UI shows that the first sync is in progress. Only if the collection list
  can't be fetched (the server is unreachable on the very first start) clients get "503, retry
  later".
* Accounts are synced from startup (and right after being added), not only once a client connects.
* A cleaner account page: copy buttons for the server URL, username and password, a show-password
  button, navigation between the account page and the collection list. Adding an account in the
  web UI logs you in.
* Logging: every request and every sync (with what it fetched and sent) are logged; `-D/--debug`
  for more; `ETESYNC_LOG` and `ETESYNC_LOGFILE`.

### Fixed (all covered by the test suite)
* Fetching a single item could fail with 500 (Radicale 3.2 `last_modified` assertion).
* `PROPFIND` with `allprop`/`propname`, and `PROPFIND /` with depth 1, crashed (500).
* `PROPPATCH` always failed; deleting a collection crashed.
* The href→item mapping was global rather than per collection: the same file name in two
  collections resolved to the wrong item (500).
* Re-creating an item with the UID of a deleted one failed (500).
* A missing collection gave 500 instead of 404; a Basic auth header without `:` gave 500 instead of
  401; an XML entity bomb gave 500 instead of 400.
* The first request after a failed background sync (e.g. offline) failed with 500.
* Several users on one instance could hit "database is locked".
* Time-range filters and `expand` on recurring events: the master's DTSTART was repeated on every
  instance and overrides/EXDATE timing were ignored; all-day recurring events could fail to parse.
* vCard: photo URLs lost their `http` prefix (`https://x` became `s://x`), and vCard 4.0 syntax
  leaked into 3.0 output.
* Address books reported `supported-calendar-component-set`.
* The web UI cached the user list, so accounts added from the command line needed a restart.
* Removing an account logs its session out on the server (revoking the auth token) and overwrites
  its cached data, also in an imported Python cache; before, the token stayed valid and deleted
  cache rows stayed readable in the SQLite file.
* The security fixes of 0.37.0 are kept and extended: owner-only data files, the web UI only
  removes the logged-in account, SameSite cookies, CSRF tokens plus an Origin check, a Host check,
  anti-framing headers.

### Removed
* Legacy EteSync 1.0 accounts (`--legacy`, and `ETESYNC_DATABASE_FILE`, their cache). Use EteSync
  2.0 (etebase) accounts. Such accounts left in the data directory are warned about at startup.
* Radicale command-line options (the Python version passed unknown options on to Radicale): they
  are now an error, with a note explaining why. Use the `ETESYNC_*` environment variables.
* The Python package internals. The `etesync-dav` command-line interface is unchanged (and is still
  installable with `pip install etesync-dav`, now as a prebuilt binary).

## Version 0.37.0
* Security: the web UI "remove account" action only removes the logged-in account. Previously any logged-in user could remove any other account on the same etesync-dav instance.
* Security: credentials, stored sessions, the local cache database and the TLS private key are now created owner-only (0600), and existing files are tightened on startup. Previously they were created with the default umask (often world-readable; the default data directory itself was already 0700).
* Security: DAV passwords are generated with a cryptographically secure RNG (`secrets`).
* Security: web UI hardening: SameSite=Lax session cookie, X-Frame-Options/CSP frame-ancestors (anti-clickjacking), X-Content-Type-Options.
* Move packaging to `pyproject.toml` (hatchling) and manage the project with uv (`uv.lock`)
* Replace setup.py, requirements files, flake8 and mypy configs with uv, ruff and ty
* The `etesync-dav` command is now a proper console-script entry point (`etesync_dav.cli:main`); `python -m etesync_dav` also works
* Require Python >= 3.10, < 3.14
* Pin peewee < 4 (peewee 4 removed `SqliteExtDatabase`, which broke startup when installed from the lockfile)

## Version 0.36.0
* Fix compatibility with Radicale >= 3.5.1 and >= 3.5.9
* Fix high CPU usage in the select() event loop
* Upgrade etebase to 0.32.0 (fixes crashes with newer Python versions)
* Bump cffi to 2.1.1

## Version 0.35.1
* Bump to rebuild binaries.

## Version 0.35.0
* Fix Radicale 3.3.0 compatibility

## Version 0.34.0
* Enable ARM builds for Linux

## Version 0.33.6
* Fix build on macOS

## Version 0.33.5
* Fix build for building standalone apps with newer versions of radicale.

## Version 0.33.4
* Downgrade Radicale version requirements to 3.2.0 (there are issues with 3.3.0).

## Version 0.33.3
* Use macOS 13 for building binaries, as macOS 10.15 seems to no longer be a valid Github target.

## Version 0.33.2
* Fix build for building standalone apps.

## Version 0.33.1
* Fix build CI for building standalone apps.

## Version 0.33.0
* SECURITY: fix login bypass issue (reported by Vít Šesták 'v6ak'). This allowed attackers to bypass admin authentication in the web UI (requires the web UI to be enabled - on by default) by putting any password.
* SECURITY: added DNS rebinding protection for the web UI (reported by Vít Šesták 'v6ak')
* Support radicale 3.2.0 and 3.3.0
* Upgrade a lot of dependencies and adjust code accordingly

## Version 0.32.1
* Support radicale 3.1.0 for EteSync 1.0 too

## Version 0.32.0
* Upgrade a lot of dependencies and adjust code accordingly

## Version 0.31.2
* Fix more things to make radicale 3.1.0 work

## Version 0.31.1
* Fix build due to mismatching deps

## Version 0.31.0
* Support radicale 3.1.0
* Improve package structure

## Version 0.30.8
* Fix packaging to not include the tests directory

## Version 0.30.7
* Fix macOS (wrongfully) complaining that app isn't responding

## Version 0.30.6
* Fix SSL certificate generation (introduced in the previous release)

## Version 0.30.5
* Change how we generate SSL certificates to not allow them to be used as CA
* Build binaries for aarch64 on Linux

## Version 0.30.4
* Make it more obvious that users need to copy the DAV password
* Fix crash when trying to operate on deleted/non-existent items

## Version 0.30.3
* Sync: fix syncing of item deletions.
* Update etebase dep

## Version 0.30.2
* Simplify locking mechanism and fix cache eviction for changed etebase creds.
* Delete the user cache when removing user
* Creating default collections: skip creating them if fails (e.g. for associate accounts)
* Fix new collection init.
* etebase cache: add missing on_delete.

## Version 0.30.1
* Fixed race condition when there are many connections in parallel.

## Version 0.30.0
* More efficient fetching
* Update etebase dep

## Version 0.20.4
* Refresh the auth token on every web ui login

## Version 0.20.3
* Don't automatically bind to both ipv4 and ipv6 - fix detecting if ipv6 is available.

## Version 0.20.2
* Fix issue with changes not being pushed immediately after they are made.

## Version 0.20.1
* Added travis CI for CI/CD
* Improve SSL message on Windows
* Update etesync dep

## Version 0.20.0
* Windows: add an easy way to generate an SSL certificate (just like on the mac)

## Version 0.19.0
* Sync: change the sync back to being synchronous instead of async.
* Change default collection names from Default to something descriptive
* Add socks SOCKS proxy support

## Version 0.18.1
* Fix sync issues (regression in 0.18.0)
* Fix database is locked errors that were showing in some cases
* Open the default web browser to the web UI on first run

## Version 0.18.0
* Update Radicale to 3.0.0 and adjust the code accordingly
* Add a way to shutdown etesync-dav from the web UI
* Prevent Radicale from loading the default config (and confuse etesync-dav)
* Fix error message for wrong encryption passwords
* Make it possible to bind to multiple hosts + bind to both ipv4 and 6 by default

## Version 0.17.1
* Fix address book collections reporting they are also CalDAV collections

## Version 0.17.0
* Web UI: correctly redirect using https when ssl is on.
* Add application icon to macOS and Windows binaries

## Version 0.16.0
* Update pyetesync version to improve sync time and set the user agent when making requests.

## Version 0.15.1
* Update pyetesync version to fix database locking issue

## Version 0.15.0
* Webui: move it under /.web instead of a separate thread + port.
* Make permissions to config dir more restrictive.
* Move the app's data to user_data_dir from user_config_dir

## Version 0.14.3
* Provide more explicit copyright and licensing information.

## Version 0.14.2
* Fix "database is locked" errors

## Version 0.14.1
* Fix issue with high CPU usage when there's no connection.

## Version 0.14.0
* Initialise new accounts and verify encryption keys when adding users

## Version 0.13.0
* Significantly improve sync speed by changing the transaction locking mechanism
* Sync on client requests even if sync period hasn't passed (but only if two minutes have passed)
* Add support for contact PHOTOS
* Webui: add a version string to the UI so it's easier for people to know what version they are running.

## Version 0.12.0
* Sync with etesync periodically: makes it much more responsive and fixes timeout issues
* Webui: respect the ETESYNC_LISTEN_ADDRESS env var (fixes web ui access from docker)

## Version 0.11.0
* Transparently transform vCard 4.0 to 3.0 which should fix sync on macOS (which doesn't support 4.0)
* Webui: fix links to journals when SSL is enabled

## Version 0.10.0
* Webui: fix empty journal list when just adding an account.
* Add ETESYNC_DAV_URL to be able to override the DAV url from the environment.

## Version 0.9.1
* Fix pip setup.

## Version 0.9.0
* Move certgen into the main script (and generated binaries)
* Simplify and fixed issues with certgen
* Automatically use SSL if certificate and key exist.
* macOS: add a warning in the webui when missing SSL and add a button to set it up.

## Version 0.8.1
* Make it possible to override the etesync database filename from the env.
* Docker: expose web management port

## Version 0.8.0
* UI: add a web UI to manage etesync-dav
* Get rid of the need for radicale.conf (pass the needed settings directly)
* Move the radicale_storage_etesync module into the etesync_dav module

## Version 0.7.1
* Filter out the PHOTO field from contacts to fix sync (see #65 for details).
* Fixed bulk item uploading for newly created collections.
* Fixed filename generation when creating items.

## Version 0.7.0
* Merge radicale-storage-etesync into this package

## Version 0.6.0
* Upgrade radicale_etesync.
* Print correct version when passed the --version flag.

## Version 0.5.0
* Merge etesync-dav-manage and etesync-dav into a single entry point
* Add support for PyInstaller (and thus building standalone binaries).

## Version 0.4.0
* Include the new rights module (read only journals) in the default config
* Upgrade radicale_etesync.

## Version 0.3.0
* Docker: make the container run as an unprivileged user.
* Fix etesync-dav-manage to not create a database (as it doesn't need to)
* Upgrade radicale_etesync.

## Version 0.2.1
* Upgrade radicale_etesync - fixes potential intetgrity issue

## Version 0.2.0
* Upgrade radicale_etesync (adds Tasks support!)

## Version 0.1.7
* Upgrade radicale_etesync.

## Version 0.1.6
* Upgrade radicale_etesync.

## Version 0.1.5
* Upgrade radicale_etesync.

## Version 0.1.4
* Added a way to override the config path from the environment

## Version 0.1.3
* Fix issue with the config dir not being created if more than 1 level deep.

## Version 0.1.2
* Fix to work with Radicale version >= 2.1.0. - Thanks to @LogicalDash for reporting.

## Version 0.1.1
* Remove dependency on Python 3.6 and up. Should now work on any Python 3.

## Version 0.1.0
* Initial release.


# Changelog (radicale-storage-etesync before the merge)

## Version 0.9.1
* Increase required pyetesync version to 0.8.4

## Version 0.9.0
* Stop rewriting URLs to use the UID as the path and just use whatever the DAV clients choose (instead of rewriting).
  * This fixes KAddressBook and probably some other clients.

## Version 0.8.0
* Fix support for paths/UIDs that contain front slashes (/)
* Fix potential issues with making collections - although it's meant to be blocked in the rights module
* Improve warning about sync-tokens (state that they can be ignored)
* Make the module's version available in code
* Configuration: add support for shell expansion for paths
* Minor bug fixes

## Version 0.7.0
* Bring back the EteSync cache - also fixes the request throttling

## Version 0.6.0
* Allow overriding the API endpoint used, by setting ETESYNC_URL.
* Fix a serious race condition in multi-threaded environments (default with Radicale!)
  This could cause data leak when using the same etesync-dav instance with multiple EteSync credentials (not a common usecase).

## Version 0.5.1
* Rights management: better handle 404s

## Version 0.5.0
* Add a rights module to handle read only journals.
* Bump pyetesync version

## Version 0.4.0
* Make it possible to have a different database per user
* Make the sync throttle per user rather than instance
* Verify that the user creds haven't changed or removed before using the cached etesync.
* Creds: only reload the file if it has changed.
* Fix fetching of user info to always fetch from the server.

## Version 0.3.0
* Fetch user info on every sync
* Reload credentials file when trying to access credentials of a user that's not found.
* Bump pyetesync version

## Version 0.2.1
* Bump pyetesync version that fixes potential integrity issue

## Version 0.2.0
* Add support for tasks
* Correctly advertise calendars only support vevents.

## Version 0.1.8
* Ignore journals of unknown types
* Bump pyetesync version

## Version 0.1.7
* Bump pyetesync version

## Version 0.1.6
* Fix a few weird behaviours that should improve compatability
* Got Apple Calendar to work (but not Contacts)
* Workaround the Radicale bug in 2.1.10
* Update radicale minimum version requirements

## Version 0.1.5
* Upgrade pyetesync and radicale

## Version 0.1.4
* Upgrade pyetesync version requirement

## Version 0.1.3
* Fix to work with Radicale version >= 2.1.0 - Thanks to @LogicalDash for reporting.

## Version 0.1.2
* Credential files:
    * Fix loading of empty credential files
    * Fix saving of credential files
* Collections:
    * Fix collection serialization
    * Fix setting of owner

## Version 0.1.1
* Initial release. Everything should work apart of Last-Modified.
