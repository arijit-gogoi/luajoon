//! Connections to other servers, for `luajoon.http` and `luajoon.redis`. The results are
//! those of nginx's sockets, which the runtime uses in OpenResty.

use std::collections::HashMap;
use std::future::Future;
use std::io::ErrorKind;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;

use crate::engine::Done;

/// How long the other server can be silent.
const PATIENCE: Duration = Duration::from_secs(60);
/// How long unused connections are kept, and how many to one server.
const IDLE: Duration = Duration::from_secs(60);
const MAX_IDLE: usize = 30;

enum Stream {
    Plain(TcpStream),
    Secure(Box<TlsStream<TcpStream>>),
}

macro_rules! either {
    ($self:ident, $s:ident => $body:expr) => {
        match $self.get_mut() {
            Stream::Plain($s) => $body,
            Stream::Secure($s) => $body,
        }
    };
}

impl AsyncRead for Stream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        either!(self, s => Pin::new(s).poll_read(cx, buf))
    }
}

impl AsyncWrite for Stream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        either!(self, s => Pin::new(s).poll_write(cx, buf))
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        either!(self, s => Pin::new(s).poll_flush(cx))
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        either!(self, s => Pin::new(s).poll_shutdown(cx))
    }
}

/// An open connection. What was read too far stays in it.
pub struct Connection(BufReader<Stream>);

impl Connection {
    /// Whether the other server still has it open, and hasn't said anything unasked.
    fn quiet(&self) -> bool {
        let tcp = match self.0.get_ref() {
            Stream::Plain(s) => s,
            Stream::Secure(s) => s.get_ref().0,
        };
        self.0.buffer().is_empty() && matches!(tcp.try_read(&mut [0; 1]), Err(e) if e.kind() == ErrorKind::WouldBlock)
    }
}

/// Where a connection is while nothing uses it. What uses it takes it out, so whoever
/// stops that also closes the connection.
pub type Place = Arc<Mutex<Option<Connection>>>;

pub fn take(place: &Place) -> Option<Connection> {
    place.lock().unwrap_or_else(|e| e.into_inner()).take()
}

fn put(place: &Place, connection: Connection) {
    *place.lock().unwrap_or_else(|e| e.into_inner()) = Some(connection);
}

/// Unused connections, by what they can be used for. All Luas share them.
#[derive(Default)]
pub struct Pool(Mutex<HashMap<String, Vec<(Connection, Instant)>>>);

impl Pool {
    pub fn keep(&self, key: String, connection: Connection) {
        let mut pool = self.0.lock().unwrap_or_else(|e| e.into_inner());
        for all in pool.values_mut() {
            all.retain(|(_, since)| since.elapsed() < IDLE);
        }
        pool.retain(|_, all| !all.is_empty());
        let all = pool.entry(key).or_default();
        if all.len() >= MAX_IDLE {
            all.remove(0);
        }
        all.push((connection, Instant::now()));
    }

    pub fn find(&self, key: &str) -> Option<Connection> {
        let mut pool = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let all = pool.get_mut(key)?;
        while let Some((connection, since)) = all.pop() {
            if since.elapsed() < IDLE && connection.quiet() {
                return Some(connection);
            }
        }
        None
    }
}

fn describe(e: &std::io::Error) -> String {
    match e.kind() {
        ErrorKind::ConnectionRefused => "connection refused".into(),
        ErrorKind::ConnectionReset => "connection reset by peer".into(),
        ErrorKind::BrokenPipe | ErrorKind::UnexpectedEof => "closed".into(),
        ErrorKind::TimedOut => "timeout".into(),
        _ => e.to_string(),
    }
}

/// Wait for something, but not forever.
async fn patiently<T>(what: impl Future<Output = std::io::Result<T>>) -> Result<T, String> {
    match timeout(PATIENCE, what).await {
        Ok(result) => result.map_err(|e| describe(&e)),
        Err(_) => Err("timeout".into()),
    }
}

pub async fn connect(host: String, port: u16, place: Place) -> Done {
    let name = host.trim_start_matches('[').trim_end_matches(']');
    match patiently(TcpStream::connect((name, port))).await {
        Ok(tcp) => {
            let _ = tcp.set_nodelay(true);
            put(&place, Connection(BufReader::new(Stream::Plain(tcp))));
            Done::Nothing
        }
        Err(problem) => Done::Problem(problem, None),
    }
}

/// The certificates that this computer trusts.
fn trusted() -> Result<Arc<ClientConfig>, String> {
    static CONFIG: OnceLock<Result<Arc<ClientConfig>, String>> = OnceLock::new();
    let load = || {
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        if roots.is_empty() {
            return Err("this computer has no list of trusted certificates".into());
        }
        let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?;
        Ok(Arc::new(config.with_root_certificates(roots).with_no_client_auth()))
    };
    CONFIG.get_or_init(load).clone()
}

pub async fn secure(connection: Option<Connection>, host: String, place: Place) -> Done {
    let Some(Connection(reader)) = connection else { return Done::Problem("closed".into(), None) };
    if !reader.buffer().is_empty() {
        // Anyone could have put that there.
        return Done::Problem("the server said something before the encryption".into(), None);
    }
    let Stream::Plain(tcp) = reader.into_inner() else { return Done::Problem("already secure".into(), None) };
    let name = host.trim_start_matches('[').trim_end_matches(']').to_string();
    let start = async {
        let name = ServerName::try_from(name).map_err(|e| e.to_string())?;
        // Reading the certificates takes a moment.
        let config = tokio::task::spawn_blocking(trusted).await.map_err(|e| e.to_string())??;
        patiently(TlsConnector::from(config).connect(name, tcp)).await
    };
    match start.await {
        Ok(stream) => {
            put(&place, Connection(BufReader::new(Stream::Secure(Box::new(stream)))));
            Done::Nothing
        }
        Err(problem) => Done::Problem(problem, None),
    }
}

pub async fn send(connection: Option<Connection>, text: Vec<u8>, place: Place) -> Done {
    let Some(mut c) = connection else { return Done::Problem("closed".into(), None) };
    // In parts, so that a slow server only has to take one of them in time.
    for part in text.chunks(65536) {
        if let Err(problem) = patiently(c.0.write_all(part)).await {
            return Done::Problem(problem, None);
        }
    }
    if let Err(problem) = patiently(c.0.flush()).await {
        return Done::Problem(problem, None);
    }
    put(&place, c);
    Done::Nothing
}

/// How much to receive.
pub enum Amount {
    Line,
    Everything,
    Bytes(usize),
}

pub async fn receive(connection: Option<Connection>, amount: Amount, place: Place) -> Done {
    let Some(mut c) = connection else { return Done::Problem("closed".into(), None) };
    let mut out = Vec::new();
    let problem = loop {
        let missing = match amount {
            Amount::Bytes(n) if out.len() == n => break None,
            Amount::Bytes(n) => n - out.len(),
            _ => usize::MAX,
        };
        let got = match amount {
            Amount::Line => {
                patiently(async {
                    let part = c.0.fill_buf().await?;
                    let end = part.iter().position(|b| *b == b'\n').map(|at| at + 1);
                    let n = end.unwrap_or(part.len());
                    out.extend_from_slice(&part[..n]);
                    c.0.consume(n);
                    Ok((n, end.is_some()))
                })
                .await
            }
            _ => patiently(async { Ok(((&mut c.0).take(missing as u64).read_buf(&mut out).await?, false)) }).await,
        };
        match got {
            Err(problem) => break Some(problem),
            Ok((_, true)) => break None,
            Ok((0, _)) if matches!(amount, Amount::Everything) => break None,
            Ok((0, _)) => break Some("closed".to_string()),
            Ok(_) => {}
        }
    };
    if let Some(problem) = problem {
        return Done::Problem(problem, Some(out));
    }
    if let Amount::Line = amount {
        out.pop();
        out.retain(|b| *b != b'\r');
    }
    put(&place, c);
    Done::Text(out)
}
