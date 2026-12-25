//! The options of `luajoon serve`, which programs with the server in them also take.

use std::net::{SocketAddr, ToSocketAddrs};

use crate::Options;

const ADDRESS: &str = "127.0.0.1:8080";
/// More threads than this are probably a mistake.
const MAX_THREADS: usize = 1024;
/// Megabytes for each dictionary of `luajoon.shared`.
const SHARED: usize = 10;
/// Megabytes for each Lua.
const MEMORY: usize = 512;

pub const OPTIONS: &str = "  --listen <address or port>  Where visitors connect (default: 127.0.0.1:8080)
  --threads <n>               How many Luas answer them (default: one for each core)
  --shared-memory <MB>        The size of each dictionary of `luajoon.shared` (default: 10)
  --memory <MB>               The most that each Lua can hold (default: 512)";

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
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match *arg {
                "--listen" => listen = args.next().ok_or(None)?,
                "--threads" => {
                    let count = args.next().ok_or(None)?;
                    let fits = |n: &usize| (1..=MAX_THREADS).contains(n);
                    let wrong = || format!("`--threads` takes a number from 1 to {MAX_THREADS}, not `{count}`");
                    luas = count.parse().ok().filter(fits).ok_or_else(wrong)?;
                }
                "--shared-memory" => shared = megabytes(arg, args.next().ok_or(None)?)?,
                "--memory" => memory = megabytes(arg, args.next().ok_or(None)?)?,
                arg if arg.starts_with('-') => return Err(None),
                arg => rest.push(arg),
            }
        }
        let wrong = || format!("`{listen}` isn't an address to listen on, such as `{ADDRESS}` or `8080`");
        let address = address(listen).ok_or_else(wrong)?;
        Ok((Options { address, shared: shared * 1024 * 1024, memory: memory * 1024 * 1024, luas }, rest))
    }
}
