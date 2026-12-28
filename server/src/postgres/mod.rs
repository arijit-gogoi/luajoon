//! Connections to Postgres, which all Luas share. A statement borrows one for as long as it
//! runs, and a transaction until it ends.
//!
//! - `tls.rs` makes them secure.
//! - `stop.rs` stops a statement.
//! - `listen.rs` hears what others publish.
//! - `values.rs` turns Lua's values into Postgres's and back.
//!
//! Whatever is interrupted asks Postgres to stop too, and waits for that. A connection in an
//! unknown state is closed, and never used again, which also undoes its transaction.

mod listen;
mod stop;
mod tls;
mod values;

use std::collections::HashMap;
use std::error::Error as _;
use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use futures_util::TryStreamExt;
use tokio::sync::{oneshot, OwnedSemaphorePermit, Semaphore};
use tokio::time::timeout;
use tokio_postgres::config::SslMode;
use tokio_postgres::error::ErrorPosition;
use tokio_postgres::{Client, Config, Statement};

use crate::topics::{Subscriber, Topics};
use crate::value::Plain;
use stop::Stopper;
use tls::{Check, Tls};
pub use values::Rows;

/// How long a new connection can take, and how long a statement that was told to stop.
const CONNECT: Duration = Duration::from_secs(10);
const STOP: Duration = Duration::from_secs(5);
/// How long until a statement that was told to stop is told again.
const AGAIN: Duration = Duration::from_millis(200);
/// After this time without use, a connection may be dead without a sign of it.
const DOUBT: Duration = Duration::from_secs(30);
/// How long an unused connection is kept, and how long any.
const IDLE: Duration = Duration::from_secs(10 * 60);
const LIFE: Duration = Duration::from_secs(30 * 60);
/// How often the system asks whether the other side is still there.
const KEEPALIVE: Duration = Duration::from_secs(60);
/// How many statements each connection keeps prepared.
const STATEMENTS: usize = 100;

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|e| e.into_inner())
}

/// Why something didn't work.
#[derive(Debug, Default)]
pub struct Refusal {
    pub message: String,
    pub code: Option<String>,
    pub constraint: Option<String>,
}

impl From<String> for Refusal {
    fn from(message: String) -> Refusal {
        Refusal { message, ..Refusal::default() }
    }
}

/// How something ended that can be told to stop.
pub enum Ended<T> {
    Done(Result<T, Refusal>),
    Stopped,
}

type Stop = oneshot::Receiver<()>;

fn refusal(e: &tokio_postgres::Error, script: Option<&str>) -> Refusal {
    let Some(db) = e.as_db_error() else {
        if e.is_closed() {
            return "the connection to Postgres was lost".to_string().into();
        }
        let mut message = e.to_string();
        let mut source = e.source();
        while let Some(s) = source {
            message += &format!(": {s}");
            source = s.source();
        }
        return message.into();
    };
    let mut message = db.message().to_string();
    // Those who write a migration want to know more. Elsewhere it could show what someone sent.
    if let Some(sql) = script {
        if let Some(ErrorPosition::Original(at)) = db.position() {
            let line = sql.chars().take(*at as usize - 1).filter(|c| *c == '\n').count() + 1;
            message = format!("line {line}: {message}");
        }
        for more in [db.detail(), db.hint()].into_iter().flatten() {
            message += &format!("\n{more}");
        }
    }
    Refusal { message, code: Some(db.code().code().to_string()), constraint: db.constraint().map(str::to_string) }
}

/// Write `$1` for the first `?`, and so on, but not in texts, names and comments.
fn numbered(sql: &str) -> String {
    let b = sql.as_bytes();
    let mut out = String::with_capacity(sql.len() + 8);
    let (mut count, mut i, mut copied) = (0, 0, 0);
    let until = |from: usize, end: &str| sql[from..].find(end).map_or(b.len(), |n| from + n + end.len());
    while i < b.len() {
        match b[i] {
            b'?' => {
                count += 1;
                out += &sql[copied..i];
                out += &format!("${count}");
                i += 1;
                copied = i;
            }
            q @ (b'\'' | b'"') => {
                // `E'...'` can have a quote after a backslash.
                let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
                let escapes = q == b'\'' && i > 0 && matches!(b[i - 1], b'e' | b'E') && (i < 2 || !word(b[i - 2]));
                i += 1;
                while i < b.len() && b[i] != q {
                    i += if escapes && b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            b'-' if b.get(i + 1) == Some(&b'-') => i = until(i, "\n"),
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let mut depth = 0;
                while i < b.len() {
                    match b.get(i..i + 2) {
                        Some(b"/*") => depth += 1,
                        Some(b"*/") => depth -= 1,
                        _ => {
                            i += 1;
                            continue;
                        }
                    }
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                }
            }
            b'$' => {
                let tag = sql[i + 1..].bytes().take_while(|c| c.is_ascii_alphanumeric() || *c == b'_').count();
                let end = i + 1 + tag;
                i = if b.get(end) == Some(&b'$') { until(end + 1, &sql[i..=end]) } else { end };
            }
            _ => i += 1,
        }
    }
    out + &sql[copied.min(sql.len())..]
}

/// What to connect to, from an address such as `postgres://me:secret@localhost/shop?sslmode=require`.
/// A problem never shows the address, which has the password in it.
fn settings(url: &str) -> Result<(Config, Tls), String> {
    if !url.starts_with("postgres://") && !url.starts_with("postgresql://") {
        return Err(
            "the address of a Postgres database looks like `postgres://user:password@localhost:5432/name`".into()
        );
    }
    let (address, query) = url.split_once('?').unwrap_or((url, ""));
    let (mut mode, mut check, mut roots, mut others) = (SslMode::Prefer, Check::Nothing, None, Vec::new());
    for part in query.split('&').filter(|p| !p.is_empty()) {
        let (name, value) = part.split_once('=').unwrap_or((part, ""));
        match name {
            "sslmode" | "ssl-mode" => {
                (mode, check) = match value {
                    "disable" => (SslMode::Disable, Check::Nothing),
                    "allow" | "prefer" => (SslMode::Prefer, Check::Nothing),
                    "require" => (SslMode::Require, Check::Nothing),
                    "verify-ca" => (SslMode::Require, Check::Certificate),
                    "verify-full" => (SslMode::Require, Check::Name),
                    _ => return Err(format!("`sslmode` can't be `{value}`; use `require` or `verify-full`")),
                }
            }
            "sslrootcert" | "ssl-root-cert" => roots = Some(crate::address::unescape(value)),
            _ => others.push(part),
        }
    }
    let address = format!("{address}?{}", others.join("&"));
    let mut config: Config = address.trim_end_matches('?').parse().map_err(|e: tokio_postgres::Error| {
        format!("the address of the database is wrong: {}", refusal(&e, None).message)
    })?;
    let env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    config.ssl_mode(mode);
    if config.get_user().is_none() {
        config.user(env("PGUSER").or(env("USER")).unwrap_or("postgres".into()));
    }
    if let (None, Some(password)) = (config.get_password(), env("PGPASSWORD")) {
        config.password(password);
    }
    if config.get_hosts().is_empty() && config.get_hostaddrs().is_empty() {
        config.host("localhost");
    }
    if config.get_application_name().is_none() {
        config.application_name("luajoon");
    }
    config.connect_timeout(CONNECT).keepalives_idle(KEEPALIVE);
    Ok((config, Tls::new(check, roots.as_deref())?))
}

struct Prepared {
    statement: Statement,
    columns: Result<Vec<(values::Column, String)>, String>,
    /// When it was used last, by the number of uses until then.
    used: u64,
}

struct Connection {
    client: Client,
    tls: Tls,
    place: Option<stop::Place>,
    prepared: HashMap<String, Prepared>,
    uses: u64,
    made: Instant,
    used: Instant,
}

/// Connect, and run the first statement. `drive` gets the part that has to keep running.
async fn connect(
    config: &Config,
    tls: &Tls,
    first: &str,
    drive: impl FnOnce(stop::Connecting),
) -> Result<(Client, Option<stop::Place>), Refusal> {
    let target = || {
        let host = config.get_hosts().first().map(|h| match h {
            tokio_postgres::config::Host::Tcp(name) => name.clone(),
            #[cfg(unix)]
            tokio_postgres::config::Host::Unix(path) => path.display().to_string(),
        });
        let port = config.get_ports().first().map_or(String::new(), |p| format!(":{p}"));
        let name = config.get_dbname().or(config.get_user()).unwrap_or_default();
        format!("can't connect to {}{port}/{name}", host.unwrap_or_default())
    };
    let connect = async {
        let (client, connection, place) = stop::connect(config, tls).await?;
        drive(connection);
        client.batch_execute(first).await?;
        Ok::<_, tokio_postgres::Error>((client, place))
    };
    match timeout(CONNECT, connect).await {
        Ok(Ok(made)) => Ok(made),
        Ok(Err(e)) => {
            let r = refusal(&e, None);
            Err(Refusal { message: format!("{}: {}", target(), r.message), ..r })
        }
        Err(_) => Err(format!("{}: there was no answer", target()).into()),
    }
}

impl Connection {
    async fn open(config: &Config, tls: &Tls) -> Result<Connection, Refusal> {
        // Then a time looks the same whatever the server's zone is.
        let (client, place) = connect(config, tls, "SET TIME ZONE 'UTC'", |c| drop(tokio::spawn(c))).await?;
        let now = Instant::now();
        let tls = tls.clone();
        Ok(Connection { client, tls, place, prepared: HashMap::new(), uses: 0, made: now, used: now })
    }

    /// Whether it still works, as far as can be told without waiting for long.
    async fn alive(&self) -> bool {
        if self.client.is_closed() || self.made.elapsed() > LIFE || self.used.elapsed() > IDLE {
            return false;
        }
        self.used.elapsed() < DOUBT || matches!(timeout(STOP, self.client.check_connection()).await, Ok(Ok(())))
    }

    /// Run one statement. In a transaction, nothing can be tried twice.
    async fn run(&mut self, sql: &str, values: &[(usize, Plain)], again: bool) -> Result<Rows, Refusal> {
        self.uses += 1;
        let known = self.prepared.contains_key(sql);
        if !known {
            let statement = self.client.prepare(&numbered(sql)).await.map_err(|e| refusal(&e, None))?;
            let columns = values::readable(statement.columns());
            if self.prepared.len() >= STATEMENTS {
                let oldest = self.prepared.iter().min_by_key(|(_, p)| p.used).map(|(sql, _)| sql.clone());
                oldest.and_then(|sql| self.prepared.remove(&sql));
            }
            self.prepared.insert(sql.to_string(), Prepared { statement, columns, used: 0 });
        }
        let Some(p) = self.prepared.get_mut(sql) else { return Err(String::new().into()) };
        p.used = self.uses;
        let columns = p.columns.clone()?;
        let count = p.statement.params().len();
        if let Some((at, _)) = values.iter().find(|(at, _)| *at == 0 || *at > count) {
            return Err(format!("the statement has {count} `?`, and there is a value for number {at}").into());
        }
        let mut params: Vec<&Plain> = vec![&Plain::Nil; count];
        for (at, value) in values {
            params[*at - 1] = value;
        }
        let query = async {
            let mut stream = pin!(self.client.query_raw(&p.statement, params).await?);
            let mut rows = Vec::new();
            while let Some(row) = stream.try_next().await? {
                rows.push(row);
            }
            Ok::<_, tokio_postgres::Error>((rows, stream.rows_affected().unwrap_or(0)))
        };
        match query.await {
            Ok((rows, changed)) => {
                let rows = Rows { columns, rows, changed };
                rows.check()?;
                Ok(rows)
            }
            Err(e) => {
                // A migration has changed the table, or something between here and Postgres has
                // forgotten the statement.
                let stale = e.code().is_some_and(|c| matches!(c.code(), "0A000" | "26000"));
                if known && stale {
                    self.forget();
                    if again {
                        return Box::pin(self.run(sql, values, false)).await;
                    }
                }
                Err(refusal(&e, None))
            }
        }
    }

    async fn script(&mut self, sql: &str) -> Result<(), Refusal> {
        let done = self.client.batch_execute(sql).await.map_err(|e| refusal(&e, Some(sql)));
        done
    }

    /// Forget what depends on the tables.
    fn forget(&mut self) {
        self.prepared.clear();
        self.client.clear_type_cache();
    }
}

/// The connections to one database.
pub struct Pool {
    config: Config,
    tls: Tls,
    /// How many there can be, and how many of those aren't in use.
    size: Mutex<usize>,
    free: Arc<Semaphore>,
    idle: Mutex<Vec<Connection>>,
    /// Who listens, once anyone has. They have a connection of their own, for as long as it lasts.
    listening: tokio::sync::Mutex<Option<Arc<Topics>>>,
}

/// A connection for one user at a time. It is closed when this is dropped, unless it goes back.
pub struct Lease {
    connection: Connection,
    pool: Arc<Pool>,
    permit: OwnedSemaphorePermit,
}

impl Lease {
    fn back(self) {
        let Lease { mut connection, pool, permit } = self;
        connection.used = Instant::now();
        let mut idle = lock(&pool.idle);
        idle.retain(|c| c.used.elapsed() < IDLE);
        idle.push(connection);
        drop(idle);
        // Only now, or the next one would make a new connection.
        drop(permit);
    }
}

/// Where a transaction's connection is while nothing uses it. Empty once it is lost.
pub type Place = Arc<Mutex<Option<Lease>>>;

/// Wait for something that uses a connection, unless it has to stop. Also says whether the
/// connection can still be used.
async fn stoppable<T>(
    stopper: Stopper,
    stop: &mut Stop,
    work: impl Future<Output = Result<T, Refusal>>,
) -> (Ended<T>, bool) {
    let mut work = pin!(work);
    tokio::select! {
        biased;
        done = &mut work => return (Ended::Done(done), true),
        _ = stop => {}
    }
    // Both have to end, or a late cancellation could hit the next statement.
    let both = async {
        loop {
            let (safe, ended) = tokio::join!(stopper.stop(), timeout(AGAIN, &mut work));
            match (safe, ended.is_ok()) {
                (_, true) => return safe,
                // Postgres ignores a request that comes just before the statement does.
                (true, false) => {}
                (false, false) => {
                    let _ = work.await;
                    return false;
                }
            }
        }
    };
    (Ended::Stopped, timeout(STOP, both).await.unwrap_or(false))
}

impl Lease {
    fn stopper(&self) -> Stopper {
        let Connection { client, tls, place, .. } = &self.connection;
        Stopper { token: client.cancel_token(), tls: tls.clone(), place: place.clone() }
    }
}

/// What to do with a connection.
pub enum Work {
    Run(String, Vec<(usize, Plain)>),
    Script(String),
}

async fn perform(lease: &mut Lease, work: &Work, stop: &mut Stop, alone: bool) -> (Ended<Rows>, bool) {
    let stopper = lease.stopper();
    let connection = &mut lease.connection;
    match work {
        Work::Run(sql, values) => stoppable(stopper, stop, connection.run(sql, values, alone)).await,
        Work::Script(sql) => {
            let script = async {
                connection.script(sql).await?;
                Ok(Rows { columns: Vec::new(), rows: Vec::new(), changed: 0 })
            };
            let done = stoppable(stopper, stop, script).await;
            lease.connection.forget();
            done
        }
    }
}

impl Pool {
    fn new(url: &str, size: usize) -> Result<Pool, String> {
        let (config, tls) = settings(url)?;
        let free = Arc::new(Semaphore::new(size));
        Ok(Pool { config, tls, size: Mutex::new(size), free, idle: Mutex::default(), listening: Default::default() })
    }

    /// Get a connection, at the latest after `patience`.
    async fn lease(self: &Arc<Pool>, patience: Duration) -> Result<Lease, Refusal> {
        let Ok(permit) = timeout(patience, self.free.clone().acquire_owned()).await else {
            let size = *lock(&self.size);
            let seconds = patience.as_secs_f64();
            return Err(format!("all {size} connections to Postgres were in use for {seconds} seconds").into());
        };
        let permit = permit.map_err(|e| e.to_string())?;
        loop {
            let kept = lock(&self.idle).pop();
            let Some(connection) = kept else { break };
            if connection.alive().await {
                return Ok(Lease { connection, pool: self.clone(), permit });
            }
        }
        let connection = Connection::open(&self.config, &self.tls).await?;
        Ok(Lease { connection, pool: self.clone(), permit })
    }

    async fn lease_unless(self: &Arc<Pool>, patience: Duration, stop: &mut Stop) -> Ended<Lease> {
        tokio::select! {
            biased;
            lease = self.lease(patience) => Ended::Done(lease),
            _ = stop => Ended::Stopped,
        }
    }

    /// Do something with any connection.
    pub async fn once(self: Arc<Pool>, patience: Duration, work: Work, mut stop: Stop) -> Ended<Rows> {
        let mut lease = match self.lease_unless(patience, &mut stop).await {
            Ended::Done(Ok(lease)) => lease,
            Ended::Done(Err(e)) => return Ended::Done(Err(e)),
            Ended::Stopped => return Ended::Stopped,
        };
        let (done, usable) = perform(&mut lease, &work, &mut stop, true).await;
        // A script can leave something behind.
        if usable && matches!(work, Work::Run(..)) {
            lease.back();
        }
        done
    }

    /// Subscribe to what anyone publishes in this database.
    pub async fn listen(&self, channel: &[u8]) -> Result<Subscriber, Refusal> {
        // Locked while it connects, so that all who come meanwhile share the connection.
        let mut listening = self.listening.lock().await;
        if let Some(subscriber) = listening.as_ref().and_then(|topics| topics.subscribe(channel)) {
            return Ok(subscriber);
        }
        let topics = listen::start(&self.config, &self.tls).await?;
        let subscriber = topics.subscribe(channel);
        *listening = Some(topics);
        subscriber.ok_or_else(|| "the connection to Postgres was lost".to_string().into())
    }

    /// Get a connection to keep, and begin a transaction on it if asked to.
    pub async fn take(self: Arc<Pool>, patience: Duration, begin: bool, mut stop: Stop) -> Ended<Lease> {
        let mut lease = match self.lease_unless(patience, &mut stop).await {
            Ended::Done(Ok(lease)) => lease,
            other => return other,
        };
        if begin {
            let stopper = lease.stopper();
            let client = &lease.connection.client;
            let begin = async { client.batch_execute("BEGIN").await.map_err(|e| refusal(&e, None)) };
            match stoppable(stopper, &mut stop, begin).await.0 {
                Ended::Done(Ok(())) => {}
                Ended::Done(Err(e)) => {
                    lease.connection.forget();
                    return Ended::Done(Err(e));
                }
                Ended::Stopped => return Ended::Stopped,
            }
        }
        Ended::Done(Ok(lease))
    }
}

/// Do something with a connection that was taken.
pub async fn within(place: Place, work: Work, mut stop: Stop) -> Ended<Rows> {
    let Some(mut lease) = lock(&place).take() else {
        return Ended::Done(Err("the connection to Postgres was lost".to_string().into()));
    };
    let (done, usable) = perform(&mut lease, &work, &mut stop, false).await;
    if usable && !lease.connection.client.is_closed() {
        *lock(&place) = Some(lease);
    }
    done
}

/// Give back a connection that was taken. It is closed unless it is `clean`.
pub fn give(place: &Place, clean: bool) {
    if let Some(lease) = lock(place).take().filter(|_| clean) {
        lease.back();
    }
}

/// All databases of the program, by their addresses.
#[derive(Default)]
pub struct Pools(Mutex<HashMap<String, Arc<Pool>>>);

impl Pools {
    pub fn find(&self, url: &str, size: usize) -> Result<Arc<Pool>, String> {
        let mut all = lock(&self.0);
        if let Some(pool) = all.get(url) {
            // Whoever wants more gets it.
            let mut now = lock(&pool.size);
            if size > *now {
                pool.free.add_permits(size - *now);
                *now = size;
            }
            return Ok(pool.clone());
        }
        let pool = Arc::new(Pool::new(url, size)?);
        all.insert(url.to_string(), pool.clone());
        Ok(pool)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_values() {
        assert_eq!(numbered("SELECT ? AS a, 'é?' || ?"), "SELECT $1 AS a, 'é?' || $2");
        assert_eq!(numbered("a = E'\\'?' AND \"b?\" = ? -- ?\n + ?"), "a = E'\\'?' AND \"b?\" = $1 -- ?\n + $2");
        assert_eq!(
            numbered("/* ? /* ? */ ? */ ? $$ ? $$ $a$ $$ ? $a$ ?"),
            "/* ? /* ? */ ? */ $1 $$ ? $$ $a$ $$ ? $a$ $2"
        );
        assert_eq!(numbered("'it''s ?' ?"), "'it''s ?' $1");
    }

    #[test]
    fn reads_addresses() {
        let (config, _) =
            settings("postgres://me:p%40ss@db.example:6432/shop?sslmode=require&connect_timeout=3").expect("fine");
        assert_eq!((config.get_user(), config.get_password()), (Some("me"), Some(&b"p@ss"[..])));
        assert_eq!((config.get_dbname(), config.get_ssl_mode()), (Some("shop"), SslMode::Require));
        for wrong in [
            "mysql://a",
            "postgres://a:secret@b/c?sslmode=x",
            "postgres://a:secret@b:port/c",
            "postgres://a:secret@b/c?x=1",
        ] {
            let problem = settings(wrong).err().expect("a problem");
            assert!(!problem.contains("secret"), "{problem}");
        }
    }
}
