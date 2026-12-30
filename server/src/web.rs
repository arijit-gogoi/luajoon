//! The connections from visitors, on Rama. Nothing else here knows about it.

use std::convert::Infallible;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime};

use rama::bytes::Bytes;
use rama::error::BoxError;
use rama::extensions::ExtensionsRef;
use rama::graceful::Scope;
use rama::http::body::util::BodyExt;
use rama::http::body::{Frame, StreamingBody};
use rama::http::headers::{Date, HeaderMapExt};
use rama::http::server::HttpServer;
use rama::http::{Body, HeaderMap, HeaderName, HeaderValue, Method, Response, StatusCode, Version};
use rama::layer::limit::policy::{Policy, PolicyOutput, RateLimitReached};
use rama::net::rate::KeyedRatePolicy;
use rama::net::socket::AsSocketRef;
use rama::net::stream::SocketInfo;
use rama::service::service_fn;
use rama::tcp::server::TcpListener;
use rama::tcp::TcpStream;
use rama::utils::rate::Rate;
use rama::Service;
use tokio::sync::{mpsc, oneshot};

use crate::address;
use crate::desks::{Engines, Seat};
use crate::dev::{self, Dev};
use crate::engine::Event;
use crate::metrics::{self, Counted, Route};
use crate::visitors::{self, Place, Places};
use crate::{mails, uploads, Network, Options};

/// The most that a request can send. nginx has the same limit unless told otherwise.
const MAX_BODY: usize = 1024 * 1024;
const MAX_HEADERS: usize = 32 * 1024;
/// The most that all bodies can hold together, before they are in a Lua. Otherwise a few
/// thousand visitors could fill the memory.
const MAX_BODIES: usize = 256 * 1024 * 1024;
/// What a connection reads ahead.
const BUFFER: usize = 64 * 1024;
/// How long a visitor can take to send the next part of a request's body.
const PATIENCE: Duration = Duration::from_secs(60);
/// How long a visitor can take to receive the next part of an answer.
#[cfg(target_os = "linux")]
const PATIENCE_SENDING: Duration = Duration::from_secs(60);
/// How many addresses to count requests for. Any more aren't limited.
const MAX_ADDRESSES: u64 = 256 * 1024;
/// The part of an address's requests that can be for pages which nobody has asked for yet, so that
/// links that a pointer has rested on never use up what a click needs.
const EARLY_PART: u64 = 10;
/// How often to log that someone is over a limit.
const QUIET: Duration = Duration::from_secs(60);
/// How long requests can go on after Ctrl+C.
const GRACE: Duration = Duration::from_secs(3);

/// How much of a form with files to take from a visitor after the program has decided not to read
/// it, and for how long. Browsers only show an answer once they have sent everything.
const MAX_UNREAD: usize = 64 * 1024 * 1024;
const PATIENCE_UNREAD: Duration = Duration::from_secs(30);

/// The body of a request or a file in it, which counts towards [`MAX_BODIES`].
#[derive(Default)]
pub struct Sent(Vec<u8>);

/// The size of all bodies.
static HELD: AtomicUsize = AtomicUsize::new(0);

impl Sent {
    /// Add a part of a body of `length` bytes, if that is known. Returns whether there was room.
    pub fn add(&mut self, data: &[u8], length: Option<u64>) -> bool {
        // Growing by itself, it could take twice as much memory as it needs.
        if let Some(length) = length.filter(|_| self.0.is_empty()) {
            self.0.reserve_exact(length as usize);
        }
        let before = HELD.fetch_add(data.len(), Ordering::Relaxed);
        self.0.extend_from_slice(data);
        before + data.len() <= MAX_BODIES
    }
}

impl std::ops::Deref for Sent {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for Sent {
    fn drop(&mut self) {
        HELD.fetch_sub(self.0.len(), Ordering::Relaxed);
    }
}

/// Why the rest of a form with files doesn't come.
#[derive(Debug, Clone, Copy)]
pub enum Trouble {
    Slow,
    Broken,
}

/// A form with files that is still on its way, because the program first decides whether it
/// wants it, and how much of it.
pub struct Incoming {
    body: Option<Body>,
    pub boundary: String,
    /// How long it is, if the visitor has said so.
    pub length: Option<u64>,
    runtime: tokio::runtime::Handle,
}

impl Incoming {
    /// The next part, as it comes from the network.
    pub async fn next(&mut self) -> Option<Result<Bytes, Trouble>> {
        loop {
            let problem = match tokio::time::timeout(PATIENCE, self.body.as_mut()?.frame()).await {
                Ok(Some(Ok(frame))) => match frame.into_data() {
                    Ok(data) => return Some(Ok(data)),
                    Err(_) => continue,
                },
                Ok(None) => None,
                Ok(Some(Err(_))) => Some(Err(Trouble::Broken)),
                Err(_) => Some(Err(Trouble::Slow)),
            };
            self.body = None;
            return problem;
        }
    }
}

impl Drop for Incoming {
    fn drop(&mut self) {
        let Some(mut body) = self.body.take() else { return };
        self.runtime.spawn(async move {
            let discard = async {
                let mut unread = 0;
                while let Some(Ok(frame)) = body.frame().await {
                    unread += frame.data_ref().map_or(0, |d| d.len());
                    if unread > MAX_UNREAD {
                        break;
                    }
                }
            };
            let _ = tokio::time::timeout(PATIENCE_UNREAD, discard).await;
        });
    }
}

/// A request, all of it but the files.
pub struct Request {
    pub id: u64,
    pub method: String,
    pub path: Vec<u8>,
    /// The path as it was sent.
    pub raw_path: String,
    /// Who sent it.
    pub address: IpAddr,
    /// Whether that was over https, to a server in front of this one.
    pub https: bool,
    pub query: Vec<(Vec<u8>, Vec<u8>)>,
    /// With names in lower case, each only once.
    pub headers: Vec<(String, Vec<u8>)>,
    /// Empty for a form with files, which is in `incoming`.
    pub body: Sent,
    pub incoming: Option<Incoming>,
    pub answer: oneshot::Sender<Answer>,
    pub seat: Arc<Seat>,
    pub route: Route,
}

/// What follows the headers of an answer.
pub enum Content {
    Nothing,
    Whole(Vec<u8>),
    /// Parts, as they come. The end counts only if the other field says that it's finished.
    Parts(mpsc::Receiver<Vec<u8>>, Arc<AtomicBool>),
}

pub struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    pub content: Content,
}

impl Answer {
    /// An answer without headers and content. Fails if the status can't be sent.
    pub fn new(status: u16) -> Result<Answer, &'static str> {
        // Those from 100 to 199 only announce another answer.
        let status = StatusCode::from_u16(status).ok().filter(|s| s.as_u16() >= 200);
        let status = status.ok_or("a response needs a status from 200 to 999")?;
        Ok(Answer { status, headers: HeaderMap::with_capacity(8), content: Content::Nothing })
    }

    /// Add a header. Fails if it can't be sent.
    pub fn add(&mut self, name: &[u8], value: &[u8]) -> Result<(), String> {
        let shown = || String::from_utf8_lossy(name);
        let name = HeaderName::from_bytes(name).map_err(|_| format!("`{}` can't be the name of a header", shown()))?;
        // A line break would let the value add headers of its own.
        let value = HeaderValue::from_bytes(value).map_err(|_| {
            format!("the header `{}` has a line break or another character that can't be sent", shown())
        })?;
        // These follow from the content.
        if !matches!(name.as_str(), "content-length" | "transfer-encoding" | "connection") {
            self.headers.append(name, value);
        }
        Ok(())
    }
}

/// Tells when a visitor leaves before the answer has ended.
struct Watch {
    id: u64,
    seat: Arc<Seat>,
    ended: bool,
    /// Held until the answer has ended.
    _place: Option<Place>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        if !self.ended {
            self.seat.send(Event::Left(self.id));
        }
    }
}

struct Parts {
    parts: mpsc::Receiver<Vec<u8>>,
    finished: Arc<AtomicBool>,
    watch: Watch,
    counted: Option<Counted>,
}

impl StreamingBody for Parts {
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        self.parts.poll_recv(cx).map(|part| match part {
            Some(part) => Some(Ok(Frame::data(part.into()))),
            None => {
                self.watch.ended = true;
                // The connection then closes, so that nobody takes this for the whole.
                let broken = !self.finished.load(Ordering::Acquire);
                // It ends once, but can be asked again.
                if let Some(counted) = self.counted.take().filter(|_| broken) {
                    counted.broke();
                }
                broken.then(|| Err("the answer broke off".into()))
            }
        })
    }
}

fn plain(status: StatusCode, text: impl Into<Body>) -> Response {
    let mut response = Response::new(text.into());
    *response.status_mut() = status;
    response.headers_mut().insert("content-type", HeaderValue::from_static("text/plain; charset=utf-8"));
    response
}

/// What to answer to a request that the program doesn't get.
type Refusal = (StatusCode, &'static str);

/// Refuse what other servers in front of this one could understand in another way, and
/// what no program expects.
fn check(parts: &rama::http::request::Parts) -> Result<(), Refusal> {
    if parts.method == Method::CONNECT || parts.method == Method::TRACE {
        return Err((StatusCode::METHOD_NOT_ALLOWED, "This method isn't allowed.\n"));
    }
    let host = parts.headers.get("host").map(|h| h.as_bytes());
    let allowed = |b: &u8| b.is_ascii_alphanumeric() || b"-._~:[]!$&'()*+,;=%".contains(b);
    let good = match host {
        Some(host) => !host.is_empty() && host.iter().all(allowed),
        None => parts.version != Version::HTTP_11,
    };
    if !good {
        return Err((StatusCode::BAD_REQUEST, "The request needs a valid Host header.\n"));
    }
    let mut encodings = parts.headers.get_all("transfer-encoding").iter();
    if !encodings.all(|e| e.as_bytes().eq_ignore_ascii_case(b"chunked")) {
        return Err((StatusCode::NOT_IMPLEMENTED, "The body can only be `chunked`.\n"));
    }
    Ok(())
}

fn length(headers: &HeaderMap) -> Option<u64> {
    headers.get("content-length")?.to_str().ok()?.parse().ok()
}

/// What separates the parts of a form with files, if this is one.
fn boundary(headers: &HeaderMap) -> Result<Option<String>, Refusal> {
    let kind = headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default();
    if !uploads::is_form(kind) {
        return Ok(None);
    }
    let boundary = uploads::boundary(kind);
    boundary.map(Some).ok_or((StatusCode::BAD_REQUEST, "The form has no valid boundary.\n"))
}

/// Whether a browser asks for a page before anyone has clicked; see `isPrefetch` in web.lua.
fn is_early(headers: &HeaderMap) -> bool {
    let has = |name: &str, what: &[u8]| {
        headers.get(name).is_some_and(|v| v.as_bytes().windows(what.len()).any(|w| w.eq_ignore_ascii_case(what)))
    };
    has("sec-purpose", b"prefetch") && (has("sec-fetch-dest", b"document") || !headers.contains_key("sec-fetch-dest"))
}

/// Read all that a request sends, or say what to answer to one that can't be read.
async fn read_body(headers: &HeaderMap, mut body: Body) -> Result<Sent, Refusal> {
    const TOO_LARGE: Refusal = (StatusCode::PAYLOAD_TOO_LARGE, "That is too large.\n");
    let length = length(headers);
    if length.is_some_and(|n| n > MAX_BODY as u64) {
        return Err(TOO_LARGE);
    }
    let mut out = Sent::default();
    loop {
        match tokio::time::timeout(PATIENCE, body.frame()).await {
            Err(_) => return Err((StatusCode::REQUEST_TIMEOUT, "That took too long.\n")),
            Ok(None) => return Ok(out),
            Ok(Some(Err(_))) => return Err((StatusCode::BAD_REQUEST, "The request is broken.\n")),
            Ok(Some(Ok(frame))) => {
                let Ok(data) = frame.into_data() else { continue };
                if out.len() + data.len() > MAX_BODY {
                    return Err(TOO_LARGE);
                }
                if !out.add(&data, length) {
                    return Err((StatusCode::SERVICE_UNAVAILABLE, "The server is busy.\n"));
                }
            }
        }
    }
}

/// Every header once. Several of the same name are one list.
fn read_headers(headers: &HeaderMap) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for name in headers.keys() {
        let separator: &[u8] = if name.as_str() == "cookie" { b"; " } else { b", " };
        let all: Vec<&[u8]> = headers.get_all(name).iter().map(|v| v.as_bytes()).collect();
        out.push((name.as_str().to_ascii_lowercase(), all.join(separator)));
    }
    out
}

type Count = KeyedRatePolicy<fn(&IpAddr) -> Result<Option<IpAddr>, BoxError>, IpAddr>;

/// What one address can do.
struct Limits {
    requests: Option<Count>,
    /// Those for pages that a browser loads early, which count in `requests` too.
    early: Option<Count>,
    /// The connections, or behind another server the requests that haven't ended, since that
    /// has the connections.
    places: Option<Arc<Places>>,
    proxies: Vec<Network>,
    logged: Mutex<Option<Instant>>,
    warned: AtomicBool,
}

impl Limits {
    fn new(options: &Options) -> Limits {
        let count = |n| {
            let key: fn(&IpAddr) -> _ = |a| Ok(Some(visitors::group(*a)));
            KeyedRatePolicy::abort(key, Rate::new(n, Duration::from_secs(60))).with_max_keys(MAX_ADDRESSES)
        };
        Limits {
            requests: options.requests.map(count),
            early: options.requests.map(|n| count((n / EARLY_PART).max(1))),
            places: options.connections.map(Places::new),
            proxies: options.proxies.clone(),
            logged: Mutex::default(),
            warned: AtomicBool::new(false),
        }
    }

    /// Whether a connection counts by itself. This computer is never limited, nor are servers
    /// that speak for others.
    fn direct(&self, peer: IpAddr) -> bool {
        !peer.to_canonical().is_loopback() && !visitors::is_proxy(peer, &self.proxies)
    }

    /// Not each time, or those who are over a limit could fill the log.
    fn log(&self, address: IpAddr, what: &str) {
        let mut logged = self.logged.lock().unwrap_or_else(|e| e.into_inner());
        if logged.is_none_or(|t| t.elapsed() >= QUIET) {
            *logged = Some(Instant::now());
            eprintln!("luajoon: {address} {what}. This is logged at most once a minute.");
        }
    }

    /// A place for a connection, if it needs one. Fails if there is none.
    fn connect(&self, peer: IpAddr) -> Result<Option<Place>, ()> {
        let Some(places) = self.places.as_ref().filter(|_| self.direct(peer)) else { return Ok(None) };
        let place = places.take(peer);
        if place.is_none() {
            self.log(peer, "has too many connections (see `--connections`)");
        }
        place.map(Some).ok_or(())
    }

    /// Who sent a request.
    fn visitor(&self, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
        let all: Vec<&str> = headers.get_all("x-forwarded-for").iter().filter_map(|v| v.to_str().ok()).collect();
        let near = match peer.to_canonical() {
            IpAddr::V4(a) => a.is_loopback() || a.is_private(),
            IpAddr::V6(a) => a.is_loopback() || a.is_unique_local(),
        };
        if !all.is_empty() && near && self.proxies.is_empty() && !self.warned.swap(true, Ordering::Relaxed) {
            let peer = peer.to_canonical();
            eprintln!(
                "luajoon: requests come through another server at {peer}. If that is yours, start with `--proxy {peer}`, \
                 or every visitor seems to have that address, and cookies don't get `Secure`"
            );
        }
        visitors::find(peer, &all.join(","), &self.proxies)
    }

    /// Count a request, and give the place that it needs. Fails with the seconds to wait.
    async fn request(&self, peer: IpAddr, visitor: IpAddr, early: bool) -> Result<Option<Place>, u64> {
        if !self.direct(visitor) {
            return Ok(None);
        }
        if let Some(count) = self.early.as_ref().filter(|_| early) {
            // Nobody waits for it, so this isn't worth a line in the log.
            if let PolicyOutput::Abort(_) = count.check(visitor).await.output {
                return Err(1);
            }
        }
        if let Some(count) = &self.requests {
            if let PolicyOutput::Abort(problem) = count.check(visitor).await.output {
                // Otherwise it has too many addresses to count, which isn't this one's fault.
                if let Some(RateLimitReached { retry_after, .. }) = problem.downcast_ref() {
                    self.log(visitor, "sends too many requests (see `--requests`)");
                    return Err(retry_after.as_secs() + 1);
                }
            }
        }
        let Some(places) = self.places.as_ref().filter(|_| !self.direct(peer)) else { return Ok(None) };
        let place = places.take(visitor);
        if place.is_none() {
            self.log(visitor, "has too many requests open (see `--connections`)");
        }
        place.map(Some).ok_or(1)
    }
}

/// Answer a request, and count it.
async fn respond(request: rama::http::Request, engines: Arc<Engines>, limits: &Limits) -> Response {
    let peer = request.extensions().get_ref::<SocketInfo>().map(|s| s.peer_addr().ip_addr());
    let https = peer.is_some_and(|peer| {
        let said = request.headers().get("x-forwarded-proto").and_then(|v| v.to_str().ok()).unwrap_or_default();
        visitors::is_https(peer, said, &limits.proxies)
    });
    let early = is_early(request.headers());
    let mut counted = Some(Counted::new(engines.metrics().clone(), request.method().as_str(), early, https));
    let response = respond_to(request, (peer, https), engines, limits, &mut counted).await;
    if let Some(mut counted) = counted {
        counted.answer(response.status().as_u16());
    }
    response
}

/// The same without counting. An answer in parts takes `counted` with it, and counts by itself.
async fn respond_to(
    request: rama::http::Request,
    (peer, https): (Option<IpAddr>, bool),
    engines: Arc<Engines>,
    limits: &Limits,
    counted: &mut Option<Counted>,
) -> Response {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let Some(peer) = peer else {
        return plain(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong.\n");
    };
    let (parts, body) = request.into_parts();
    let address = limits.visitor(peer, &parts.headers);
    let place = match limits.request(peer, address, is_early(&parts.headers)).await {
        Ok(place) => place,
        Err(seconds) => {
            let mut response = plain(StatusCode::TOO_MANY_REQUESTS, "That is too much at once. Try again later.\n");
            response.headers_mut().insert("retry-after", HeaderValue::from(seconds));
            return response;
        }
    };
    if let Err((status, text)) = check(&parts) {
        return plain(status, text);
    }
    let whole = parts.uri.as_str();
    let (raw_path, query) = address::split(&whole);
    let Some(path) = address::path(raw_path) else {
        return plain(StatusCode::BAD_REQUEST, "The address is broken.\n");
    };
    let read = match boundary(&parts.headers) {
        Ok(Some(boundary)) => {
            let (length, runtime) = (length(&parts.headers), tokio::runtime::Handle::current());
            Ok((Sent::default(), Some(Incoming { body: Some(body), boundary, length, runtime })))
        }
        Ok(None) => read_body(&parts.headers, body).await.map(|body| (body, None)),
        Err(refusal) => Err(refusal),
    };
    let (body, incoming) = match read {
        Ok(read) => read,
        Err((status, text)) => return plain(status, text),
    };
    let (sender, answer) = oneshot::channel();
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let head = parts.method == Method::HEAD;
    let seat = engines.seat(id, format!("{} {}", parts.method, String::from_utf8_lossy(&path)));
    let mut watch = Watch { id, seat: seat.clone(), ended: false, _place: place };
    let request = Request {
        id,
        method: parts.method.as_str().to_string(),
        path,
        raw_path: raw_path.to_string(),
        address,
        https,
        query: address::query(query),
        headers: read_headers(&parts.headers),
        body,
        incoming,
        answer: sender,
        seat,
        route: counted.as_ref().map(|c| c.route.clone()).unwrap_or_default(),
    };
    let failed = || plain(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong.\n");
    if let Some(counted) = counted {
        counted.give();
    }
    watch.seat.send(Event::Request(Box::new(request)));
    let answer = answer.await;
    let Ok(Answer { status, headers, content }) = answer else {
        watch.ended = true;
        return failed();
    };
    let length = if let Content::Whole(text) = &content { Some(text.len()) } else { None };
    let body = match content {
        Content::Parts(parts, finished) => {
            let mut counted = counted.take();
            if let Some(counted) = &mut counted {
                counted.answer(status.as_u16());
            }
            Body::new(Parts { parts, finished, watch, counted })
        }
        content => {
            watch.ended = true;
            match content {
                Content::Whole(text) if !head => Body::from(text),
                _ => Body::empty(),
            }
        }
    };
    let mut response = Response::new(body);
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    if let Some(length) = length {
        response.headers_mut().insert("content-length", HeaderValue::from(length));
    }
    response
}

/// Where the program for a request comes from.
#[derive(Clone)]
pub enum Source {
    Program(Arc<Engines>),
    Dev(Arc<Dev>),
}

/// Answer a request while someone works on the program.
async fn respond_dev(mut request: rama::http::Request, dev: &Dev, limits: &Limits) -> Response {
    let whole = request.uri().as_str().into_owned();
    let (path, query) = address::split(&whole);
    if let Some(own) = path.strip_prefix(dev::OWN) {
        let mut policy = None;
        let (kind, body) = match own {
            "dev.js" => ("text/javascript; charset=utf-8", Body::from(dev::SCRIPT)),
            "news" => {
                let seen = query.strip_prefix("seen=").unwrap_or_default();
                ("text/plain; charset=utf-8", Body::from(dev.news(seen).await))
            }
            _ if own.starts_with("mail") => match dev.mail(&own["mail".len()..]) {
                Some(mails::Answer::Page(page)) => ("text/html; charset=utf-8", Body::from(page)),
                Some(mails::Answer::Latest(number)) => ("text/plain; charset=utf-8", Body::from(number)),
                Some(mails::Answer::Mail(html)) => {
                    policy = Some(mails::POLICY);
                    ("text/html; charset=utf-8", Body::from(html))
                }
                None => return plain(StatusCode::NOT_FOUND, "There is no such mail.\n"),
            },
            "metrics" | "metrics/text" => {
                return match dev.engines().await.1 {
                    Ok(engines) if own == "metrics" => metrics_page(&engines, "metrics/text"),
                    Ok(engines) => metrics_text(&engines),
                    Err(problem) => plain(StatusCode::SERVICE_UNAVAILABLE, problem.to_string()),
                };
            }
            _ => return plain(StatusCode::NOT_FOUND, "`luajoon dev` has nothing here.\n"),
        };
        let mut response = Response::new(body);
        response.headers_mut().insert("content-type", HeaderValue::from_static(kind));
        response.headers_mut().insert("cache-control", HeaderValue::from_static("no-store"));
        if let Some(policy) = policy {
            response.headers_mut().insert("content-security-policy", HeaderValue::from_static(policy));
        }
        return response;
    }
    let header = |name: &str| request.headers().get(name).and_then(|v| v.to_str().ok());
    let page = request.method() != Method::HEAD && dev::is_page(header("sec-fetch-dest"), header("accept"));
    let host = header("host").unwrap_or_default().to_string();
    let sent = request.method() != Method::GET;
    if page {
        // Otherwise the browser could be told to show what it has, with the old script in it.
        request.headers_mut().remove("if-none-match");
        request.headers_mut().remove("if-modified-since");
    }
    let (program, engines) = dev.engines().await;
    let response = match engines {
        Ok(engines) => respond(request, engines, limits).await,
        Err(problem) => plain(StatusCode::INTERNAL_SERVER_ERROR, problem.to_string()),
    };
    // Streams have no length, and have to go out as they come.
    let whole = response.body().size_hint().exact().is_some();
    let kind = response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default();
    let (html, text) = (kind.starts_with("text/html"), kind.starts_with("text/plain"));
    if !page || !whole || !(html || text) || response.headers().contains_key("content-disposition") {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let Ok(body) = body.collect().await else {
        return plain(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong.\n");
    };
    let change = if html { dev::add_script } else { dev::text_page };
    let body = change(&body.to_bytes(), &program, sent);
    parts.headers.insert("content-type", HeaderValue::from_static("text/html; charset=utf-8"));
    parts.headers.insert("content-length", HeaderValue::from(body.len()));
    for (name, value) in &mut parts.headers {
        if name.as_str() == "content-security-policy" {
            let allowed = value.to_str().ok().map(|policy| dev::allow_script(policy, &host));
            if let Some(allowed) = allowed.and_then(|a| HeaderValue::from_str(&a).ok()) {
                *value = allowed;
            }
        }
    }
    Response::from_parts(parts, Body::from(body))
}

/// Show what has been counted, on an address of its own. As a page, and at `/metrics` in the
/// format of Prometheus.
async fn show_metrics(request: rama::http::Request, source: &Source) -> Response {
    let peer = request.extensions().get_ref::<SocketInfo>().map(|s| s.peer_addr().ip_addr());
    let headers = request.headers();
    let host = headers.get("host").and_then(|v| v.to_str().ok());
    let passed_on = ["x-forwarded-for", "forwarded", "via"].iter().any(|name| headers.contains_key(*name));
    if !peer.is_some_and(|peer| metrics::may_read(peer, host, passed_on)) {
        return plain(
            StatusCode::FORBIDDEN,
            "Only computers in the server's own network can see this, by its address.\n",
        );
    }
    if request.method() != Method::GET {
        return plain(StatusCode::METHOD_NOT_ALLOWED, "This method isn't allowed.\n");
    }
    let engines = match source {
        Source::Program(engines) => engines.clone(),
        Source::Dev(dev) => match dev.engines().await.1 {
            Ok(engines) => engines,
            Err(problem) => return plain(StatusCode::SERVICE_UNAVAILABLE, problem.to_string()),
        },
    };
    let whole = request.uri().as_str().into_owned();
    match address::split(&whole).0 {
        "/" => metrics_page(&engines, "metrics"),
        "/metrics" => metrics_text(&engines),
        _ => plain(StatusCode::NOT_FOUND, "There is only `/` and `/metrics`.\n"),
    }
}

fn metrics_text(engines: &Engines) -> Response {
    never_kept("text/plain; version=0.0.4; charset=utf-8", engines.metrics().text())
}

fn metrics_page(engines: &Engines, text: &str) -> Response {
    never_kept("text/html; charset=utf-8", engines.metrics().page(text))
}

fn never_kept(kind: &'static str, body: String) -> Response {
    let mut response = Response::new(Body::from(body));
    response.headers_mut().insert("content-type", HeaderValue::from_static(kind));
    response.headers_mut().insert("cache-control", HeaderValue::from_static("no-store"));
    response
}

/// Answer visitors until a signal to stop, and then until the last request has ended, but
/// not for long.
pub async fn serve(
    listener: std::net::TcpListener,
    metrics: Option<std::net::TcpListener>,
    source: Source,
    options: &Options,
) -> Result<(), String> {
    let limits = Arc::new(Limits::new(options));
    let scope = Scope::new().with_default_signal().with_grace(GRACE);
    let listener = TcpListener::try_from_std_tcp_listener(listener, scope.clone_weak()).map_err(|e| e.to_string())?;
    let mut http = HttpServer::new_http1(scope.clone_weak());
    http.http1_mut().set_max_header_size(MAX_HEADERS);
    http.http1_mut().try_set_max_buf_size(BUFFER).map_err(|e| e.to_string())?;
    if let Some(metrics) = metrics {
        let listener =
            TcpListener::try_from_std_tcp_listener(metrics, scope.clone_weak()).map_err(|e| e.to_string())?;
        let source = source.clone();
        let answer = service_fn(move |request: rama::http::Request| {
            let source = source.clone();
            async move { Ok::<_, Infallible>(show_metrics(request, &source).await) }
        });
        let http = HttpServer::new_http1(scope.clone_weak()).service(Arc::new(answer));
        tokio::spawn(listener.serve(Arc::new(http)));
    }
    let (counted, all) = (limits.clone(), source.clone());
    let answer = service_fn(move |request: rama::http::Request| {
        let (source, limits) = (all.clone(), counted.clone());
        async move {
            let mut response = match source {
                Source::Program(engines) => respond(request, engines, &limits).await,
                Source::Dev(dev) => respond_dev(request, &dev, &limits).await,
            };
            response.headers_mut().typed_insert(Date::from(SystemTime::now()));
            Ok::<_, Infallible>(response)
        }
    });
    let http = Arc::new(http.service(Arc::new(answer)));
    let connection = service_fn(move |stream: TcpStream| {
        let (http, limits) = (http.clone(), limits.clone());
        async move {
            // Without an answer, since this is for a computer that opens as many as it can.
            let Ok(_place) = stream.stream.peer_addr().map_or(Ok(None), |peer| limits.connect(peer.ip())) else {
                return Ok(());
            };
            // Small parts of an answer go out at once.
            let _ = stream.stream.set_nodelay(true);
            // Without this, visitors who ask for much and read nothing would hold it forever.
            #[cfg(target_os = "linux")]
            let _ = stream.as_socket_ref().set_tcp_user_timeout(Some(PATIENCE_SENDING));
            http.serve(stream).await
        }
    });
    tokio::select! {
        () = listener.serve(Arc::new(connection)) => {}
        () = scope.cancelled() => {}
    }
    if let Source::Dev(dev) = &source {
        dev.close();
    }
    let _ = scope.join_once_cancelled().await;
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Tests run beside each other, and all that make a [`Sent`] share [`HELD`].
    pub static USES_HELD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[test]
    fn counts_the_memory_of_bodies() {
        let _alone = USES_HELD.blocking_lock();
        let megabyte = vec![0; 1024 * 1024];
        let mut held: Vec<Sent> = Vec::new();
        let take = |held: &mut Vec<Sent>| {
            let mut body = Sent::default();
            let fits = body.add(&megabyte, Some(1024 * 1024));
            held.push(body);
            fits
        };
        let fitting = (0..300).take_while(|_| take(&mut held)).count();
        assert_eq!(fitting * 1024 * 1024, MAX_BODIES);
        held.clear();
        assert!(take(&mut held));
    }
}
