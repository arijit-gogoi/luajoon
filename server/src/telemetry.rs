//! Sends traces, logs and metrics to a server that takes OpenTelemetry's protocol (OTLP), such as its
//! collector. Everything about it is OpenTelemetry's: the messages, the names in them, and the variables of
//! the environment that say where to and how often. Without them, nothing is sent.
//!
//! Lua gives each span and log message as it ends, already without secrets. They wait here, and go out
//! together from a task of Tokio's, so that no request ever waits for that server. If it can't be reached
//! for long, the newest are dropped.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::runtime::Handle;
use tokio::sync::{watch, Notify};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::engine::Done;
use crate::metrics::Metrics;
use crate::protobuf::{find, Message, Value};
use crate::socket::{self, Amount, Place};

/// How long to wait for what is still to be sent when the program ends.
const LAST: Duration = Duration::from_secs(5);
/// The first wait before trying again. Each one after it is twice as long.
const PAUSE: Duration = Duration::from_millis(500);
/// The most of an answer that is read.
const MAX_ANSWER: usize = 64 * 1024;
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Nanoseconds since 1970, from milliseconds. They are exact to a microsecond.
fn nanos(ms: f64) -> u64 {
    (ms * 1000.0).round() as u64 * 1000
}

pub fn since_1970(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64)
}

// Settings --------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Traces,
    Logs,
    Metrics,
}

impl Kind {
    /// As in the name of a variable.
    fn upper(self) -> &'static str {
        match self {
            Kind::Traces => "TRACES",
            Kind::Logs => "LOGS",
            Kind::Metrics => "METRICS",
        }
    }

    fn lower(self) -> &'static str {
        match self {
            Kind::Traces => "traces",
            Kind::Logs => "logs",
            Kind::Metrics => "metrics",
        }
    }
}

/// An address to send to.
#[derive(Clone, Debug, PartialEq)]
struct Address {
    secure: bool,
    host: String,
    port: u16,
    /// With what follows a `?`, where some services want a key. So messages never show it.
    path: String,
}

impl Address {
    fn read(text: &str) -> Option<Address> {
        let (scheme, rest) = text.split_once("://")?;
        let secure = match scheme.to_ascii_lowercase().as_str() {
            "http" => false,
            "https" => true,
            _ => return None,
        };
        if rest.contains(|c: char| c.is_ascii_control() || c == ' ') {
            return None;
        }
        let rest = rest.split('#').next()?;
        let (authority, path) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
        let (host, port) = match authority.rsplit_once(':') {
            // The last part of an IPv6 address isn't a port.
            Some((host, port)) if !port.ends_with(']') => (host, port.parse().ok().filter(|p| *p > 0)?),
            _ => (authority, if secure { 443 } else { 80 }),
        };
        let plain = !host.is_empty() && !host.contains('@') && (host.starts_with('[') || !host.contains(':'));
        let path = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
        plain.then(|| Address { secure, host: host.to_string(), port, path })
    }

    fn authority(&self) -> String {
        match (self.secure, self.port) {
            (false, 80) | (true, 443) => self.host.clone(),
            (_, port) => format!("{}:{port}", self.host),
        }
    }

    fn shown(&self) -> String {
        format!("{}://{}", if self.secure { "https" } else { "http" }, self.authority())
    }
}

/// How to send one kind of data.
#[derive(Clone, Debug)]
struct Way {
    kind: Kind,
    address: Address,
    headers: Vec<(String, String)>,
    gzip: bool,
    /// For all attempts together.
    timeout: Duration,
    /// How long to collect before sending.
    pause: Duration,
}

/// The most that waits, and the most to send at once.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Sizes {
    waiting: usize,
    batch: usize,
}

struct Settings {
    ways: Vec<(Way, Sizes)>,
    resource: BTreeMap<String, String>,
}

/// Replaces each `%41` by the letter it stands for.
fn unescaped(text: &str) -> String {
    let (bytes, mut out, mut at) = (text.as_bytes(), Vec::new(), 0);
    while let Some(byte) = bytes.get(at) {
        let hex = bytes.get(at + 1..at + 3).filter(|h| *byte == b'%' && h.iter().all(u8::is_ascii_hexdigit));
        let code = hex.and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(code.unwrap_or(*byte));
        at += if code.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Pairs as in `a=1,b=2`, or `None` if one of them isn't.
fn pairs(text: &str) -> Option<Vec<(String, String)>> {
    let all = text.split(',').map(str::trim).filter(|p| !p.is_empty());
    all.map(|pair| {
        let (name, value) = pair.split_once('=')?;
        Some((unescaped(name.trim()), unescaped(value.trim()))).filter(|(name, _)| !name.is_empty())
    })
    .collect()
}

fn is_header((name, value): &(String, String)) -> bool {
    let fits = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    name.bytes().all(fits) && !value.contains(['\r', '\n', '\0'])
}

/// Reads the variables. A problem becomes a warning, and the setting counts as missing, as OpenTelemetry
/// wants. A warning never shows a value that could hold a key.
struct Reader<'a> {
    get: &'a dyn Fn(&str) -> Option<String>,
    warnings: Vec<String>,
}

impl Reader<'_> {
    fn text(&self, name: &str) -> Option<String> {
        (self.get)(name).map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
    }

    fn whole(&mut self, name: &str, usual: u64, least: u64) -> u64 {
        let Some(text) = self.text(name) else { return usual };
        text.parse().ok().filter(|n| *n >= least).unwrap_or_else(|| {
            self.warnings.push(format!("{name} takes a whole number from {least}, not `{text}`"));
            usual
        })
    }

    fn time(&mut self, name: &str, usual: u64) -> Duration {
        Duration::from_millis(self.whole(name, usual, 1))
    }

    /// The variable for one kind of data, or else the one for all, with its name.
    fn either(&self, kind: Kind, ending: &str) -> Option<(String, String)> {
        [format!("OTEL_EXPORTER_OTLP_{}_{ending}", kind.upper()), format!("OTEL_EXPORTER_OTLP_{ending}")]
            .into_iter()
            .find_map(|name| self.text(&name).map(|value| (name, value)))
    }

    /// Whether `OTEL_TRACES_EXPORTER` and the like ask to send, if they say anything.
    fn wanted(&mut self, kind: Kind) -> Option<bool> {
        let name = format!("OTEL_{}_EXPORTER", kind.upper());
        let text = self.text(&name)?.to_ascii_lowercase();
        let all: Vec<&str> = text.split(',').map(str::trim).filter(|e| !e.is_empty()).collect();
        if all.contains(&"otlp") {
            return Some(true);
        }
        if all.contains(&"none") {
            return Some(false);
        }
        let hint = if all.contains(&"prometheus") { "; for Prometheus there is `--metrics`" } else { "" };
        self.warnings.push(format!("{name} can be otlp or none, not `{text}`{hint}"));
        None
    }

    fn address(&mut self, kind: Kind) -> Option<Address> {
        let own = format!("OTEL_EXPORTER_OTLP_{}_ENDPOINT", kind.upper());
        let read = |r: &mut Self, name: &str, text: &str| {
            let address = Address::read(text);
            if address.is_none() {
                let warning = format!(
                    "{name} takes an address such as `http://localhost:4318`, without a user name, so {} aren't sent",
                    kind.lower()
                );
                r.warnings.push(warning);
            }
            address
        };
        if let Some(text) = self.text(&own) {
            return read(self, &own, &text);
        }
        let all = "OTEL_EXPORTER_OTLP_ENDPOINT";
        let text = self.text(all).unwrap_or_else(|| "http://localhost:4318".into());
        let mut address = read(self, all, &text)?;
        let (path, query) = address.path.split_at(address.path.find('?').unwrap_or(address.path.len()));
        address.path = format!("{}/v1/{}{query}", path.trim_end_matches('/'), kind.lower());
        Some(address)
    }

    fn way(&mut self, kind: Kind) -> Option<(Way, Sizes)> {
        let given = self.either(kind, "ENDPOINT").is_some();
        if !self.wanted(kind).unwrap_or(given) {
            return None;
        }
        let address = self.address(kind)?;
        if let Some((name, text)) = self.either(kind, "PROTOCOL").filter(|(_, p)| p != "http/protobuf") {
            self.warnings.push(format!(
                "{name} is `{text}`, but LuaJoon sends http/protobuf, which collectors usually take on port 4318"
            ));
        }
        let gzip = match self.either(kind, "COMPRESSION") {
            None => false,
            Some((_, text)) if text == "gzip" => true,
            Some((_, text)) if text == "none" => false,
            Some((name, text)) => {
                self.warnings.push(format!("{name} can be gzip or none, not `{text}`"));
                false
            }
        };
        let headers = self.either(kind, "HEADERS").and_then(|(name, text)| {
            let read = pairs(&text).filter(|all| all.iter().all(is_header));
            if read.is_none() {
                self.warnings.push(format!("{name} takes headers such as `api-key=abc,other=1`"));
            }
            read
        });
        if let Some((name, _)) = self.either(kind, "CERTIFICATE").or_else(|| self.either(kind, "CLIENT_CERTIFICATE")) {
            self.warnings
                .push(format!("{name} isn't supported; SSL_CERT_FILE names a file with the certificates to trust"));
        }
        let timeout = match self.either(kind, "TIMEOUT") {
            Some((name, _)) => self.time(&name, 10_000),
            None => Duration::from_secs(10),
        };
        let (pause, sizes) = match kind {
            Kind::Metrics => (self.time("OTEL_METRIC_EXPORT_INTERVAL", 60_000), Sizes { waiting: 0, batch: 0 }),
            Kind::Traces => self.batches("BSP", 5000),
            Kind::Logs => self.batches("BLRP", 1000),
        };
        if kind == Kind::Metrics {
            let name = "OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE";
            if let Some(text) = self.text(name).filter(|t| !t.eq_ignore_ascii_case("cumulative")) {
                self.warnings.push(format!("{name} can only be cumulative, not `{text}`"));
            }
        }
        Some((Way { kind, address, headers: headers.unwrap_or_default(), gzip, timeout, pause }, sizes))
    }

    fn batches(&mut self, name: &str, pause: u64) -> (Duration, Sizes) {
        let waiting = self.whole(&format!("OTEL_{name}_MAX_QUEUE_SIZE"), 2048, 1) as usize;
        let batch = self.whole(&format!("OTEL_{name}_MAX_EXPORT_BATCH_SIZE"), 512, 1) as usize;
        (self.time(&format!("OTEL_{name}_SCHEDULE_DELAY"), pause), Sizes { waiting, batch: batch.min(waiting) })
    }
}

impl Settings {
    /// Gives also what is wrong with them.
    fn read(get: &dyn Fn(&str) -> Option<String>) -> (Settings, Vec<String>) {
        let mut reader = Reader { get, warnings: Vec::new() };
        let disabled = reader.text("OTEL_SDK_DISABLED").is_some_and(|v| v.eq_ignore_ascii_case("true"));
        let kinds = [Kind::Traces, Kind::Logs, Kind::Metrics];
        let ways: Vec<_> = kinds.into_iter().filter(|_| !disabled).filter_map(|k| reader.way(k)).collect();
        let mut resource: BTreeMap<String, String> = BTreeMap::new();
        if !ways.is_empty() {
            let name = "OTEL_RESOURCE_ATTRIBUTES";
            match reader.text(name).as_deref().map(pairs) {
                Some(Some(all)) => resource.extend(all),
                Some(None) => {
                    let warning = "takes attributes such as `deployment.environment.name=production,service.version=2`";
                    reader.warnings.push(format!("{name} {warning}"));
                }
                None => {}
            }
        }
        if let Some(name) = reader.text("OTEL_SERVICE_NAME") {
            resource.insert("service.name".into(), name);
        }
        let mut usual = |name: &str, value: String| {
            resource.entry(name.to_string()).or_insert(value);
        };
        usual("service.name", "unknown_service:luajoon".into());
        // Tells several servers with the same program apart, whose counts would mix otherwise.
        usual("service.instance.id", uuid());
        for (name, value) in [("name", "luajoon"), ("language", "lua"), ("version", VERSION)] {
            resource.insert(format!("telemetry.sdk.{name}"), value.to_string());
        }
        (Settings { ways, resource }, reader.warnings)
    }
}

/// A random number, as RFC 9562 writes it.
fn uuid() -> String {
    let mut bytes = [0; 16];
    let _ = getrandom::fill(&mut bytes);
    bytes[6] = bytes[6] & 0x0F | 0x40;
    bytes[8] = bytes[8] & 0x3F | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    [&hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]].join("-")
}

// Collecting ------------------------------------------------------------------------------

/// Messages that wait to be sent.
struct Queue {
    way: Way,
    sizes: Sizes,
    waiting: Mutex<(Vec<Vec<u8>>, u64)>,
    /// There is enough for a batch.
    full: Notify,
}

impl Queue {
    fn add(&self, message: Vec<u8>) {
        let mut waiting = lock(&self.waiting);
        if waiting.0.len() >= self.sizes.waiting {
            waiting.1 += 1;
            return;
        }
        waiting.0.push(message);
        if waiting.0.len() == self.sizes.batch {
            self.full.notify_one();
        }
    }

    /// The next ones to send, how many more there are, and how many had no place.
    fn take(&self) -> (Vec<Vec<u8>>, usize, u64) {
        let mut waiting = lock(&self.waiting);
        let n = waiting.0.len().min(self.sizes.batch);
        let batch = waiting.0.drain(..n).collect();
        (batch, waiting.0.len(), std::mem::take(&mut waiting.1))
    }
}

/// Something that took time in a trace, as Lua gives it.
pub struct Span<'a> {
    pub trace: [u8; 16],
    pub id: [u8; 8],
    pub parent: Option<[u8; 8]>,
    /// Whether the parent is in another server.
    pub remote: bool,
    /// What other tools have added to the trace.
    pub state: Option<&'a str>,
    pub name: &'a str,
    /// The number of its `SpanKind`.
    pub kind: u64,
    /// Milliseconds since 1970.
    pub start: f64,
    pub end: f64,
    pub attributes: Vec<(String, Value)>,
    /// Whether it failed, and why if that is known.
    pub failed: Option<&'a str>,
}

pub struct Record<'a> {
    /// Milliseconds since 1970.
    pub at: f64,
    /// The number of its `SeverityNumber`, and its name.
    pub severity: u64,
    pub level: &'a str,
    pub text: &'a str,
    pub attributes: Vec<(String, Value)>,
    /// The trace, the span in it, and whether that is sent too.
    pub place: Option<([u8; 16], [u8; 8], bool)>,
}

/// The bytes of an id.
pub fn id<const N: usize>(hex: &str) -> Option<[u8; N]> {
    let mut out = [0; N];
    if hex.len() != 2 * N || !hex.is_ascii() {
        return None;
    }
    for (at, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * at..2 * at + 2], 16).ok()?;
    }
    Some(out)
}

fn encode_span(span: &Span) -> Vec<u8> {
    let mut m = Message::default();
    m.bytes(1, &span.trace);
    m.bytes(2, &span.id);
    m.text(3, span.state.unwrap_or_default());
    if let Some(parent) = &span.parent {
        m.bytes(4, parent);
    }
    m.text(5, span.name);
    m.uint(6, span.kind);
    m.fixed64(7, nanos(span.start));
    m.fixed64(8, nanos(span.end.max(span.start)));
    for (name, value) in &span.attributes {
        m.attribute(9, name, value);
    }
    if let Some(why) = span.failed {
        m.message(15, |m| {
            m.text(2, why);
            m.uint(3, 2);
        });
    }
    // Sampled, and that it's known whether the parent is remote.
    m.fixed32(16, 0x101 | if span.remote { 0x200 } else { 0 });
    m.done()
}

fn encode_record(record: &Record) -> Vec<u8> {
    let mut m = Message::default();
    m.fixed64(1, nanos(record.at));
    m.uint(2, record.severity);
    m.text(3, record.level);
    m.value(5, &record.text.into());
    for (name, value) in &record.attributes {
        m.attribute(6, name, value);
    }
    if let Some((trace, span, sampled)) = &record.place {
        m.fixed32(8, (*sampled).into());
        m.bytes(9, trace);
        m.bytes(10, span);
    }
    m.fixed64(11, nanos(record.at));
    m.done()
}

/// What sends everything, for as long as the server runs.
pub struct Telemetry {
    traces: Option<Arc<Queue>>,
    logs: Option<Arc<Queue>>,
    metrics: Option<Way>,
    /// Where it goes, for the person who starts the server.
    places: Vec<String>,
    /// The `Resource`, which says what program this is.
    resource: Vec<u8>,
    /// The numbers of the program that runs now.
    counts: Mutex<Option<Arc<Metrics>>>,
    stop: watch::Sender<bool>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl Telemetry {
    /// Begin to send what the environment asks for, if it does. Gives also what is wrong with that.
    pub fn start(runtime: &Handle) -> (Option<Arc<Telemetry>>, Vec<String>) {
        let (settings, warnings) = Settings::read(&|name| std::env::var(name).ok());
        let Some(telemetry) = Telemetry::new(settings).map(Arc::new) else { return (None, warnings) };
        let mut tasks = lock(&telemetry.tasks);
        for queue in [&telemetry.traces, &telemetry.logs].into_iter().flatten() {
            tasks.push(runtime.spawn(telemetry.clone().send_queue(queue.clone())));
        }
        if let Some(way) = &telemetry.metrics {
            tasks.push(runtime.spawn(telemetry.clone().send_metrics(way.clone())));
        }
        drop(tasks);
        (Some(telemetry), warnings)
    }

    fn new(settings: Settings) -> Option<Telemetry> {
        if settings.ways.is_empty() {
            return None;
        }
        let mut resource = Message::default();
        for (name, value) in &settings.resource {
            resource.attribute(1, name, &value.as_str().into());
        }
        let mut places: Vec<(String, Vec<&str>)> = Vec::new();
        for (way, _) in &settings.ways {
            let (place, kind) = (way.address.shown(), way.kind.lower());
            match places.iter_mut().find(|(other, _)| *other == place) {
                Some((_, kinds)) => kinds.push(kind),
                None => places.push((place, vec![kind])),
            }
        }
        let mut telemetry = Telemetry {
            places: places.iter().map(|(place, kinds)| format!("{} to {place}", kinds.join(", "))).collect(),
            traces: None,
            logs: None,
            metrics: None,
            resource: resource.done(),
            counts: Mutex::default(),
            stop: watch::Sender::new(false),
            tasks: Mutex::default(),
        };
        for (way, sizes) in settings.ways {
            let kind = way.kind;
            let queue = |way| Some(Arc::new(Queue { way, sizes, waiting: Mutex::default(), full: Notify::new() }));
            match kind {
                Kind::Traces => telemetry.traces = queue(way),
                Kind::Logs => telemetry.logs = queue(way),
                Kind::Metrics => telemetry.metrics = Some(way),
            }
        }
        Some(telemetry)
    }

    /// Tell the person who started the server where the data goes.
    pub fn tell(&self) {
        eprintln!("Sending {}", self.places.join(", and "));
    }

    /// Send these numbers from now on, which are those of a new program.
    pub fn watch(&self, metrics: &Arc<Metrics>) {
        *lock(&self.counts) = Some(metrics.clone());
    }

    pub fn takes_traces(&self) -> bool {
        self.traces.is_some()
    }

    pub fn takes_logs(&self) -> bool {
        self.logs.is_some()
    }

    pub fn span(&self, span: &Span) {
        if let Some(queue) = &self.traces {
            queue.add(encode_span(span));
        }
    }

    pub fn record(&self, record: &Record) {
        if let Some(queue) = &self.logs {
            queue.add(encode_record(record));
        }
    }

    /// Send what is left, for as long as that takes a moment at most.
    pub fn stop(&self, runtime: &Handle) {
        let _ = self.stop.send(true);
        let tasks: Vec<_> = lock(&self.tasks).drain(..).collect();
        runtime.block_on(async {
            let end = Instant::now() + LAST;
            for task in tasks {
                if tokio::time::timeout_at(end, task).await.is_err() {
                    eprintln!("luajoon: not everything could be sent to OpenTelemetry before the end");
                    return;
                }
            }
        });
    }

    /// One request for all three kinds, which differ only in what is in the middle.
    fn request(&self, messages: &[Vec<u8>]) -> Vec<u8> {
        let mut m = Message::default();
        m.message(1, |m| {
            m.bytes(1, &self.resource);
            m.message(2, |m| {
                m.message(1, |m| {
                    m.text(1, "luajoon");
                    m.text(2, VERSION);
                });
                for message in messages {
                    m.bytes(2, message);
                }
            });
        });
        m.done()
    }

    async fn send_queue(self: Arc<Self>, queue: Arc<Queue>) {
        let mut sender = Sender { way: queue.way.clone(), stop: self.stop.subscribe(), problem: None };
        loop {
            let mut stop = self.stop.subscribe();
            tokio::select! {
                () = tokio::time::sleep(queue.way.pause) => {}
                () = queue.full.notified() => {}
                _ = stop.wait_for(|s| *s) => {}
            }
            let last = *self.stop.borrow();
            loop {
                let (batch, more, lost) = queue.take();
                if lost > 0 {
                    let what = if queue.way.kind == Kind::Traces { "spans" } else { "log messages" };
                    eprintln!(
                        "luajoon: {lost} {what} weren't sent, since there were too many at once{}",
                        if queue.way.kind == Kind::Traces {
                            "; OTEL_TRACES_SAMPLER can keep a share of the traces"
                        } else {
                            ""
                        }
                    );
                }
                if batch.is_empty() {
                    break;
                }
                sender.send(self.request(&batch)).await;
                if !last && more < queue.sizes.batch {
                    break;
                }
            }
            if last {
                return;
            }
        }
    }

    async fn send_metrics(self: Arc<Self>, way: Way) {
        let mut sender = Sender { stop: self.stop.subscribe(), problem: None, way };
        loop {
            let mut stop = self.stop.subscribe();
            tokio::select! {
                () = tokio::time::sleep(sender.way.pause) => {}
                _ = stop.wait_for(|s| *s) => {}
            }
            let last = *self.stop.borrow();
            let counts = lock(&self.counts).clone();
            let messages = counts.map(|c| c.otlp(SystemTime::now())).unwrap_or_default();
            if !messages.is_empty() {
                sender.send(self.request(&messages)).await;
            }
            if last {
                return;
            }
        }
    }
}

// Sending ---------------------------------------------------------------------------------

struct Sender {
    way: Way,
    stop: watch::Receiver<bool>,
    /// What went wrong last time.
    problem: Option<String>,
}

enum Failure {
    /// The same may work in a moment, or after the time that the server has said.
    Passing(String, Option<Duration>),
    Lasting(String),
}

impl Sender {
    /// Send a request, and say once if that stops working, and once when it works again.
    async fn send(&mut self, body: Vec<u8>) {
        let kind = self.way.kind.lower();
        match self.deliver(body).await {
            Ok(refused) => {
                if self.problem.take().is_some() {
                    eprintln!("luajoon: {kind} are sent again");
                }
                if let Some(why) = refused {
                    eprintln!("luajoon: {} didn't take some of the {kind}: {why}", self.way.address.shown());
                }
            }
            Err(problem) => {
                if self.problem.as_ref() != Some(&problem) {
                    eprintln!("luajoon: can't send {kind} to {}: {problem}", self.way.address.shown());
                }
                self.problem = Some(problem);
            }
        }
    }

    /// Gives why the server didn't take all, if it said so.
    async fn deliver(&mut self, body: Vec<u8>) -> Result<Option<String>, String> {
        let request = self.write(&body);
        let end = Instant::now() + self.way.timeout;
        let mut pause = PAUSE;
        loop {
            let ended = tokio::time::timeout_at(end, attempt(&self.way.address, request.clone())).await;
            let (problem, wait) = match ended {
                Ok(Ok(refused)) => return Ok(refused),
                Ok(Err(Failure::Lasting(problem))) => return Err(problem),
                Ok(Err(Failure::Passing(problem, wait))) => (problem, wait),
                Err(_) => return Err("timeout".into()),
            };
            // As the program ends, only a server that has asked for another attempt gets one.
            let asked = wait.is_some();
            let ending = *self.stop.borrow() && !asked;
            // Not all servers at the same moment, after one that they all send to has started again.
            let mut random = [0; 1];
            let _ = getrandom::fill(&mut random);
            let wait = wait.unwrap_or(pause.mul_f64(0.5 + f64::from(random[0]) / 255.0));
            pause *= 2;
            if ending || Instant::now() + wait >= end {
                return Err(problem);
            }
            if asked {
                tokio::time::sleep(wait).await;
            } else {
                let _ = tokio::time::timeout(wait, self.stop.wait_for(|s| *s)).await;
            }
        }
    }

    fn write(&self, body: &[u8]) -> Vec<u8> {
        let address = &self.way.address;
        let mut out = format!(
            "POST {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: OTel-OTLP-Exporter-LuaJoon/{VERSION}\r\n\
             Content-Type: application/x-protobuf\r\nConnection: close\r\n",
            address.path,
            address.authority()
        );
        for (name, value) in &self.way.headers {
            out += &format!("{name}: {value}\r\n");
        }
        let mut packed = Vec::new();
        if self.way.gzip {
            let mut writer = flate2::write::GzEncoder::new(&mut packed, flate2::Compression::fast());
            // Writing to memory doesn't fail.
            let _ = writer.write_all(body).and_then(|()| writer.try_finish());
            drop(writer);
            out += "Content-Encoding: gzip\r\n";
        }
        let body = if self.way.gzip { &packed } else { body };
        out += &format!("Content-Length: {}\r\n\r\n", body.len());
        [out.as_bytes(), body].concat()
    }
}

/// Send a request once, over a connection of its own.
async fn attempt(address: &Address, request: Vec<u8>) -> Result<Option<String>, Failure> {
    let place = Place::default();
    let text = |done: Done| match done {
        Done::Text(text) => Ok(text),
        Done::Problem(problem, _) => Err(Failure::Passing(problem, None)),
        _ => Ok(Vec::new()),
    };
    text(socket::connect(address.host.clone(), address.port, place.clone()).await)?;
    if address.secure {
        // A certificate that isn't right won't be in a moment.
        if let Done::Problem(problem, _) =
            socket::secure(socket::take(&place), address.host.clone(), place.clone()).await
        {
            return Err(Failure::Lasting(problem));
        }
    }
    text(socket::send(socket::take(&place), request, place.clone()).await)?;
    let receive = |amount| socket::receive(socket::take(&place), amount, place.clone());
    let line = String::from_utf8_lossy(&text(receive(Amount::Line).await)?).into_owned();
    let status = line.strip_prefix("HTTP/1.").and_then(|rest| rest.get(2..5)).and_then(|s| s.parse::<u16>().ok());
    let Some(status) = status else { return Err(Failure::Lasting("the answer isn't HTTP".into())) };
    let (mut length, mut wait) = (0, None);
    for _ in 0..200 {
        let line = String::from_utf8_lossy(&text(receive(Amount::Line).await)?).into_owned();
        let Some((name, value)) = line.split_once(':') else { break };
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.trim().parse().unwrap_or(0),
            // It can also be a date, which nobody uses here.
            "retry-after" => wait = value.trim().parse().ok().map(Duration::from_secs),
            _ => {}
        }
    }
    let hint = match status {
        200..=299 => {
            // Only what is refused is worth reading, and that fits.
            let read = if (1..=MAX_ANSWER).contains(&length) {
                text(receive(Amount::Bytes(length)).await)
            } else {
                Ok(Vec::new())
            };
            let answer = read.unwrap_or_default();
            // `partial_success`, and its `error_message`.
            let why = find(&answer, 1).and_then(|partial| find(partial, 2)).filter(|why| !why.is_empty());
            return Ok(why.map(|why| String::from_utf8_lossy(why).escape_debug().to_string()));
        }
        429 | 502..=504 => return Err(Failure::Passing(format!("status {status}"), wait)),
        401 | 403 => ". OTEL_EXPORTER_OTLP_HEADERS has the key, as in `Authorization=Basic%20abc`",
        404 => ". OTEL_EXPORTER_OTLP_ENDPOINT is the part before `/v1/traces`",
        _ => "",
    };
    Err(Failure::Lasting(format!("status {status}{hint}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(all: &[(&str, &str)]) -> (Settings, Vec<String>) {
        Settings::read(&|name| all.iter().find(|(n, _)| *n == name).map(|(_, v)| v.to_string()))
    }

    fn places(settings: &Settings) -> Vec<String> {
        settings.ways.iter().map(|(w, _)| w.address.shown() + &w.address.path).collect()
    }

    #[test]
    fn sends_nothing_unasked() {
        for all in [
            &[][..],
            &[("OTEL_SERVICE_NAME", "shop")],
            &[("OTEL_EXPORTER_OTLP_ENDPOINT", "http://c:4318"), ("OTEL_SDK_DISABLED", "True")],
            &[("OTEL_EXPORTER_OTLP_ENDPOINT", " ")],
        ] {
            let (settings, warnings) = read(all);
            assert!(settings.ways.is_empty() && warnings.is_empty(), "{all:?} {warnings:?}");
        }
    }

    #[test]
    fn finds_out_where_to() {
        let (settings, warnings) = read(&[
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "https://c.example/otlp/?key=1"),
            ("OTEL_EXPORTER_OTLP_LOGS_ENDPOINT", "http://[::1]:99"),
            ("OTEL_METRICS_EXPORTER", "none"),
        ]);
        assert_eq!(places(&settings), ["https://c.example/otlp/v1/traces?key=1", "http://[::1]:99/"]);
        assert!(warnings.is_empty(), "{warnings:?}");
        let (settings, _) = read(&[("OTEL_TRACES_EXPORTER", "otlp")]);
        assert_eq!(places(&settings), ["http://localhost:4318/v1/traces"]);
    }

    #[test]
    fn reads_headers_and_the_resource() {
        let (settings, _) = read(&[
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://c"),
            ("OTEL_EXPORTER_OTLP_HEADERS", "Authorization=Basic%20YTpi==, x-a = 1"),
            ("OTEL_RESOURCE_ATTRIBUTES", "service.name=no,service.version=2%2C5"),
            ("OTEL_SERVICE_NAME", "shop"),
            ("OTEL_BSP_MAX_QUEUE_SIZE", "100"),
        ]);
        let (way, sizes) = &settings.ways[0];
        let headers = [("Authorization", "Basic YTpi=="), ("x-a", "1")].map(|(n, v)| (n.to_string(), v.to_string()));
        assert_eq!(way.headers, headers);
        assert_eq!(*sizes, Sizes { waiting: 100, batch: 100 });
        assert_eq!((&*settings.resource["service.name"], &*settings.resource["service.version"]), ("shop", "2,5"));
        assert_eq!(settings.resource["service.instance.id"].len(), 36);
    }

    #[test]
    fn warns_without_showing_keys() {
        let (settings, warnings) = read(&[
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://c"),
            ("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", "http://me:hunter22@c"),
            ("OTEL_EXPORTER_OTLP_HEADERS", "hunter22"),
            ("OTEL_EXPORTER_OTLP_LOGS_PROTOCOL", "grpc"),
            ("OTEL_METRICS_EXPORTER", "prometheus"),
            ("OTEL_METRIC_EXPORT_INTERVAL", "0"),
        ]);
        assert_eq!(settings.ways.len(), 2);
        let all = warnings.join("\n");
        for wanted in
            ["TRACES_ENDPOINT takes", "HEADERS takes", "LOGS_PROTOCOL is `grpc`", "`--metrics`", "from 1, not `0`"]
        {
            assert!(all.contains(wanted), "no {wanted} in {all}");
        }
        assert!(!all.contains("hunter22"), "{all}");
        // Nobody can add a header of their own through a value.
        assert!(!is_header(&("a".into(), "b\r\nc: d".into())));
    }

    #[test]
    fn keeps_only_so_many() {
        let (settings, _) = read(&[
            ("OTEL_LOGS_EXPORTER", "otlp"),
            ("OTEL_BLRP_MAX_QUEUE_SIZE", "3"),
            ("OTEL_BLRP_MAX_EXPORT_BATCH_SIZE", "2"),
        ]);
        let telemetry = Telemetry::new(settings).expect("logs to send");
        let queue = telemetry.logs.as_ref().expect("a queue");
        for _ in 0..5 {
            let record = Record { at: 1.0, severity: 9, level: "INFO", text: "a", attributes: vec![], place: None };
            telemetry.record(&record);
        }
        let (batch, more, lost) = queue.take();
        assert_eq!((batch.len(), more, lost), (2, 1, 2));
        assert_eq!(queue.take().2, 0);
    }

    #[test]
    fn reads_ids() {
        assert_eq!(id::<2>("0aFF"), Some([10, 255]));
        assert_eq!(id::<2>("0aF"), None);
        assert_eq!(id::<2>("0aFg"), None);
        assert_eq!(nanos(1_767_100_000_123.456), 1_767_100_000_123_456_000);
    }
}
