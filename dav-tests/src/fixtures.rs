//! Test data. `fixtures/radicale/` is Radicale's own test data (GPL-3.0-or-later, see
//! fixtures/radicale/README.md); `fixtures/etesync/` is ours.

use crate::config::crate_dir;

/// Read `fixtures/<path>`.
#[track_caller]
pub fn fixture(path: &str) -> String {
    let full = crate_dir().join("fixtures").join(path);
    std::fs::read_to_string(&full)
        .unwrap_or_else(|e| panic!("reading fixture {}: {e}", full.display()))
}

/// Read a Radicale fixture (`fixtures/radicale/<name>`).
#[track_caller]
pub fn radicale(name: &str) -> String {
    fixture(&format!("radicale/{name}"))
}

/// Extract the UID of the first component in an iCalendar/vCard text.
pub fn uid_of(text: &str) -> Option<String> {
    unfold(text).lines().find_map(|l| {
        let (name, value) = l.split_once(':')?;
        (name.split(';').next()?.eq_ignore_ascii_case("UID")).then(|| value.trim().to_owned())
    })
}

/// Undo RFC 5545/6350 line folding.
pub fn unfold(text: &str) -> String {
    text.replace("\r\n ", "")
        .replace("\r\n\t", "")
        .replace("\n ", "")
        .replace("\n\t", "")
}

/// Values of every property `name` (case-insensitive, parameters ignored) in unfolded text.
pub fn prop_values(text: &str, name: &str) -> Vec<String> {
    unfold(text)
        .lines()
        .filter_map(|l| {
            let (n, v) = l.split_once(':')?;
            n.split(';')
                .next()?
                .eq_ignore_ascii_case(name)
                .then(|| v.trim_end_matches('\r').to_owned())
        })
        .collect()
}

/// Full property lines (`NAME;PARAMS:VALUE`) for `name` in unfolded text.
pub fn prop_lines(text: &str, name: &str) -> Vec<String> {
    unfold(text)
        .lines()
        .filter(|l| {
            l.split([':', ';'])
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
        .map(|l| l.trim_end_matches('\r').to_owned())
        .collect()
}
