# etesync-dav DAV test suite

A black-box CalDAV/CardDAV conformance and regression suite for etesync-dav. It talks HTTP to a
running etesync-dav, which talks to a real etebase server, and checks what comes back. It's
written in Rust so it shares nothing with the implementation it tests.

## Running

```sh
uv sync                                  # etesync-dav from this checkout, in <repo>/.venv
dav-tests/scripts/setup-test-env.sh     # once: an etebase server in <repo>/.test-env/
cd dav-tests
cargo test
```

Or, against an etebase server you already run (CI uses the `etesync/test-server` Docker image,
see `.github/workflows/dav-tests.yml`):

```sh
ETEBASE_TEST_URL=http://localhost:3735 cargo test
```

A full run takes about five minutes. Tests run in parallel. The etebase server is shared, and
every test gets its own etesync-dav process, data directory and port, plus a fresh etebase
account.

| Variable | Default | Meaning |
|---|---|---|
| `ETESYNC_DAV_PYTHON` / `ETESYNC_DAV_SCRIPT` | `<repo>/.venv/bin/{python,etesync-dav}` | etesync-dav under test |
| `ETEBASE_TEST_URL` | | Use this etebase server instead of starting one |
| `ETEBASE_SERVER_PYTHON` / `ETEBASE_SERVER_DIR` | `.test-env/server/bin/python`, `.test-env/server-src` | etebase server to start |
| `DAV_SNAPSHOT=update` | | Re-record snapshots |
| `DAV_TESTS_SERVER_DEBUG=1` | | Run etesync-dav with `--debug` (tracebacks in its log) |

Logs and data of every run stay in `$TMPDIR/etesync-dav-tests/<pid>-<time>/` (one `dav-N/`
directory per instance, plus `etebase.log` when the harness started the server). Each run prints
the path at startup.

## What it covers

| Module | |
|---|---|
| `discovery` | well-known redirects, OPTIONS, current-user-principal, home sets, collection listing and properties, allprop/propname |
| `auth` | Basic auth, wrong passwords, unknown users, users can't reach each other's data |
| `items` | PUT/GET/HEAD/DELETE, UID rules, validation, ETags, If-Match/If-None-Match, hrefs, round-tripping content, large items, changes reaching the etebase server |
| `filters` | calendar-query / addressbook-query: comp/prop/param filters, text-match, time ranges with and without recurrences (events, todos, journals) |
| `recurrence` | recurring events and tasks: time zones across DST, EXDATE/RDATE, moved instances, COUNT/UNTIL, infinite rules far in the future, all-day series, custom VTIMEZONEs, expand with exceptions, adding exceptions over DAV and from other devices, free-busy |
| `reports` | multiget, report on an item, free-busy, expand, getcontenttype, malformed requests |
| `sync` | sync-collection, sync-token, getctag (local and remote changes) |
| `collections` | PROPPATCH (name, colour, description), metadata reaching the server, MKCALENDAR, extended MKCOL, deleting collections, server-side collection changes, read-only and read-write shares |
| `interop` | data created, changed or deleted by other EteSync clients; href stability; many items; awkward UIDs; malformed entries |
| `vcard` | vCard 4.0 served as 3.0 by default (Apple Contacts), photos, groups, no 4.0 leftovers in 3.0, RFC 6352 version negotiation |
| `clients` | full client flows through [libdav](https://git.sr.ht/~whynothugo/libdav) (discovery, CRUD, sync) |
| `concurrency` | parallel requests during background sync (no "database is locked"), several users at once, contended updates |
| `persistence` | restarts: data, hrefs and ETags survive; accepted changes are never lost |
| `configuration` | environment variables, CLI flags, HTTPS, proxies, self-signed etebase servers, default locations, offline operation |
| `cli` | `etesync-dav manage add/get/list/del`, default collections |
| `webui` | the management UI: add account, login, collection list, CSRF, Host check, cookie and framing hardening, XSS, open redirects |
| `security` | malformed and bad credentials, cross-user access with every method, path traversal, href smuggling, web UI authorisation, hostile XML, file permissions |

The filter, time-range, report, sync, PROPPATCH and item tests are ports of Radicale's own test
suite (`radicale/tests/test_base.py` at v3.2.3). `fixtures/radicale/` is Radicale's test data. Both
are GPL-3.0-or-later and are used here under GPL-3.0, like etesync-dav itself.

## Known bugs: `known_bug("why", async { … })`

The suite is the specification. Where etesync-dav doesn't meet it, the block asserts the correct
behaviour and is expected to fail: if it does, the test passes (logged as `XFAIL`). If it
unexpectedly passes, the test **fails** with `XPASS`, so a marker can't outlive its bug: fixing a
bug means deleting its marker. The current list:

```sh
grep -rhozP 'known_bug\(\s*"\K[^"]+' tests | tr '\0' '\n' | sort -u
```

(Bugs that many tests share use constants such as `GET_BUG` and `NO_SYNC` in
`tests/suite/common.rs`, `PROPPATCH_BUG` in `collections.rs`.)

`known_flaky("why", async { … })` is for races (the shared SQLite cache: "database is locked"):
a failure is tolerated. Used only with a concrete explanation of the race.

## Snapshots: implicit behaviour

Explicit assertions only cover what someone thought of. Snapshots catch the rest of Radicale's
behaviour: which properties come back as 404, response shapes, headers. `Snap::record` normalises
a response and `Snap::check` compares the transcript against `snapshots/<name>.snap`. An intended
change is re-recorded with `DAV_SNAPSHOT=update cargo test`, so the snapshot diff shows it in
review.

Normalisation makes the comparison about meaning, not bytes:
* user names, collection UIDs and URLs are replaced by placeholders,
* ETag, ctag and sync-token values are masked (presence still matters),
* XML namespace prefixes, attribute order, response order and property order are ignored,
* iCalendar/vCard payloads are unfolded, their property lines sorted per component, and volatile
  properties (DTSTAMP, PRODID, REV…) masked.

## Test-only adjustments

`harness/launcher.py` starts etesync-dav with the minimum time between syncs (30s) set to 0, so
changes made directly on the etebase server show up without waiting (timing only, no behaviour
change).

`harness/etebase_test_settings.py` runs the etebase server from an unmodified checkout (or the
Docker image) with signups allowed, all data in one directory, and SQLite in WAL mode for
parallel signups.

etesync-dav only assigns hrefs to items created by other clients while listing a collection, and
answers its first requests before the initial sync finishes. Tests therefore list a collection
before fetching from it (as real clients do), and wait for the initial sync after adding a user.
Both are documented in the helpers (`common::wait_and_fetch`, `TestUser::wait_synced`).
