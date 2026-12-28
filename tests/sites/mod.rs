//! What `tests/openresty/sites.joon` answers to requests from other websites and over https, for
//! `serve.rs` and `openresty.rs`.

use std::io::{Read, Write};
use std::net::{TcpStream, UdpSocket};

fn ask(host: &str, port: u16, request: &str, headers: &str) -> String {
    let mut s = TcpStream::connect((host, port)).expect("connect");
    write!(s, "{request} HTTP/1.1\r\nHost: app.example\r\n{headers}Connection: close\r\nContent-Length: 0\r\n\r\n")
        .expect("send");
    let mut out = String::new();
    s.read_to_string(&mut out).expect("a response");
    out
}

#[track_caller]
fn expect(answer: &str, status: u16, wanted: &str) {
    let good = answer.starts_with(&format!("HTTP/1.1 {status} ")) && answer.ends_with(wanted);
    assert!(good, "no {status}, {wanted}: {answer}");
}

pub fn refuses(port: u16) {
    const EVIL: &str = "Sec-Fetch-Site: cross-site\r\nOrigin: https://evil.example\r\n";
    const REFUSED: &str = "\r\n\r\nThis came from another website.\n";
    let ask = |request: &str, headers: &str| ask("127.0.0.1", port, request, headers);
    for method in ["POST", "PUT", "PATCH", "DELETE"] {
        expect(&ask(&format!("{method} /plain"), EVIL), 403, REFUSED);
        expect(&ask(&format!("{method} /plain"), "Origin: https://app.example\r\n"), 200, "plain");
        // Another program, not a browser.
        expect(&ask(&format!("{method} /plain"), ""), 200, "plain");
    }
    expect(&ask("GET /plain", EVIL), 200, "plain");
    expect(&ask("POST /plain", "Origin: https://evil.example\r\n"), 403, REFUSED);
    expect(&ask("POST /plain", "Sec-Fetch-Site: same-site\r\n"), 403, REFUSED);
    const PAY: &str = "Sec-Fetch-Site: cross-site\r\nOrigin: https://pay.example.com\r\n";
    expect(&ask("POST /paid/7", PAY), 200, "paid 7");
    expect(&ask("POST /paid/7", "Sec-Fetch-Site: cross-site\r\nOrigin: https://bank.example.com\r\n"), 200, "paid 7");
    expect(&ask("POST /paid/7", EVIL), 403, REFUSED);
    expect(&ask("POST /paid/7", "Sec-Fetch-Site: cross-site\r\nOrigin: null\r\n"), 403, REFUSED);
    expect(&ask("POST /paid/7", "Sec-Fetch-Site: cross-site\r\n"), 403, REFUSED);
    expect(&ask("POST /plain", PAY), 403, REFUSED);
    // The line that is open is for another method, or for a path that fits another line better.
    expect(&ask("PUT /paid/7", PAY), 403, REFUSED);
    expect(&ask("POST /paid/settings", PAY), 403, REFUSED);
    expect(&ask("POST /paid/settings", ""), 200, "settings");
    expect(&ask("POST /%70aid/7", PAY), 200, "paid 7");
    let near = |origin: &str| ask("POST /ours", &format!("Sec-Fetch-Site: same-site\r\nOrigin: {origin}\r\n"));
    expect(&near("https://ann.writers.example"), 200, "ours");
    expect(&near("https://writers.example"), 200, "ours");
    expect(&near("http://ann.writers.example"), 403, REFUSED);
    expect(&near("null"), 403, REFUSED);
    expect(&ask("POST /plain", "Sec-Fetch-Site: same-site\r\nOrigin: https://ann.writers.example\r\n"), 403, REFUSED);
    // This site has another name than the one that was asked for, `app.example`.
    expect(&ask("GET /who", ""), 200, "nobody");
    expect(&ask("GET /who", ""), 200, "nobody");
}

/// What the log has to say, once for each website.
pub fn logged(log: &str) {
    for text in [
        "which https://evil.example sent. If that is right, write `from \"https://evil.example\"` before the `=>`",
        "which https://ann.writers.example sent. If it is a subdomain of yours, write `from site` before the `=>`",
        "a request came to `app.example`, but the site is at `writers.example`",
    ] {
        assert_eq!(log.matches(text).count(), 1, "{text}: {log}");
    }
}

/// Asks at `host` as a server in front would, for a visitor who came over https.
pub fn secures(port: u16, host: &str, believed: bool) {
    let ask = |headers: &str| ask(host, port, "GET /cookies", headers).to_lowercase();
    const PLAIN: &str = "a=1; path=/; httponly; samesite=lax\r\n";
    let plain = ask("");
    assert!(plain.contains(PLAIN) && plain.ends_with("false"), "{plain}");
    let http = ask("X-Forwarded-For: 203.0.113.5\r\nX-Forwarded-Proto: http\r\n");
    assert!(http.contains(PLAIN) && http.ends_with("false"), "{http}");
    let https = ask("X-Forwarded-For: 203.0.113.5\r\nX-Forwarded-Proto: https\r\n");
    if believed {
        assert!(https.contains("a=1; path=/; httponly; samesite=lax; secure\r\n"), "{https}");
        assert!(https.contains("b=2; path=/; httponly; samesite=lax; secure\r\n"), "{https}");
        assert!(https.ends_with("true"), "{https}");
    } else {
        assert!(https.contains(PLAIN) && https.ends_with("false"), "{https}");
    }
}

/// This computer's address in its network, so that a request seems to come from elsewhere. Nothing is sent.
#[allow(dead_code)]
pub fn own_address() -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    let address = socket.local_addr().ok()?.ip();
    (!address.is_loopback()).then(|| address.to_string())
}
