//! The connections from visitors, on Rama. Nothing else here knows about it.

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime};

use rama::bytes::Bytes;
use rama::error::BoxError;
use rama::graceful::Scope;
use rama::http::body::util::BodyExt;
use rama::http::body::{Frame, StreamingBody};
use rama::http::headers::{Date, HeaderMapExt};
use rama::http::server::HttpServer;
use rama::http::{Body, HeaderMap, HeaderName, HeaderValue, Method, Response, StatusCode};
use rama::service::service_fn;
use rama::tcp::server::TcpListener;
use rama::tcp::TcpStream;
use rama::Service;
use tokio::sync::{mpsc, oneshot};

use crate::address;
use crate::engine::Event;

/// The most that a request can send. nginx has the same limit unless told otherwise.
const MAX_BODY: usize = 1024 * 1024;
const MAX_HEADERS: usize = 32 * 1024;
/// How long a visitor can take to send the next part of a request's body.
const PATIENCE: Duration = Duration::from_secs(60);
/// How long requests can go on after Ctrl+C.
const GRACE: Duration = Duration::from_secs(3);

/// A request, all of it.
pub struct Request {
    pub id: u64,
    pub method: String,
    pub path: Vec<u8>,
    /// The path as it was sent.
    pub raw_path: String,
    pub query: Vec<(Vec<u8>, Vec<u8>)>,
    /// With names in lower case, each only once.
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: Vec<u8>,
    pub answer: oneshot::Sender<Answer>,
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
    content: Content,
}

impl Answer {
    /// Fails if a status or header can't be sent.
    pub fn new(status: u16, headers: &[(Vec<u8>, Vec<u8>)], content: Content) -> Result<Answer, String> {
        // Those from 100 to 199 only announce another answer.
        let status = StatusCode::from_u16(status).ok().filter(|s| s.as_u16() >= 200);
        let status = status.ok_or("a response needs a status from 200 to 999")?;
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            let shown = String::from_utf8_lossy(name);
            let name = HeaderName::from_bytes(name).map_err(|_| format!("`{shown}` can't be the name of a header"))?;
            // A line break would let the value add headers of its own.
            let value = HeaderValue::from_bytes(value).map_err(|_| {
                format!("the header `{shown}` has a line break or another character that can't be sent")
            })?;
            // These follow from the content.
            if !matches!(name.as_str(), "content-length" | "transfer-encoding" | "connection") {
                map.append(name, value);
            }
        }
        Ok(Answer { status, headers: map, content })
    }
}

/// Tells when a visitor leaves before the answer has ended.
struct Watch {
    id: u64,
    events: Sender<Event>,
    ended: bool,
}

impl Drop for Watch {
    fn drop(&mut self) {
        if !self.ended {
            let _ = self.events.send(Event::Left(self.id));
        }
    }
}

struct Parts {
    parts: mpsc::Receiver<Vec<u8>>,
    finished: Arc<AtomicBool>,
    watch: Watch,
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
                (!self.finished.load(Ordering::Acquire)).then(|| Err("the answer broke off".into()))
            }
        })
    }
}

fn plain(status: StatusCode, text: &'static str) -> Response {
    let mut response = Response::new(Body::from(text));
    *response.status_mut() = status;
    response.headers_mut().insert("content-type", HeaderValue::from_static("text/plain; charset=utf-8"));
    response
}

/// Read all that a request sends, or say what to answer to one that can't be read.
async fn read_body(headers: &HeaderMap, mut body: Body) -> Result<Vec<u8>, (StatusCode, &'static str)> {
    const TOO_LARGE: (StatusCode, &str) = (StatusCode::PAYLOAD_TOO_LARGE, "That is too large.\n");
    let length = headers.get("content-length").and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    if length.is_some_and(|n| n > MAX_BODY as u64) {
        return Err(TOO_LARGE);
    }
    let mut out = Vec::new();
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
                out.extend_from_slice(&data);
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

async fn respond(request: rama::http::Request, events: Sender<Event>) -> Response {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let (parts, body) = request.into_parts();
    let raw_path = parts.uri.path_or_root().into_owned();
    let Some(path) = address::path(&raw_path) else {
        return plain(StatusCode::BAD_REQUEST, "The address is broken.\n");
    };
    let query = parts.uri.query().map(|q| address::query(&q.as_encoded_str())).unwrap_or_default();
    let body = match read_body(&parts.headers, body).await {
        Ok(body) => body,
        Err((status, text)) => return plain(status, text),
    };
    let (sender, answer) = oneshot::channel();
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let head = parts.method == Method::HEAD;
    let request = Request {
        id,
        method: parts.method.as_str().to_string(),
        path,
        raw_path,
        query,
        headers: read_headers(&parts.headers),
        body,
        answer: sender,
    };
    let failed = || plain(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong.\n");
    let mut watch = Watch { id, events, ended: false };
    if watch.events.send(Event::Request(Box::new(request))).is_err() {
        return failed();
    }
    let answer = answer.await;
    let Ok(Answer { status, headers, content }) = answer else {
        watch.ended = true;
        return failed();
    };
    let length = if let Content::Whole(text) = &content { Some(text.len()) } else { None };
    let body = match content {
        Content::Parts(parts, finished) => Body::new(Parts { parts, finished, watch }),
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

/// Answer visitors until a signal to stop, and then until the last request has ended, but
/// not for long.
pub async fn serve(listener: std::net::TcpListener, events: Sender<Event>) -> Result<(), String> {
    let scope = Scope::new().with_default_signal().with_grace(GRACE);
    let listener = TcpListener::try_from_std_tcp_listener(listener, scope.clone_weak()).map_err(|e| e.to_string())?;
    let mut http = HttpServer::new_http1(scope.clone_weak());
    http.http1_mut().set_max_header_size(MAX_HEADERS);
    let answer = service_fn(move |request: rama::http::Request| {
        let events = events.clone();
        async move {
            let mut response = respond(request, events).await;
            response.headers_mut().typed_insert(Date::from(SystemTime::now()));
            Ok::<_, Infallible>(response)
        }
    });
    let http = Arc::new(http.service(Arc::new(answer)));
    let connection = service_fn(move |stream: TcpStream| {
        let http = http.clone();
        async move {
            // Small parts of an answer go out at once.
            let _ = stream.stream.set_nodelay(true);
            http.serve(stream).await
        }
    });
    tokio::select! {
        () = listener.serve(Arc::new(connection)) => {}
        () = scope.cancelled() => {}
    }
    let _ = scope.join_once_cancelled().await;
    Ok(())
}
