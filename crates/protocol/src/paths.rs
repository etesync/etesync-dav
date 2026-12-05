//! Path handling compatible with Radicale (`pathutils`) and Python's `urllib.parse.quote`.
//!
//! Hrefs must be encoded exactly as before: clients identify resources by their href strings.

/// Sanitise a request path: resolve `.`/`..`, collapse slashes, keep a trailing slash, always
/// absolute (Radicale's `sanitize_path`).
pub fn sanitize_path(path: &str) -> String {
    let trailing = path.ends_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    let mut out = String::from("/");
    out.push_str(&parts.join("/"));
    if trailing && !parts.is_empty() {
        out.push('/');
    }
    out
}

/// Path without leading/trailing slashes (Radicale's `strip_path`).
pub fn strip_path(path: &str) -> &str {
    path.trim_matches('/')
}

/// Percent-decode a URL path (UTF-8; invalid sequences are kept literally).
pub fn percent_decode(s: &str) -> String {
    percent_encoding::percent_decode_str(s)
        .decode_utf8_lossy()
        .into_owned()
}

/// Python `urllib.parse.quote(s)` with the default `safe='/'`.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' | b'/' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// An href in a response: base prefix + path, quoted.
pub fn make_href(base_prefix: &str, path: &str) -> String {
    quote(&format!("{base_prefix}{path}"))
}

/// A path component that is safe as a user or collection name.
pub fn is_safe_component(s: &str) -> bool {
    !s.is_empty() && s != "." && s != ".." && !s.contains('/') && !s.contains('\0')
}

/// The parsed location of a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Root,
    Principal {
        user: String,
    },
    Collection {
        user: String,
        col: String,
    },
    Item {
        user: String,
        col: String,
        href: String,
    },
}

/// Parse a sanitised path. Like legacy etesync-dav, extra segments below an item are joined with
/// "," (UIDs containing "/"), and a trailing slash below a collection refers to the collection.
pub fn parse_target(path: &str) -> Target {
    let stripped = strip_path(path);
    if stripped.is_empty() {
        return Target::Root;
    }
    let mut parts = stripped.splitn(3, '/');
    let user = parts.next().unwrap().to_owned();
    let Some(col) = parts.next() else {
        return Target::Principal { user };
    };
    let col = col.to_owned();
    match parts.next() {
        None => Target::Collection { user, col },
        Some(_) if path.ends_with('/') => Target::Collection { user, col },
        Some(rest) => Target::Item {
            user,
            col,
            href: rest.replace('/', ","),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize() {
        assert_eq!(sanitize_path(""), "/");
        assert_eq!(sanitize_path("//a//b/"), "/a/b/");
        assert_eq!(sanitize_path("/a/../../b"), "/b");
        assert_eq!(sanitize_path("/a/./b/.."), "/a");
        assert_eq!(sanitize_path("/.well-known/caldav"), "/.well-known/caldav");
    }

    #[test]
    fn python_quote() {
        assert_eq!(
            quote("/user/col/with space.ics"),
            "/user/col/with%20space.ics"
        );
        assert_eq!(
            quote("/u/c/ümlaut@x,y+z:a.ics"),
            "/u/c/%C3%BCmlaut%40x%2Cy%2Bz%3Aa.ics"
        );
        assert_eq!(quote("a_b.c-d~e"), "a_b.c-d~e");
    }

    #[test]
    fn targets() {
        assert_eq!(parse_target("/"), Target::Root);
        assert_eq!(parse_target("/u/"), Target::Principal { user: "u".into() });
        assert_eq!(
            parse_target("/u/c/"),
            Target::Collection {
                user: "u".into(),
                col: "c".into()
            }
        );
        assert_eq!(
            parse_target("/u/c/i.ics"),
            Target::Item {
                user: "u".into(),
                col: "c".into(),
                href: "i.ics".into()
            }
        );
        assert_eq!(
            parse_target("/u/c/a/b.ics"),
            Target::Item {
                user: "u".into(),
                col: "c".into(),
                href: "a,b.ics".into()
            }
        );
        assert_eq!(
            parse_target("/u/c/a/"),
            Target::Collection {
                user: "u".into(),
                col: "c".into()
            }
        );
    }
}
