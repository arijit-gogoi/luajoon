//! The options of `luajoon serve`, which programs with the server in them also take.

use std::net::{SocketAddr, ToSocketAddrs};

use crate::{Network, Options};

const ADDRESS: &str = "127.0.0.1:8080";
/// More threads than this are probably a mistake.
const MAX_THREADS: usize = 1024;
/// Megabytes for each dictionary of `luajoon.shared`.
const SHARED: usize = 10;
/// Megabytes for each Lua.
const MEMORY: usize = 512;
/// For one address, both far above what people need, because hundreds of phones can share
/// one. They keep a single computer from taking all there is.
const REQUESTS: u64 = 6000;
const CONNECTIONS: usize = 1000;

pub const OPTIONS: &str = "  --listen <address or port>  Where visitors connect (default: 127.0.0.1:8080)
  --threads <n>               How many Luas answer them (default: one for each core)
  --shared-memory <MB>        The size of each dictionary of `luajoon.shared` (default: 10)
  --memory <MB>               The most that each Lua can hold (default: 512)
  --requests <n>              The most requests a minute from one address, 0 for any (default: 6000)
  --connections <n>           The most connections at once from one address, 0 for any (default: 1000)
  --metrics <address or port> Where to show how many requests, errors and slow pages there were
                              (default: nowhere)
  --proxy <addresses>         Servers in front of this one, whose `X-Forwarded-For` says who the
                              visitor is, such as `127.0.0.1` or `10.0.0.0/8,10.1.2.3`";

/// An address such as `0.0.0.0:8080`, or only a port.
fn address(text: &str) -> Option<SocketAddr> {
    if let Ok(port) = text.parse::<u16>() {
        return Some(SocketAddr::from(([127, 0, 0, 1], port)));
    }
    text.to_socket_addrs().ok()?.next()
}

impl Options {
    /// Gives the options and what else there is. An error says what is wrong with an
    /// option, unless it is unknown.
    pub fn read<'a>(args: &[&'a str]) -> Result<(Options, Vec<&'a str>), Option<String>> {
        let (mut rest, mut listen, mut shared, mut memory) = (Vec::new(), ADDRESS, SHARED, MEMORY);
        let mut luas = std::thread::available_parallelism().map_or(1, |n| n.get());
        let megabytes = |option: &str, size: &str| {
            let fits = |n: &usize| (1..=1024 * 1024).contains(n);
            let wrong = || format!("`{option}` takes a number of megabytes, not `{size}`");
            size.parse().ok().filter(fits).ok_or_else(wrong)
        };
        let (mut requests, mut connections, mut proxies) = (REQUESTS, CONNECTIONS as u64, Vec::new());
        let count = |option: &str, count: &str| {
            let fits = |n: &u64| *n <= 1_000_000_000;
            let wrong = || format!("`{option}` takes a number, or 0 for no limit, not `{count}`");
            count.parse().ok().filter(fits).ok_or_else(wrong)
        };
        let mut metrics = None;
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match *arg {
                "--listen" => listen = args.next().ok_or(None)?,
                "--metrics" => {
                    let place = args.next().ok_or(None)?;
                    let wrong = || format!("`--metrics` takes an address to listen on or a port, not `{place}`");
                    metrics = Some(address(place).ok_or_else(wrong)?);
                }
                "--threads" => {
                    let count = args.next().ok_or(None)?;
                    let fits = |n: &usize| (1..=MAX_THREADS).contains(n);
                    let wrong = || format!("`--threads` takes a number from 1 to {MAX_THREADS}, not `{count}`");
                    luas = count.parse().ok().filter(fits).ok_or_else(wrong)?;
                }
                "--shared-memory" => shared = megabytes(arg, args.next().ok_or(None)?)?,
                "--memory" => memory = megabytes(arg, args.next().ok_or(None)?)?,
                "--requests" => requests = count(arg, args.next().ok_or(None)?)?,
                "--connections" => connections = count(arg, args.next().ok_or(None)?)?,
                "--proxy" => {
                    for one in args.next().ok_or(None)?.split(',') {
                        let wrong =
                            || format!("`--proxy` takes addresses such as `127.0.0.1` or `10.0.0.0/8`, not `{one}`");
                        proxies.push(Network::read(one.trim()).ok_or_else(wrong)?);
                    }
                }
                arg if arg.starts_with('-') => return Err(None),
                arg => rest.push(arg),
            }
        }
        let wrong = || format!("`{listen}` isn't an address to listen on, such as `{ADDRESS}` or `8080`");
        let address = address(listen).ok_or_else(wrong)?;
        let options = Options {
            address,
            shared: shared * 1024 * 1024,
            memory: memory * 1024 * 1024,
            requests: (requests > 0).then_some(requests),
            connections: (connections > 0).then_some(connections as usize),
            proxies,
            metrics,
            luas,
            dev: false,
            mails: Default::default(),
            telemetry: None,
        };
        Ok((options, rest))
    }
}
