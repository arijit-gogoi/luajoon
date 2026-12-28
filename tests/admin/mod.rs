//! Logs in to the admin pages of `tests/openresty/admin.joon`, for `serve.rs` and `openresty.rs`.
//! Every core, or every worker of nginx, has to know who is logged in.

use std::io::{Read, Write};
use std::net::TcpStream;

fn ask(port: u16, file: &str, request: &str, cookie: &str, body: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    let n = body.len();
    write!(
        s,
        "{request} HTTP/1.1\r\nHost: localhost:{port}\r\nX-File: {file}\r\nCookie: luajoon_admin={cookie}\r\nSec-Fetch-Site: same-origin\r\nConnection: close\r\nContent-Length: {n}\r\n\r\n{body}"
    )
    .expect("send");
    let mut out = String::new();
    s.read_to_string(&mut out).expect("a response");
    out
}

#[track_caller]
fn expect(answer: &str, status: u16, wanted: &str) {
    assert!(
        answer.starts_with(&format!("HTTP/1.1 {status} ")) && answer.contains(wanted),
        "no {status}, {wanted}: {answer}"
    );
}

pub fn logs_in(port: u16, file: &str) {
    let password = "password=correct+horse+battery";
    let ask = |request: &str, cookie: &str, body: &str| ask(port, file, request, cookie, body);
    expect(&ask("GET /admin/table/posts", "", ""), 401, "Password");
    expect(&ask("GET /admin/table/posts", &"0".repeat(64), ""), 401, "Password");
    expect(&ask("POST /admin/table/posts/new", "", "f.title=No"), 401, "nothing was saved");
    expect(&ask("POST /admin/login", "", "password=wrong"), 401, "The password is wrong.");
    let answer = ask("POST /admin/login", "", password);
    expect(&answer, 303, "HttpOnly; SameSite=Strict");
    let cookie = answer.split("luajoon_admin=").nth(1).and_then(|rest| rest.split(';').next()).expect("a cookie");

    expect(
        &ask("POST /admin/table/posts/new", cookie, "f.title=Rain+%26+tea"),
        303,
        "/admin/table/posts/row?is.id=1&done=added",
    );
    std::thread::scope(|s| {
        for _ in 0..30 {
            s.spawn(|| expect(&ask("GET /admin/table/posts", cookie, ""), 200, "Rain &amp; tea"));
        }
    });

    expect(&ask("POST /admin/logout", cookie, ""), 303, "Max-Age=0");
    std::thread::scope(|s| {
        for _ in 0..10 {
            s.spawn(|| expect(&ask("GET /admin/table/posts", cookie, ""), 401, "Password"));
        }
    });
    // The right password is refused too, after five wrong ones.
    for _ in 0..5 {
        expect(&ask("POST /admin/login", "", "password=wrong"), 401, "");
    }
    expect(&ask("POST /admin/login", "", password), 429, "Too many tries.");
}
