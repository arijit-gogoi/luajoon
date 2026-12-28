//! What `tests/openresty/prefetch.joon` answers to a browser that loads pages before a click, for
//! `serve.rs` and `openresty.rs`. `page.js` plays the visitor, for `browser.rs`.

use std::io::{Read, Write};
use std::net::TcpStream;

fn ask(port: u16, request: &str, headers: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    write!(
        s,
        "{request} HTTP/1.1\r\nHost: writers.localhost\r\n{headers}Connection: close\r\nContent-Length: 0\r\n\r\n"
    )
    .expect("send");
    let mut out = String::new();
    s.read_to_string(&mut out).expect("a response");
    out
}

const EARLY: &str = "Sec-Purpose: prefetch\r\nSec-Fetch-Dest: document\r\n";
const CLEAR: &str = "clear-site-data: \"prefetchcache\"\r\n";

pub fn guards(port: u16) {
    let early = |path: &str| ask(port, &format!("GET {path}"), EARLY);
    let expect = |path: &str, answer: &str, status: u16, wanted: &str| {
        let good = answer.starts_with(&format!("HTTP/1.1 {status} ")) && answer.contains(wanted);
        assert!(good, "{path}: no {status}, {wanted}: {answer}");
    };
    const REFUSED: &str = "\r\n\r\nThis page can't be loaded early.\n";
    for path in ["/posts/tea", "/posts/tea?page=2", "/numbers/7", "/prices/1.5", "/files/a/b"] {
        let got = early(path);
        expect(path, &got, 200, "");
        // It mustn't make the browser forget what it has just loaded.
        assert!(!got.to_lowercase().contains("clear-site-data"), "{got}");
    }
    // Unmarked, a line that fits better, a cookie that the compiler didn't see, and no page at all.
    for path in ["/", "/plain", "/posts/new", "/hidden", "/clears", "/stream", "/logout-by-link", "/nothing"] {
        let got = early(path);
        expect(path, &got, 403, REFUSED);
        let headers = got.to_lowercase();
        assert!(!headers.contains("set-cookie") && headers.contains("cache-control: no-store"), "{got}");
    }
    expect("/away", &early("/away"), 303, "");
    // Not over https or from this computer, browsers leave out what it is for.
    expect("/plain", &ask(port, "GET /plain", "Sec-Purpose: prefetch;anonymous-client-ip\r\n"), 403, REFUSED);
    expect("/plain", &ask(port, "GET /plain", "Sec-Purpose: prefetch;prerender\r\n"), 403, REFUSED);
    // A page that loads a file of its own.
    expect("/plain", &ask(port, "GET /plain", "Sec-Purpose: prefetch\r\nSec-Fetch-Dest: empty\r\n"), 200, "plain");
    expect("/hidden", &ask(port, "GET /hidden", ""), 200, "hidden");

    let headers = |request: &str| ask(port, request, "").to_lowercase();
    for request in ["POST /save", "POST /login", "GET /logout-by-link", "POST /nothing"] {
        assert!(headers(request).contains(CLEAR), "{request}: {}", headers(request));
    }
    let forgets = ask(port, "GET /posts/tea", "LuaJoon-Forget: yes\r\n").to_lowercase();
    assert!(forgets.starts_with("http/1.1 204") && forgets.contains(CLEAR), "{forgets}");
    assert!(headers("GET /clears").contains("clear-site-data: \"cache\", \"prefetchcache\"\r\n"));
    for request in ["GET /plain", "GET /posts/tea"] {
        assert!(!headers(request).contains("clear-site-data"), "{request}");
    }
}
