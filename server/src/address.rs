//! Reads the address of a request, the way nginx does.

/// More parameters than this are left out.
const MAX_PARAMETERS: usize = 100;

fn hex(byte: u8) -> Option<u8> {
    char::from(byte).to_digit(16).map(|d| d as u8)
}

/// Replace `%41` by `A`. Gives the place of each `%` without two digits to `broken`.
fn decode(text: &[u8], plus: bool, mut broken: impl FnMut()) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let digits = (text.get(at + 1).copied().and_then(hex), text.get(at + 2).copied().and_then(hex));
        match (text[at], digits) {
            (b'%', (Some(high), Some(low))) => {
                out.push(high * 16 + low);
                at += 2;
            }
            (b'%', _) => {
                broken();
                out.push(b'%');
            }
            (b'+', _) if plus => out.push(b' '),
            (byte, _) => out.push(byte),
        }
        at += 1;
    }
    out
}

/// A value from an address, with `%41` for `A`.
pub fn unescape(text: &str) -> String {
    String::from_utf8_lossy(&decode(text.as_bytes(), false, || {})).to_string()
}

/// The path and the query of what follows the method, as they were sent.
pub fn split(target: &str) -> (&str, &str) {
    let target = target.split('#').next().unwrap_or_default();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    // The whole address, as proxies get it.
    let path = match path.split_once("://") {
        Some((scheme, rest)) if !scheme.contains('/') => rest.find('/').map_or("/", |at| &rest[at..]),
        _ => path,
    };
    (path, query)
}

/// The path with `%41`, `//`, `.` and `..` worked out. None if it is broken, or leads
/// out of the root.
pub fn path(raw: &str) -> Option<Vec<u8>> {
    let mut whole = true;
    let plain = decode(raw.as_bytes(), false, || whole = false);
    if !whole || plain.first() != Some(&b'/') || plain.contains(&0) {
        return None;
    }
    let mut parts: Vec<&[u8]> = Vec::new();
    let mut open = false;
    for part in plain[1..].split(|b| *b == b'/') {
        // Whether the path ends with `/`.
        open = matches!(part, b"" | b"." | b"..");
        match part {
            b"" | b"." => {}
            b".." => drop(parts.pop()?),
            part => parts.push(part),
        }
    }
    let mut out = Vec::with_capacity(plain.len());
    for part in &parts {
        out.push(b'/');
        out.extend_from_slice(part);
    }
    if open || parts.is_empty() {
        out.push(b'/');
    }
    Some(out)
}

/// The parameters after the `?`. For one sent more than once, the first.
pub fn query(text: &str) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut out: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    for part in text.split('&').filter(|p| !p.is_empty()).take(MAX_PARAMETERS) {
        let (name, value) = part.split_once('=').unwrap_or((part, ""));
        let name = decode(name.as_bytes(), true, || ());
        if !name.is_empty() && !out.iter().any(|(n, _)| *n == name) {
            out.push((name, decode(value.as_bytes(), true, || ())));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_targets() {
        for (target, parts) in [
            ("/a?b=c?d", ("/a", "b=c?d")),
            ("/a#b?c", ("/a", "")),
            ("/a?b#c", ("/a", "b")),
            ("http://h/a%zz?b", ("/a%zz", "b")),
            ("http://h?b", ("/", "b")),
            ("/a?to=http://h/c", ("/a", "to=http://h/c")),
            ("/a://b/c", ("/a://b/c", "")),
            ("*", ("*", "")),
        ] {
            assert_eq!(split(target), parts, "{target}");
        }
    }

    #[test]
    fn reads_paths() {
        for (raw, plain) in [
            ("/", "/"),
            ("/a%20b", "/a b"),
            ("/a//b/", "/a/b/"),
            ("/a/./b/../c", "/a/c"),
            ("/a/..", "/"),
            ("/a/b/%2e%2E/c", "/a/c"),
            ("/a%2Fb", "/a/b"),
            ("/a+b", "/a+b"),
        ] {
            assert_eq!(path(raw).as_deref(), Some(plain.as_bytes()), "{raw}");
        }
        for raw in ["", "a", "*", "/..", "/a/../../b", "/%2e%2e/x", "/%", "/%4", "/%zz", "/a%00b"] {
            assert_eq!(path(raw), None, "{raw}");
        }
    }

    #[test]
    fn reads_queries() {
        let read = |text| -> Vec<(String, String)> {
            let text8 = |b: Vec<u8>| String::from_utf8(b).expect("text");
            query(text).into_iter().map(|(n, v)| (text8(n), text8(v))).collect()
        };
        let pair = |n: &str, v: &str| (n.to_string(), v.to_string());
        assert_eq!(read("x=1&x=2&flag&y=%C3%A9"), [pair("x", "1"), pair("flag", ""), pair("y", "é")]);
        assert_eq!(read("a+b=c+d&&=x&z=1=2&p=50%"), [pair("a b", "c d"), pair("z", "1=2"), pair("p", "50%")]);
        assert_eq!(read(&"a&b&".repeat(500)).len(), 2);
    }
}
