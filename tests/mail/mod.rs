//! A mail server, and what `tests/openresty/mail.joon` should do with it, for serve.rs and
//! openresty.rs.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct MailServer {
    server: Child,
    pub port: u16,
    heard: Arc<Mutex<Vec<String>>>,
}

impl MailServer {
    /// `mode` is "plain", "starttls", "early" or "tls". All but the first need `cert.pem` and `key.pem` in `dir`.
    /// Gives nothing if there is no Python.
    pub fn start(mode: &str, dir: &Path) -> Option<MailServer> {
        let server = Command::new("python3")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mail/server.py"))
            .args([mode, "cert.pem", "key.pem"])
            .current_dir(dir)
            .stdout(Stdio::piped())
            .spawn();
        let Ok(mut server) = server else {
            eprintln!("skipped: python3 isn't installed");
            return None;
        };
        let mut lines = BufReader::new(server.stdout.take().expect("stdout")).lines().map_while(Result::ok);
        let port = lines.next().and_then(|l| l.parse().ok()).expect("the mail server's port");
        let heard = Arc::new(Mutex::new(Vec::new()));
        let kept = heard.clone();
        std::thread::spawn(move || lines.for_each(|l| kept.lock().expect("the lines").push(l)));
        Some(MailServer { server, port, heard })
    }

    /// What it has heard since the last time, once that ends with `last`.
    #[track_caller]
    fn take(&self, last: &str) -> String {
        let begin = Instant::now();
        loop {
            let mut heard = self.heard.lock().expect("the lines");
            if heard.last().is_some_and(|l| l.ends_with(last)) {
                return std::mem::take(&mut *heard).join("\n");
            }
            assert!(begin.elapsed() < Duration::from_secs(5), "no `{last}` in: {heard:#?}");
            drop(heard);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for MailServer {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

/// Make `cert.pem` for this address, and its key. False if there is no OpenSSL.
pub fn certificate(dir: &Path, alt: &str) -> bool {
    Command::new("openssl")
        .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=x"])
        // Otherwise it is one that makes others, which no server may have.
        .args(["-addext", "basicConstraints=critical,CA:FALSE", "-addext", &format!("subjectAltName={alt}")])
        .args(["-keyout", "key.pem", "-out", "cert.pem"])
        .current_dir(dir)
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Sending without encryption. `get` asks the app for a path, and gives the whole answer.
pub fn sends(mail: &MailServer, get: impl Fn(&str) -> String) {
    let port = mail.port;
    let ask = |query: &str, wanted: &str| {
        let answer = get(&format!("/send?url=smtp://127.0.0.1:{port}{query}"));
        assert!(answer.ends_with(&format!("\r\n\r\n{wanted}")), "{query}: {answer}");
    };
    // Only the dot that this adds is taken away on the other side.
    ask("&text=.%0Aa%0A..b%0A", "sent");
    let heard = mail.take("> .");
    let start = "1 EHLO notes.example\n1 MAIL FROM:<site@notes.example>\n1 RCPT TO:<zoe@example.com>\n\
                 1 RCPT TO:<c@example.com>\n1 RCPT TO:<b@example.com>\n1 DATA\n1 > Date: ";
    assert!(heard.starts_with(start), "{heard}");
    assert!(heard.contains("\n1 > To: =?UTF-8?B?Wm/Dqw==?= <zoe@example.com>\n1 > Cc: c@example.com\n"), "{heard}");
    assert!(!heard.contains("Bcc") && !heard.contains("> <b@"), "{heard}");
    assert!(heard.contains("\n1 > ..\n1 > a\n1 > ...b\n1 > \n"), "{heard}");
    assert!(heard.contains("=3D\"https://notes.example/notes/1\">"), "{heard}");

    // Nobody gets a mail that isn't for everyone, and the connection stays good.
    ask("&to=gone@x.y", "the mail server refused someone it is for: 550 5.1.1 nobody 5.1.1 here (final: true)");
    let heard = mail.take("RSET");
    assert_eq!(heard, "1 RSET\n1 MAIL FROM:<site@notes.example>\n1 RCPT TO:<gone@x.y>\n1 RSET");
    ask("&to=later@x.y", "the mail server refused someone it is for: 451 try again (final: false)");
    ask("&from=stranger@x.y", "the mail server refused the sender: 553 who? (final: false)");
    ask("&subject=SPAM", "the mail server refused the mail: 554 no thanks (final: true)");
    let heard = mail.take("RSET");
    assert!(heard.lines().all(|l| l.starts_with("1 ")), "{heard}");
    ask("&subject=HANGUP", "closed (final: false)");
    // The server ends the next connection by itself, so there has to be another one.
    ask("&subject=ONLY%20ONE", "sent");
    ask("", "sent");
    let heard = mail.take("> .");
    assert!(heard.contains("\n2 EHLO") && heard.contains("\n3 EHLO"), "{heard}");
    let many = get(&format!("/many?url=smtp://127.0.0.1:{port}"));
    assert!(many.ends_with("sent sent sent sent sent"), "{many}");

    ask("?tls=yes", "the mail server offers no encryption; if that is right, put `?tls=no` at the end of its address (final: false)");
    let refused = get("/send?url=smtp://127.0.0.1:1");
    assert!(refused.contains("can't connect to 127.0.0.1:1: connection refused (final: false)"), "{refused}");
}

/// Sending with encryption and a password.
pub fn logs_in(mail: &MailServer, address: &str, get: impl Fn(&str) -> String) {
    let port = mail.port;
    let ask = |login: &str, query: &str, wanted: &str| {
        let answer = get(&format!("/send?url={}{login}@127.0.0.1:{port}{query}", address));
        assert!(answer.contains(&format!("\r\n\r\n{wanted}")), "{login}{query}: {answer}");
    };
    ask("ann:p:ss%252Fword", "?tls=yes", "sent");
    let heard = mail.take("> .");
    if address == "smtp://" {
        assert!(heard.starts_with("1 EHLO notes.example\n1 STARTTLS\n1 EHLO notes.example\n1 AUTH PLAIN "), "{heard}");
    } else {
        assert!(heard.starts_with("1 EHLO notes.example\n1 AUTH PLAIN "), "{heard}");
    }
    // The connection is only for who has the same password.
    ask("ann:p:ss%252Fword", "?tls=yes", "sent");
    assert!(mail.take("> .").starts_with("1 RSET\n1 MAIL"));
    ask("ann:wrong", "?tls=yes", "the mail server refused the name or password: 535 5.7.8 no (final: false)");
    ask("ann:p:ss%252Fword", "?tls=yes&from=a@login.example", "sent");
}

/// What comes before the encryption could be from anyone, so nobody may believe it.
pub fn refuses_early_answers(mail: &MailServer, get: impl Fn(&str) -> String) {
    let answer = get(&format!("/send?url=smtp://ann:p:ss%252Fword@127.0.0.1:{}?tls=yes", mail.port));
    assert!(answer.contains("said something before the encryption"), "{answer}");
}
