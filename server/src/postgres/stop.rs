//! Tells Postgres to stop a statement, and waits until it has.
//!
//! Postgres sends the process of a connection two signals for each request, and the statement can
//! end after the first. The second would then stop whatever runs next on that connection. Postgres
//! hangs up once it has sent both, so this waits for that, which `CancelToken::cancel_query` doesn't.

use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{ready, Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{lookup_host, TcpStream};
use tokio_postgres::config::{Host, LoadBalanceHosts};
use tokio_postgres::tls::MakeTlsConnect;
use tokio_postgres::{CancelToken, Client, Config, Error, Socket};

use super::tls::{Secure, Tls};

pub type Connecting = tokio_postgres::Connection<Socket, Secure<Socket>>;

/// Where a connection went.
#[derive(Clone)]
pub struct Place {
    name: String,
    address: SocketAddr,
}

/// Connect, and say where to, if that can be known: a name can stand for several servers.
pub async fn connect(config: &Config, tls: &Tls) -> Result<(Client, Connecting, Option<Place>), Error> {
    let port = config.get_ports().first().copied().unwrap_or(5432);
    let name = match config.get_hosts() {
        [Host::Tcp(name)] if config.get_load_balance_hosts() == LoadBalanceHosts::Disable => name,
        _ => return elsewhere(config, tls).await,
    };
    let addresses: Vec<SocketAddr> = match config.get_hostaddrs() {
        [] => lookup_host((name.as_str(), port)).await.map(Iterator::collect).unwrap_or_default(),
        [ip] => vec![SocketAddr::new(*ip, port)],
        _ => Vec::new(),
    };
    let mut problem = None;
    for address in addresses {
        let mut one = config.clone();
        if config.get_hostaddrs().is_empty() {
            one.hostaddr(address.ip());
        }
        match one.connect(tls.clone()).await {
            Ok((client, connection)) => {
                return Ok((client, connection, Some(Place { name: name.clone(), address })));
            }
            Err(e) => problem = Some(e),
        }
    }
    match problem {
        Some(e) => Err(e),
        // This says what is wrong with the name.
        None => elsewhere(config, tls).await,
    }
}

async fn elsewhere(config: &Config, tls: &Tls) -> Result<(Client, Connecting, Option<Place>), Error> {
    let (client, connection) = config.connect(tls.clone()).await?;
    Ok((client, connection, None))
}

/// What it takes to stop the statement of a connection.
pub struct Stopper {
    pub token: CancelToken,
    pub tls: Tls,
    pub place: Option<Place>,
}

impl Stopper {
    /// Ask for it. Says whether Postgres is done with the request, so that the next statement is safe.
    pub async fn stop(&self) -> bool {
        let Some(Place { name, address }) = &self.place else {
            let _ = self.token.cancel_query(self.tls.clone()).await;
            return false;
        };
        let Ok(stream) = TcpStream::connect(address).await else { return false };
        let Ok(tls) = MakeTlsConnect::<Patient>::make_tls_connect(&mut self.tls.clone(), name) else { return false };
        self.token.cancel_query_raw(Patient(stream), tls).await.is_ok()
    }
}

/// A connection whose shutdown ends only when the other side has hung up too.
struct Patient(TcpStream);

impl AsyncRead for Patient {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl AsyncWrite for Patient {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        // Shutting down a second time does nothing.
        let _ = ready!(Pin::new(&mut self.0).poll_shutdown(cx));
        loop {
            let mut rest = [0; 256];
            let mut buf = ReadBuf::new(&mut rest);
            match ready!(Pin::new(&mut self.0).poll_read(cx, &mut buf)) {
                Ok(()) if !buf.filled().is_empty() => {}
                // It may also hang up without reading everything, which is an error here.
                _ => return Poll::Ready(Ok(())),
            }
        }
    }
}
