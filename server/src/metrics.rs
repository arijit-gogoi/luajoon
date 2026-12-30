//! Counters and timings: those of all requests, which the server takes by itself, and those of the
//! program, for `luajoon.metrics`. They are outside of Lua, so that they add up over all Luas and
//! outlast one that is replaced. `web.rs` shows them, but never to visitors, and `telemetry.rs` sends them.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::mails::escape;
use crate::protobuf::{Message, Value as Attribute};
use crate::telemetry::since_1970;

/// The longest time that each part of a timing has, in milliseconds. One more part has the rest.
/// All of [`STANDARD`] have to be among them.
const BOUNDS: [f64; 18] =
    [1.0, 2.5, 5.0, 10.0, 25.0, 50.0, 75.0, 100.0, 250.0, 500.0, 750.0, 1e3, 2.5e3, 5e3, 7.5e3, 1e4, 3e4, 6e4];
/// Those that OpenTelemetry wants for requests.
const STANDARD: [f64; 14] = [5.0, 10.0, 25.0, 50.0, 75.0, 100.0, 250.0, 500.0, 750.0, 1e3, 2.5e3, 5e3, 7.5e3, 1e4];
/// How many different labels one metric can have. Without a limit, a label with something that
/// visitors choose would fill the memory.
const MAX_SERIES: usize = 1000;
/// Counts all that came after those, so that the sum stays right. OpenTelemetry has the same.
const OVERFLOW: &str = "overflow=\"true\"";
/// The route of a request that no `route` has taken. A route always begins with `/`.
const NO_ROUTE: &str = "none";
/// Stands for the status of a request whose visitor left before the answer.
const LEFT: u16 = 0;
const METHODS: [&str; 9] = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "QUERY", "other"];
/// Stands beside the methods for a `GET` of a page that a browser loaded before anyone had clicked. It may never be
/// seen, so it doesn't count among those that were asked for.
const EARLY: &str = "prefetch";

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|e| e.into_inner())
}

/// How long something took, each time.
#[derive(Clone, Default)]
struct Times {
    parts: [u64; BOUNDS.len() + 1],
    count: u64,
    sum: f64,
    longest: f64,
}

impl Times {
    fn add(&mut self, ms: f64) {
        self.parts[BOUNDS.partition_point(|bound| *bound < ms)] += 1;
        self.count += 1;
        self.sum += ms;
        self.longest = self.longest.max(ms);
    }

    fn join(&mut self, other: &Times) {
        for (n, more) in self.parts.iter_mut().zip(other.parts) {
            *n += more;
        }
        self.count += other.count;
        self.sum += other.sum;
        self.longest = self.longest.max(other.longest);
    }

    /// A `HistogramDataPoint` in seconds, with only these of the bounds.
    fn otlp(&self, m: &mut Message, bounds: &[f64], attributes: &[(&str, Attribute)], (start, now): (u64, u64)) {
        m.message(1, |m| {
            m.fixed64(2, start);
            m.fixed64(3, now);
            m.fixed64(4, self.count);
            m.double(5, self.sum / 1000.0);
            let mut parts = vec![0; bounds.len() + 1];
            for (at, n) in self.parts.iter().enumerate() {
                let part = BOUNDS.get(at).map_or(bounds.len(), |b| bounds.partition_point(|wanted| wanted < b));
                parts[part] += n;
            }
            m.packed(6, parts.into_iter());
            m.packed(7, bounds.iter().map(|b| (b / 1000.0).to_bits()));
            for (name, value) in attributes {
                m.attribute(9, name, value);
            }
            m.double(12, self.longest / 1000.0);
        });
    }

    /// The time within which this share of them ended, as exactly as the parts say: no less than
    /// it really was.
    fn within(&self, share: f64) -> f64 {
        let wanted = (self.count as f64 * share).ceil() as u64;
        let mut seen = 0;
        for (n, bound) in self.parts.iter().zip(BOUNDS) {
            seen += n;
            if seen >= wanted {
                return bound.min(self.longest);
            }
        }
        self.longest
    }

    /// The lines of a histogram, in seconds.
    fn text(&self, name: &str, labels: &str, out: &mut String) {
        let comma = if labels.is_empty() { "" } else { "," };
        let mut seen = 0;
        for (n, bound) in self.parts.iter().zip(BOUNDS) {
            seen += n;
            let _ = writeln!(out, "{name}_bucket{{{labels}{comma}le=\"{}\"}} {seen}", bound / 1000.0);
        }
        let _ = writeln!(out, "{name}_bucket{{{labels}{comma}le=\"+Inf\"}} {}", self.count);
        line(out, &format!("{name}_sum"), labels, self.sum / 1000.0);
        line(out, &format!("{name}_count"), labels, self.count as f64);
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Counter,
    Gauge,
    Timing,
}

impl Kind {
    pub fn read(name: &str) -> Option<Kind> {
        Some(match name {
            "counter" => Kind::Counter,
            "gauge" => Kind::Gauge,
            "timing" => Kind::Timing,
            _ => return None,
        })
    }
}

enum Value {
    Number(f64),
    Times(Box<Times>),
}

/// What the program does to one of its metrics.
pub enum Change {
    Add(f64),
    Set(f64),
    /// It took so many milliseconds.
    Time(f64),
}

/// A metric of the program.
struct Own {
    name: String,
    about: String,
    kind: Kind,
    /// By their labels, as `metrics.lua` writes them.
    series: BTreeMap<String, Value>,
}

/// The name of a method by its position, also of what isn't one.
fn method(at: usize) -> &'static str {
    METHODS.get(at).copied().unwrap_or(EARLY)
}

/// The requests with one method and route.
#[derive(Clone, Default)]
struct Requests {
    /// By status, or [`LEFT`], and whether they came over https. With the times of all.
    ended: BTreeMap<(u16, bool), Times>,
    /// Only of those that the program got.
    times: Times,
    /// Answers that broke off.
    broken: u64,
}

#[derive(Default)]
struct Routes {
    names: Vec<String>,
    numbers: HashMap<String, usize>,
}

pub struct Metrics {
    /// By the positions of route and method. Route 0 is none.
    requests: Mutex<BTreeMap<(usize, usize), Requests>>,
    /// By method, and whether they came over https.
    open: [[AtomicU64; 2]; METHODS.len() + 1],
    routes: Mutex<Routes>,
    own: Mutex<Vec<Own>>,
    since: SystemTime,
}

impl Default for Metrics {
    fn default() -> Metrics {
        Metrics {
            requests: Mutex::default(),
            open: Default::default(),
            routes: Mutex::default(),
            own: Mutex::default(),
            since: SystemTime::now(),
        }
    }
}

/// Where a Lua writes the number of the route that a request has taken.
pub type Route = Arc<AtomicUsize>;

/// A request, from its start to the end of its answer. It counts as soon as the answer begins, since
/// a page that changes while it is open can take a day to end.
pub struct Counted {
    metrics: Arc<Metrics>,
    method: usize,
    pub route: Route,
    /// Whether it came over https, to a server in front of this one.
    secure: bool,
    since: Instant,
    /// When the program got it.
    given: Option<Instant>,
    answered: bool,
}

impl Counted {
    pub fn new(metrics: Arc<Metrics>, method: &str, early: bool, secure: bool) -> Counted {
        // Visitors can make up methods.
        let method = match early {
            true => METHODS.len(),
            false => METHODS.iter().position(|m| *m == method).unwrap_or(METHODS.len() - 1),
        };
        metrics.open[method][usize::from(secure)].fetch_add(1, Ordering::Relaxed);
        let (route, since) = (Route::default(), Instant::now());
        Counted { metrics, method, route, secure, since, given: None, answered: false }
    }

    /// The program gets it now.
    pub fn give(&mut self) {
        self.given = Some(Instant::now());
    }

    pub fn answer(&mut self, status: u16) {
        self.answered = true;
        let took = self.given.unwrap_or(self.since).elapsed().as_secs_f64() * 1000.0;
        self.change(|these| {
            these.ended.entry((status, self.secure)).or_default().add(took);
            if self.given.is_some() {
                these.times.add(took);
            }
        });
    }

    /// The answer has broken off after it had begun.
    pub fn broke(&self) {
        self.change(|these| these.broken += 1);
    }

    fn change(&self, how: impl FnOnce(&mut Requests)) {
        let key = (self.route.load(Ordering::Relaxed), self.method);
        how(lock(&self.metrics.requests).entry(key).or_default());
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        if !self.answered {
            // How long they have waited counts too, or the slowest pages would look fast.
            self.answer(LEFT);
        }
        self.metrics.open[self.method][usize::from(self.secure)].fetch_sub(1, Ordering::Relaxed);
    }
}

fn line(out: &mut String, name: &str, labels: &str, value: f64) {
    let _ = match labels {
        "" => write!(out, "{name} "),
        _ => write!(out, "{name}{{{labels}}} "),
    };
    let _ = match value {
        f64::INFINITY => writeln!(out, "+Inf"),
        f64::NEG_INFINITY => writeln!(out, "-Inf"),
        value => writeln!(out, "{value}"),
    };
}

fn head(out: &mut String, name: &str, about: &str, kind: Kind) {
    let kind = match kind {
        Kind::Counter => "counter",
        Kind::Gauge => "gauge",
        Kind::Timing => "histogram",
    };
    let about = about.replace('\\', "\\\\").replace('\n', "\\n");
    let _ = writeln!(out, "# HELP {name} {about}\n# TYPE {name} {kind}");
}

/// A value for a label.
fn quoted(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
}

/// The requests of one route and method, as the page shows them.
struct Row {
    method: &'static str,
    route: String,
    requests: Requests,
}

impl Row {
    fn labels(&self) -> String {
        format!("method=\"{}\",route=\"{}\"", self.method, quoted(&self.route))
    }

    fn count(&self, which: impl Fn(u16) -> bool) -> u64 {
        self.requests.ended.iter().filter(|((status, _), _)| which(*status)).map(|(_, t)| t.count).sum()
    }

    fn all(&self) -> u64 {
        self.count(|_| true)
    }

    fn errors(&self) -> u64 {
        self.count(|status| status >= 500) + self.requests.broken
    }
}

impl Metrics {
    /// The number of a route, for [`Route`]. Programs have only so many.
    pub fn route(&self, path: &str) -> usize {
        let mut routes = lock(&self.routes);
        if let Some(number) = routes.numbers.get(path) {
            return *number;
        }
        routes.names.push(path.to_string());
        let number = routes.names.len();
        routes.numbers.insert(path.to_string(), number);
        number
    }

    /// The number of a metric of the program. Every Lua asks for it, and gets the same. Fails if
    /// the name is another kind of metric already.
    pub fn declare(&self, name: &str, about: &str, kind: Kind) -> Result<usize, &'static str> {
        let mut own = lock(&self.own);
        if let Some(at) = own.iter().position(|m| m.name == name) {
            return if own[at].kind == kind { Ok(at) } else { Err("another kind of metric has this name already") };
        }
        own.push(Own { name: name.to_string(), about: about.to_string(), kind, series: BTreeMap::new() });
        Ok(own.len() - 1)
    }

    pub fn change(&self, metric: usize, labels: &str, change: Change) {
        let mut own = lock(&self.own);
        let Some(metric) = own.get_mut(metric) else { return };
        let mut labels = labels;
        if metric.series.len() >= MAX_SERIES && !metric.series.contains_key(labels) {
            if !metric.series.contains_key(OVERFLOW) {
                eprintln!(
                    "luajoon: the metric `{}` has {MAX_SERIES} different labels, so more are counted together. \
                     Labels are for a few kinds of things, not for every visitor or page",
                    metric.name
                );
            }
            labels = OVERFLOW;
        }
        if !metric.series.contains_key(labels) {
            let new = if metric.kind == Kind::Timing { Value::Times(Box::default()) } else { Value::Number(0.0) };
            metric.series.insert(labels.to_string(), new);
        }
        match (metric.series.get_mut(labels), change) {
            (Some(Value::Number(n)), Change::Add(by)) => *n += by,
            (Some(Value::Number(n)), Change::Set(value)) => *n = value,
            (Some(Value::Times(times)), Change::Time(ms)) => times.add(ms),
            _ => {}
        }
    }

    /// The value now, or for a timing how many there were.
    pub fn read(&self, metric: usize, labels: &str) -> f64 {
        match lock(&self.own).get(metric).and_then(|m| m.series.get(labels)) {
            Some(Value::Number(n)) => *n,
            Some(Value::Times(times)) => times.count as f64,
            None => 0.0,
        }
    }

    /// The requests, those with the most first.
    fn rows(&self) -> Vec<Row> {
        // A copy, so that no request waits while this is written.
        let requests = lock(&self.requests).clone();
        let routes = lock(&self.routes);
        let row = |((route, at), requests): ((usize, usize), Requests)| {
            let route = route.checked_sub(1).and_then(|at| routes.names.get(at)).map_or(NO_ROUTE, String::as_str);
            Row { method: method(at), route: route.to_string(), requests }
        };
        let mut rows: Vec<Row> = requests.into_iter().map(row).collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.all()));
        rows
    }

    /// How many requests haven't ended.
    fn open(&self) -> u64 {
        self.open.iter().flatten().map(|n| n.load(Ordering::Relaxed)).sum()
    }

    fn since(&self) -> Duration {
        self.since.duration_since(UNIX_EPOCH).unwrap_or_default()
    }

    /// Everything, in the format of Prometheus.
    pub fn text(&self) -> String {
        let mut out = String::new();
        let rows = self.rows();
        let name = "luajoon_requests_total";
        head(&mut out, name, "Requests by status, which is `left` if the visitor didn't wait.", Kind::Counter);
        for row in &rows {
            let mut ended: BTreeMap<u16, u64> = BTreeMap::new();
            for ((status, _), times) in &row.requests.ended {
                *ended.entry(*status).or_default() += times.count;
            }
            for (status, n) in &ended {
                let status = if *status == LEFT { "left".to_string() } else { status.to_string() };
                line(&mut out, name, &format!("{},status=\"{status}\"", row.labels()), *n as f64);
            }
        }
        let name = "luajoon_request_seconds";
        head(&mut out, name, "How long the program took until the answer began.", Kind::Timing);
        for row in rows.iter().filter(|r| r.requests.times.count > 0) {
            row.requests.times.text(name, &row.labels(), &mut out);
        }
        let name = "luajoon_answers_broken_total";
        head(&mut out, name, "Answers that broke off after they had begun.", Kind::Counter);
        for row in rows.iter().filter(|r| r.requests.broken > 0) {
            line(&mut out, name, &row.labels(), row.requests.broken as f64);
        }
        let name = "luajoon_requests_open";
        head(&mut out, name, "Requests that haven't ended.", Kind::Gauge);
        line(&mut out, name, "", self.open() as f64);
        let name = "luajoon_start_time_seconds";
        head(&mut out, name, "When the server started, in seconds since 1970.", Kind::Gauge);
        line(&mut out, name, "", self.since().as_secs() as f64);
        for metric in lock(&self.own).iter() {
            head(&mut out, &metric.name, &metric.about, metric.kind);
            for (labels, value) in &metric.series {
                match value {
                    Value::Number(n) => line(&mut out, &metric.name, labels, *n),
                    Value::Times(times) => times.text(&metric.name, labels, &mut out),
                }
            }
        }
        out
    }

    /// Everything, as `Metric` messages of OpenTelemetry's protocol, with its names for what it has a name for.
    /// It knows nothing of answers that broke off; those fail in the trace.
    pub fn otlp(&self, now: SystemTime) -> Vec<Vec<u8>> {
        let time = (since_1970(self.since), since_1970(now));
        let mut out = Vec::new();
        let mut requests: BTreeMap<_, Times> = BTreeMap::new();
        for ((route, method), these) in lock(&self.requests).iter() {
            for ((status, secure), times) in &these.ended {
                // Pages that a browser loaded early are requests like any others here.
                let key = (*route, standard_method(*method), *status, *secure);
                requests.entry(key).or_default().join(times);
            }
        }
        if !requests.is_empty() {
            let routes = lock(&self.routes).names.clone();
            let about = "Duration of HTTP server requests.";
            out.push(metric("http.server.request.duration", about, "s", HISTOGRAM, |m| {
                for ((route, method, status, secure), times) in &requests {
                    let mut all = about_request(method, *secure);
                    if let Some(route) = route.checked_sub(1).and_then(|at| routes.get(at)) {
                        all.push(("http.route", route.as_str().into()));
                    }
                    match *status {
                        LEFT => all.push(("error.type", "client_disconnected".into())),
                        status => {
                            all.push(("http.response.status_code", Attribute::Whole(status.into())));
                            if status >= 500 {
                                all.push(("error.type", status.to_string().as_str().into()));
                            }
                        }
                    }
                    times.otlp(m, &STANDARD, &all, time);
                }
            }));
            let mut open: BTreeMap<_, u64> = BTreeMap::new();
            for (at, both) in self.open.iter().enumerate() {
                for (secure, n) in [false, true].into_iter().zip(both) {
                    *open.entry((standard_method(at), secure)).or_default() += n.load(Ordering::Relaxed);
                }
            }
            let seen = |method: &str, secure: bool| requests.keys().any(|(_, m, _, s)| *m == method && *s == secure);
            let about = "Number of active HTTP server requests.";
            out.push(metric("http.server.active_requests", about, "{request}", UP_AND_DOWN, |m| {
                for ((method, secure), n) in &open {
                    if *n > 0 || seen(method, *secure) {
                        number(m, *n as f64, &about_request(method, *secure), time);
                    }
                }
            }));
        }
        for own in lock(&self.own).iter().filter(|own| !own.series.is_empty()) {
            // These endings are Prometheus's way to say what OpenTelemetry has fields for.
            let (ending, unit, shape) = match own.kind {
                Kind::Counter => ("_total", "", ONLY_UP),
                Kind::Gauge => ("", "", GAUGE),
                Kind::Timing => ("_seconds", "s", HISTOGRAM),
            };
            let name = own.name.strip_suffix(ending).unwrap_or(&own.name);
            out.push(metric(name, &own.about, unit, shape, |m| {
                for (labels, value) in &own.series {
                    let labels = if labels == OVERFLOW {
                        vec![("otel.metric.overflow".to_string(), Attribute::Yes(true))]
                    } else {
                        read_labels(labels)
                    };
                    let labels: Vec<_> = labels.iter().map(|(name, value)| (name.as_str(), value.clone())).collect();
                    match value {
                        Value::Number(n) => number(m, *n, &labels, time),
                        Value::Times(times) => times.otlp(m, &BOUNDS, &labels, time),
                    }
                }
            }));
        }
        out
    }

    /// Everything, as a page for people. `text` is the address of the same for programs.
    pub fn page(&self, text: &str) -> String {
        let rows = self.rows();
        let sum = |of: fn(&Row) -> u64| rows.iter().map(of).sum::<u64>();
        let running = self.since.elapsed().unwrap_or_default();
        let mut out = format!(
            "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
             <meta name=\"viewport\" content=\"width=device-width\"><meta http-equiv=\"refresh\" content=\"5\">\
             <title>Metrics</title><style>{STYLE}</style></head><body><h1>Metrics</h1>\
             <p>Since the program started, {} ago. The same <a href=\"{text}\">for Prometheus</a>.</p>\
             <dl><div><dt>Requests</dt><dd>{}</dd></div><div><dt>Errors</dt><dd>{}</dd></div>\
             <div><dt>Open now</dt><dd>{}</dd></div></dl><h2>Requests</h2>",
            period(running),
            sum(|row| if row.method == EARLY { 0 } else { row.all() }),
            sum(Row::errors),
            self.open(),
        );
        if rows.is_empty() {
            out += "<p>None yet.</p>";
        } else {
            out += "<div class=\"wide\"><table><tr><th>Route</th><th>Requests</th><th>Errors</th><th>Refused</th>\
                    <th>Left</th><th>Half within</th><th>95% within</th><th>Slowest</th></tr>";
        }
        for row in &rows {
            let errors = row.errors();
            let route = if row.route == NO_ROUTE { "without a route" } else { &row.route };
            let _ = write!(
                out,
                "<tr><td>{} {}</td><td>{}</td><td{}>{errors}</td><td>{}</td><td>{}</td>",
                row.method,
                escape(route),
                row.all(),
                if errors > 0 { " class=\"bad\"" } else { "" },
                row.count(|status| (400..500).contains(&status)),
                row.count(|status| status == LEFT),
            );
            times(&row.requests.times, &mut out);
            out += "</tr>";
        }
        if !rows.is_empty() {
            if rows.iter().any(|row| row.method == EARLY) {
                out += "</table></div><p>With <code>prefetch</code> are pages that a browser loaded before anyone had \
                        clicked. The number at the top leaves them out. If the visitor then opens one, no other request comes.</p><p>";
            } else {
                out += "</table></div><p>";
            }
            out += "Errors are answers with a status from 500, and those that broke off. Refused are \
                    those from 400 to 499, such as for a page that doesn't exist. Who left didn't wait for the \
                    answer. The times are until the answer began, rounded up.</p>";
        }
        let own = lock(&self.own);
        if !own.is_empty() {
            out += "<h2>From the program</h2>";
        }
        for metric in own.iter() {
            let _ = write!(out, "<h3>{}</h3><p>{}</p>", escape(&metric.name), escape(&metric.about));
            let timing = metric.kind == Kind::Timing;
            if metric.series.is_empty() {
                out += "<p>Nothing yet.</p>";
                continue;
            }
            out += "<div class=\"wide\"><table><tr><th>Labels</th>";
            out += if timing {
                "<th>Count</th><th>Half within</th><th>95% within</th><th>Slowest</th></tr>"
            } else {
                "<th>Value</th></tr>"
            };
            for (labels, value) in &metric.series {
                let _ = write!(out, "<tr><td>{}</td>", if labels.is_empty() { "–".into() } else { escape(labels) });
                match value {
                    Value::Number(n) => drop(write!(out, "<td>{n}</td>")),
                    Value::Times(t) => {
                        let _ = write!(out, "<td>{}</td>", t.count);
                        times(t, &mut out);
                    }
                }
                out += "</tr>";
            }
            out += "</table></div>";
        }
        out + "</body></html>"
    }
}

/// What OpenTelemetry calls a method, by its position.
fn standard_method(at: usize) -> &'static str {
    match method(at) {
        EARLY => "GET",
        "other" => "_OTHER",
        method => method,
    }
}

fn about_request(method: &str, secure: bool) -> Vec<(&'static str, Attribute)> {
    let scheme = if secure { "https" } else { "http" };
    vec![("http.request.method", method.into()), ("url.scheme", scheme.into())]
}

/// The number of the field that a `Metric` has its points in, and whether they are a sum that only goes up.
type Shape = (u32, bool);
const GAUGE: Shape = (5, false);
const ONLY_UP: Shape = (7, true);
const UP_AND_DOWN: Shape = (7, false);
const HISTOGRAM: Shape = (9, false);

/// A `Metric`, with the points that `write` gives it.
fn metric(name: &str, about: &str, unit: &str, shape: Shape, write: impl FnOnce(&mut Message)) -> Vec<u8> {
    const SINCE_THE_START: u64 = 2;
    let (field, only_up) = shape;
    let mut m = Message::default();
    m.text(1, name);
    m.text(2, about);
    m.text(3, unit);
    m.message(field, |m| {
        write(m);
        if shape != GAUGE {
            m.uint(2, SINCE_THE_START);
        }
        m.uint(3, only_up.into());
    });
    m.done()
}

/// A `NumberDataPoint`.
fn number(m: &mut Message, value: f64, attributes: &[(&str, Attribute)], (start, now): (u64, u64)) {
    m.message(1, |m| {
        m.fixed64(2, start);
        m.fixed64(3, now);
        match Attribute::number(value) {
            Attribute::Whole(n) => m.fixed64(6, n as u64),
            _ => m.double(4, value),
        }
        for (name, value) in attributes {
            m.attribute(7, name, value);
        }
    });
}

/// Labels as `metrics.lua` writes them, such as `kind="tea",size="a \"b\""`.
fn read_labels(text: &str) -> Vec<(String, Attribute)> {
    let (mut out, mut rest) = (Vec::new(), text);
    while let Some((name, after)) = rest.split_once("=\"") {
        let (mut value, mut letters) = (String::new(), after.char_indices());
        rest = "";
        while let Some((at, letter)) = letters.next() {
            match letter {
                '"' => {
                    rest = after[at + 1..].trim_start_matches(',');
                    break;
                }
                '\\' => match letters.next() {
                    Some((_, 'n')) => value.push('\n'),
                    Some((_, letter)) => value.push(letter),
                    None => {}
                },
                letter => value.push(letter),
            }
        }
        out.push((name.to_string(), Attribute::Text(value)));
    }
    out
}

fn times(times: &Times, out: &mut String) {
    for time in [times.within(0.5), times.within(0.95), times.longest] {
        let _ = match times.count {
            0 => write!(out, "<td>–</td>"),
            _ => write!(out, "<td>{}</td>", duration(time)),
        };
    }
}

fn duration(ms: f64) -> String {
    match ms {
        ms if ms < 10.0 => format!("{ms:.1} ms"),
        ms if ms < 1000.0 => format!("{ms:.0} ms"),
        ms => format!("{:.1} s", ms / 1000.0),
    }
}

fn period(time: Duration) -> String {
    let seconds = time.as_secs();
    match seconds {
        0..=59 => format!("{seconds} s"),
        60..=3599 => format!("{} min", seconds / 60),
        3600..=86399 => format!("{} h {} min", seconds / 3600, seconds / 60 % 60),
        _ => format!("{} d {} h", seconds / 86400, seconds / 3600 % 24),
    }
}

/// Whether to show the metrics to who asks from this address, for this `Host`. Someone may
/// open the port to everyone by mistake, or have another server pass everything on.
pub fn may_read(peer: IpAddr, host: Option<&str>, passed_on: bool) -> bool {
    let near = match peer.to_canonical() {
        IpAddr::V4(a) => a.is_loopback() || a.is_private() || a.is_link_local(),
        IpAddr::V6(a) => a.is_loopback() || a.is_unique_local() || a.is_unicast_link_local(),
    };
    // A page from anywhere can give its own domain the address of this computer, and then ask
    // through the browser of someone here. Names without a dot are those of containers.
    let host = host.unwrap_or_default();
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or_default(),
        None => host.split(':').next().unwrap_or_default(),
    };
    let known = !name.is_empty() && (name.parse::<IpAddr>().is_ok() || !name.contains('.'));
    near && known && !passed_on
}

const STYLE: &str = "
  :root { color-scheme: dark light; --line: light-dark(#ddd, #333a46); --soft: light-dark(#666, #a7adba);
    --bad: light-dark(#b3261e, #ff8a80); font: 15px/1.5 system-ui, sans-serif; }
  body { margin: 0 auto; max-width: 64rem; padding: 1.5rem 1rem 3rem;
    background: light-dark(#fff, #111318); color: light-dark(#111, #eceff4); }
  a { color: inherit; }
  h1 { font-size: 1.5rem; margin: 0; }
  h2 { font-size: 1.15rem; margin: 2rem 0 .5rem; }
  h3 { font-size: 1rem; margin: 1.25rem 0 0; }
  p { color: var(--soft); margin: .25rem 0 .75rem; }
  dl { display: flex; flex-wrap: wrap; gap: .75rem 2.5rem; margin: 1.25rem 0; }
  dt, th { color: var(--soft); font-weight: 400; }
  dd { margin: 0; font-size: 1.75rem; font-variant-numeric: tabular-nums; }
  .wide { overflow-x: auto; }
  table { border-collapse: collapse; width: 100%; font-variant-numeric: tabular-nums; }
  th, td { text-align: right; padding: .4rem .75rem; border-bottom: 1px solid var(--line); white-space: nowrap; }
  th:first-child, td:first-child { text-align: left; padding-left: 0; }
  .bad { color: var(--bad); font-weight: 600; }
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_times_into_parts() {
        let mut times = Times::default();
        for ms in [0.2, 1.0, 3.0, 3.0, 40.0, 70_000.0] {
            times.add(ms);
        }
        assert_eq!((times.within(0.5), times.within(0.8), times.within(1.0)), (5.0, 50.0, 70_000.0));
        let mut out = String::new();
        times.text("t", "a=\"b\"", &mut out);
        assert!(out.starts_with("t_bucket{a=\"b\",le=\"0.001\"} 2\nt_bucket{a=\"b\",le=\"0.0025\"} 2\n"), "{out}");
        assert!(out
            .ends_with("le=\"60\"} 5\nt_bucket{a=\"b\",le=\"+Inf\"} 6\nt_sum{a=\"b\"} 70.0472\nt_count{a=\"b\"} 6\n"));
        // Not more than the slowest one took.
        let mut one = Times::default();
        one.add(30.0);
        assert_eq!(one.within(0.5), 30.0);
    }

    #[test]
    fn has_only_so_many_labels() {
        let metrics = Metrics::default();
        let seen = metrics.declare("seen_total", "", Kind::Counter).expect("a new name");
        for i in 0..MAX_SERIES + 5 {
            metrics.change(seen, &format!("page=\"{i}\""), Change::Add(1.0));
        }
        metrics.change(seen, "page=\"0\"", Change::Add(1.0));
        assert_eq!((metrics.read(seen, OVERFLOW), metrics.read(seen, "page=\"0\"")), (5.0, 2.0));
        assert_eq!(metrics.declare("seen_total", "", Kind::Counter), Ok(seen));
        assert!(metrics.declare("seen_total", "", Kind::Gauge).is_err());
    }

    #[test]
    fn counts_requests() {
        let metrics = Arc::new(Metrics::default());
        let route = metrics.route("/notes/:id");
        let mut one = Counted::new(metrics.clone(), "GET", false, true);
        one.route.store(route, Ordering::Relaxed);
        one.give();
        one.answer(200);
        one.broke();
        let left = Counted::new(metrics.clone(), "MADE-UP", false, false);
        Counted::new(metrics.clone(), "GET", true, false).answer(200);
        assert!(metrics.text().contains("\nluajoon_requests_open 2\n"));
        drop((one, left));
        let text = metrics.text();
        assert!(metrics.page("text").contains("<dt>Requests</dt><dd>2</dd>"));
        for wanted in [
            "luajoon_requests_total{method=\"GET\",route=\"/notes/:id\",status=\"200\"} 1\n",
            "luajoon_requests_total{method=\"other\",route=\"none\",status=\"left\"} 1\n",
            "luajoon_request_seconds_count{method=\"GET\",route=\"/notes/:id\"} 1\n",
            "luajoon_answers_broken_total{method=\"GET\",route=\"/notes/:id\"} 1\n",
            "luajoon_requests_total{method=\"prefetch\",route=\"none\",status=\"200\"} 1\n",
            "luajoon_requests_open 0\n",
        ] {
            assert!(text.contains(wanted), "no {wanted} in {text}");
        }
    }

    #[test]
    fn reads_labels_back() {
        let text = |t: &str| Attribute::Text(t.to_string());
        assert_eq!(read_labels(""), []);
        let wanted = [("a".to_string(), text("x\\\"=\"\n,")), ("b".to_string(), text(""))];
        assert_eq!(read_labels(r#"a="x\\\"=\"\n,",b="""#), wanted);
    }

    #[test]
    fn has_the_standard_bounds() {
        assert!(STANDARD.iter().all(|bound| BOUNDS.contains(bound)));
        let mut times = Times::default();
        for ms in [0.5, 5.0, 60.0, 50_000.0] {
            times.add(ms);
        }
        let mut m = Message::default();
        times.otlp(&mut m, &STANDARD, &[], (1, 2));
        let point = m.done();
        let point = crate::protobuf::find(&point, 1).expect("a point");
        let parts: Vec<u8> = crate::protobuf::find(point, 6).expect("the parts").iter().copied().step_by(8).collect();
        assert_eq!(parts, [2, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
    }

    #[test]
    fn hides_from_visitors() {
        let ask = |peer: &str, host| may_read(peer.parse().expect("an address"), host, false);
        for host in ["127.0.0.1:9090", "[::1]:9090", "localhost:9090", "app:9090", "10.0.0.2"] {
            assert!(ask("127.0.0.1", Some(host)), "{host}");
        }
        assert!(ask("::ffff:10.0.0.7", Some("10.0.0.2:9090")));
        assert!(!ask("203.0.113.5", Some("198.51.100.1:9090")));
        assert!(!ask("127.0.0.1", Some("evil.example:9090")));
        assert!(!ask("127.0.0.1", None));
        assert!(!may_read(IpAddr::from([127, 0, 0, 1]), Some("localhost"), true));
    }
}
