//! Compare the legacy and Rust implementations on the same workload.
//!
//!     cargo build --release -p etesync-dav
//!     cd dav-tests && ETESYNC_DAV_BIN=../target/release/etesync-dav cargo run --release --example bench
//!
//! Each implementation gets its own instance and user with a calendar of N events (default
//! 500, `BENCH_ITEMS`), then common client operations are timed (median of several runs).

use std::time::{Duration, Instant};

use etesync_dav_tests::*;

const RUNS: usize = 7;

fn event(i: usize) -> String {
    let day = 1 + (i % 28);
    let month = 1 + (i / 28) % 12;
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//bench//EN\r\nBEGIN:VEVENT\r\nUID:bench-{i}\r\nDTSTAMP:20240101T000000Z\r\nDTSTART:2024{month:02}{day:02}T100000Z\r\nDTEND:2024{month:02}{day:02}T110000Z\r\nSUMMARY:Event number {i}\r\nDESCRIPTION:Some description text for event {i}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}

fn median(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

async fn time<F, Fut>(f: F) -> Duration
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let mut v = Vec::new();
    for _ in 0..RUNS {
        let t = Instant::now();
        f().await;
        v.push(t.elapsed());
    }
    median(v)
}

fn rss_kb(pid: u32) -> Option<u64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status
        .lines()
        .find(|l| l.starts_with("VmRSS:"))?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

struct Row {
    name: &'static str,
    values: Vec<String>,
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let n: usize = std::env::var("BENCH_ITEMS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(500);
    let env = env().await;
    let mut rows: Vec<Row> = vec![
        Row {
            name: "startup (process start → listening)",
            values: vec![],
        },
        Row {
            name: "PROPFIND depth 1 (etags of all items)",
            values: vec![],
        },
        Row {
            name: "calendar-multiget (all items)",
            values: vec![],
        },
        Row {
            name: "calendar-query (one month, with data)",
            values: vec![],
        },
        Row {
            name: "sync-collection (initial)",
            values: vec![],
        },
        Row {
            name: "PUT (update one item, sequential)",
            values: vec![],
        },
        Row {
            name: "memory after the run (RSS)",
            values: vec![],
        },
    ];
    let mut names = Vec::new();
    for target in [Target::Legacy, Target::Rust] {
        if !env.has_target(target) {
            eprintln!("skipping {} (not available)", target.name());
            continue;
        }
        names.push(target.name());
        let t = Instant::now();
        let inst = env.instance_of(target).await;
        rows[0]
            .values
            .push(format!("{:.2}s", t.elapsed().as_secs_f64()));
        let user = inst.new_user().await;
        let col = user.calendar();
        eprintln!("[{}] loading {n} events…", target.name());
        for i in 0..n {
            let r = user
                .dav
                .put(&user.item_path(&col, &format!("bench-{i}.ics")), &event(i))
                .await;
            assert!(
                r.status == 201 || r.status == 204,
                "PUT {}: {}",
                r.status,
                r.body
            );
        }
        // Measure with the real sync timing (the test harness syncs on every request).
        inst.set_env("ETESYNC_TEST_SYNC_MINIMUM", Some("30"));
        inst.restart().await;
        user.wait_synced().await;
        let col_path = user.col_path(&col);
        let hrefs: Vec<String> = (0..n)
            .map(|i| user.item_path(&col, &format!("bench-{i}.ics")))
            .collect();
        let multiget = {
            let h: String = hrefs
                .iter()
                .map(|h| format!("<D:href>{h}</D:href>"))
                .collect();
            format!(
                r#"<?xml version="1.0"?><C:calendar-multiget xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav"><D:prop><D:getetag/><C:calendar-data/></D:prop>{h}</C:calendar-multiget>"#
            )
        };
        let query = r#"<?xml version="1.0"?><C:calendar-query xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav"><D:prop><D:getetag/><C:calendar-data/></D:prop><C:filter><C:comp-filter name="VCALENDAR"><C:comp-filter name="VEVENT"><C:time-range start="20240301T000000Z" end="20240401T000000Z"/></C:comp-filter></C:comp-filter></C:filter></C:calendar-query>"#;
        let sync = r#"<?xml version="1.0"?><D:sync-collection xmlns:D="DAV:"><D:sync-level>1</D:sync-level><D:prop><D:getetag/></D:prop><D:sync-token/></D:sync-collection>"#;
        // Warm up.
        let ms = user
            .dav
            .propfind_props(&col_path, "1", &[(NS_DAV, "getetag")])
            .await
            .multistatus();
        assert_eq!(ms.responses.len(), n + 1);
        let fmt = |d: Duration| format!("{:.1} ms", d.as_secs_f64() * 1000.0);
        rows[1].values.push(fmt(time(|| async {
            user.dav
                .propfind_props(&col_path, "1", &[(NS_DAV, "getetag")])
                .await
                .multistatus();
        })
        .await));
        rows[2].values.push(fmt(time(|| async {
            assert_eq!(
                user.dav
                    .report(&col_path, "1", &multiget)
                    .await
                    .multistatus()
                    .responses
                    .len(),
                n
            );
        })
        .await));
        rows[3].values.push(fmt(time(|| async {
            user.dav.report(&col_path, "1", query).await.multistatus();
        })
        .await));
        let sync_resp = user.dav.report(&col_path, "1", sync).await;
        rows[4].values.push(
            if sync_resp.status == 207 && sync_resp.body.contains("sync-token>http") {
                fmt(time(|| async {
                    user.dav.report(&col_path, "1", sync).await;
                })
                .await)
            } else {
                "unsupported".into()
            },
        );
        let path = &hrefs[0];
        let counter = std::sync::atomic::AtomicUsize::new(0);
        rows[5].values.push(fmt(time(|| async {
            let i = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let body = event(0).replace("Event number 0", &format!("Updated {i}"));
            let r = user.dav.put(path, &body).await;
            assert!(r.status == 201 || r.status == 204);
        })
        .await));
        rows[6].values.push(
            inst.pid()
                .and_then(rss_kb)
                .map(|kb| format!("{:.0} MB", kb as f64 / 1024.0))
                .unwrap_or_else(|| "?".into()),
        );
    }
    println!(
        "\n{n} events in one calendar; median of {RUNS} runs; same machine, same local etebase server; default sync timing.\n"
    );
    println!("| | {} |", names.join(" | "));
    println!("|---|{}", "---|".repeat(names.len()));
    for r in rows {
        println!("| {} | {} |", r.name, r.values.join(" | "));
    }
}
