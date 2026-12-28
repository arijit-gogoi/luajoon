//! Forms with files, for `luajoon.files`. The files stay here, outside of Lua, until the program
//! wants their content as a text.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use futures_util::stream::{self, Stream};
use mlua::{Lua, LuaString, Table, UserData, UserDataMethods};
use multer::Multipart;

use crate::engine::Done;
use crate::web::{Incoming, Sent, Trouble};

const KIND: &str = "multipart/form-data";
/// The most that all texts of a form can hold together, since those go to Lua at once. It is the
/// same as for a form without files.
const MAX_TEXT: usize = 1024 * 1024;
/// The most parts, so that a form of nothing but tiny ones doesn't take forever.
const MAX_PARTS: usize = 1000;

/// The status that says what is wrong with a form, and a text for the visitor.
pub struct Refusal(pub u16, pub String);

/// A file as it came.
struct File {
    field: String,
    name: String,
    /// What the visitor's computer says it is.
    kind: String,
    content: Sent,
}

#[derive(Default)]
pub struct Form {
    fields: Vec<(String, Vec<u8>)>,
    files: Vec<File>,
}

pub fn is_form(kind: &str) -> bool {
    kind.get(..KIND.len()).is_some_and(|k| k.eq_ignore_ascii_case(KIND))
}

pub fn boundary(kind: &str) -> Option<String> {
    multer::parse_boundary(kind).ok().filter(|b| !b.is_empty())
}

fn too_large(limit: u64) -> Refusal {
    let shown = if limit >= 1024 * 1024 { format!("{} MB", limit / 1024 / 1024) } else { format!("{limit} bytes") };
    Refusal(413, format!("this is too large: only {shown} can be sent at once"))
}

/// What went wrong while reading.
fn refusal(e: multer::Error) -> Refusal {
    match e {
        multer::Error::StreamSizeExceeded { limit } => too_large(limit),
        multer::Error::StreamReadFailed(why) => match why.downcast_ref() {
            Some(Trouble::Slow) => Refusal(408, "this took too long to arrive".into()),
            _ => Refusal(400, "the form didn't arrive completely".into()),
        },
        e => Refusal(400, format!("the form is broken: {e}")),
    }
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Trouble {}

/// Read a form of at most `size` bytes with at most `max_files` files.
async fn read<S, O>(stream: S, boundary: String, size: u64, max_files: usize) -> Result<Form, Refusal>
where
    S: Stream<Item = Result<O, Trouble>> + Send + 'static,
    O: Into<rama::bytes::Bytes> + 'static,
{
    let limit = multer::SizeLimit::new().whole_stream(size);
    let mut parts = Multipart::with_constraints(stream, boundary, multer::Constraints::new().size_limit(limit));
    let (mut form, mut count, mut text) = (Form::default(), 0, 0);
    while let Some(mut part) = parts.next_field().await.map_err(refusal)? {
        count += 1;
        if count > MAX_PARTS {
            return Err(Refusal(413, format!("the form has more than {MAX_PARTS} fields")));
        }
        let field = part.name().unwrap_or_default().to_string();
        let name = part.file_name().map(str::to_string);
        let kind = part.content_type().map_or(String::new(), |k| k.essence_str().to_string());
        let mut content = Sent::default();
        while let Some(data) = part.chunk().await.map_err(refusal)? {
            if name.is_none() {
                text += data.len();
                if text > MAX_TEXT {
                    return Err(Refusal(413, "the texts in the form are too long".into()));
                }
            }
            if !content.add(&data, None) {
                return Err(Refusal(503, "the server is busy; try again later".into()));
            }
        }
        match name {
            None => form.fields.push((field, content.to_vec())),
            // What a browser sends if nobody has chosen a file.
            Some(name) if name.is_empty() && content.is_empty() => {}
            Some(_) if form.files.len() >= max_files => {
                let s = if max_files == 1 { "" } else { "s" };
                return Err(Refusal(413, format!("only {max_files} file{s} can be sent at once")));
            }
            Some(name) => form.files.push(File { field, name, kind, content }),
        }
    }
    Ok(form)
}

/// Receive the form of a request.
pub async fn receive(incoming: Incoming, request: u64, size: u64, files: usize) -> Done {
    if incoming.length.is_some_and(|n| n > size) {
        return Done::Unfit(too_large(size));
    }
    let boundary = incoming.boundary.clone();
    let stream = stream::unfold(incoming, |mut i| async move { i.next().await.map(|part| (part, i)) });
    match read(stream, boundary, size, files).await {
        Ok(form) => Done::Form(request, form),
        Err(why) => Done::Unfit(why),
    }
}

/// Read a form that is here already. `kind` is its `Content-Type`.
pub async fn parse(body: Vec<u8>, kind: String, size: u64, files: usize) -> Done {
    let Some(boundary) = boundary(&kind).filter(|_| is_form(&kind)) else {
        let why = "the files are missing: the form needs `enctype=\"multipart/form-data\"`";
        return Done::Unfit(Refusal(415, why.into()));
    };
    match read(stream::iter([Ok(body)]), boundary, size, files).await {
        // No request has the number 0, so these files go when Lua has forgotten them.
        Ok(form) => Done::Form(0, form),
        Err(why) => Done::Unfit(why),
    }
}

/// A file that a program has received, as Lua holds it.
#[derive(Clone)]
pub struct Upload(Rc<RefCell<Option<Arc<Sent>>>>);

impl Upload {
    pub fn new(content: &[u8]) -> Upload {
        let mut sent = Sent::default();
        // The program has it already, so there is no use in refusing it.
        let _ = sent.add(content, Some(content.len() as u64));
        Upload::of(sent)
    }

    fn of(content: Sent) -> Upload {
        Upload(Rc::new(RefCell::new(Some(Arc::new(content)))))
    }

    pub fn content(&self) -> mlua::Result<Arc<Sent>> {
        let gone = "this file is gone, because its request has ended; save it before";
        self.0.borrow().clone().ok_or_else(|| mlua::Error::runtime(gone))
    }

    /// Free the memory, although Lua may still hold this.
    pub fn clear(&self) {
        self.0.borrow_mut().take();
    }
}

impl UserData for Upload {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("text", |lua, u, ()| -> mlua::Result<LuaString> { lua.create_string(&**u.content()?) });
    }
}

impl Form {
    /// The form for Lua, and what has to be cleared later.
    pub fn table(self, lua: &Lua) -> mlua::Result<(Table, Vec<Upload>)> {
        let (table, fields, files) = (lua.create_table()?, lua.create_table()?, lua.create_table()?);
        for (name, text) in self.fields {
            // Like `form`, which takes the first.
            if !fields.contains_key(name.as_str())? {
                fields.set(name, lua.create_string(text)?)?;
            }
        }
        let mut uploads = Vec::new();
        for file in self.files {
            let one = lua.create_table()?;
            one.set("field", file.field)?;
            one.set("name", file.name)?;
            one.set("kind", file.kind)?;
            one.set("size", file.content.len())?;
            let upload = Upload::of(file.content);
            one.set("content", upload.clone())?;
            uploads.push(upload);
            files.push(one)?;
        }
        table.set("fields", fields)?;
        table.set("files", files)?;
        Ok((table, uploads))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIND: &str = "multipart/form-data; boundary=x";

    async fn form(parts: &[(&str, &str)], size: u64, files: usize) -> Result<Form, (u16, String)> {
        let mut body: String = parts
            .iter()
            .map(|(head, text)| format!("--x\r\nContent-Disposition: form-data; {head}\r\n\r\n{text}\r\n"))
            .collect();
        body += "--x--\r\n";
        // In small parts, as it can come from the network.
        let pieces: Vec<Result<Vec<u8>, Trouble>> = body.into_bytes().chunks(3).map(|c| Ok(c.to_vec())).collect();
        let boundary = boundary(KIND).expect("a boundary");
        read(stream::iter(pieces), boundary, size, files).await.map_err(|Refusal(status, why)| (status, why))
    }

    #[tokio::test]
    async fn reads_forms() {
        let _alone = crate::web::tests::USES_HELD.lock().await;
        let parts = [
            ("name=\"title\"", "a\r\nb"),
            ("name=\"picture\"; filename=\"a \u{e9}.jpg\"\r\nContent-Type: image/jpeg", "--x\r"),
            ("name=\"empty\"; filename=\"\"\r\nContent-Type: application/octet-stream", ""),
        ];
        let read = form(&parts, 1000, 1).await.unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(read.fields, [("title".to_string(), b"a\r\nb".to_vec())]);
        let [file] = &read.files[..] else { panic!("{} files", read.files.len()) };
        assert_eq!((&*file.field, &*file.name, &*file.kind), ("picture", "a \u{e9}.jpg", "image/jpeg"));
        assert_eq!(&*file.content, b"--x\r");

        let status = |r: Result<Form, (u16, String)>| r.err().map(|(status, _)| status);
        assert_eq!(status(form(&parts, 100, 1).await), Some(413));
        assert_eq!(status(form(&parts, 1000, 0).await), Some(413));
        let long = "x".repeat(MAX_TEXT / 2 + 1);
        let two = [("name=\"a\"", &*long), ("name=\"b\"", &*long)];
        assert_eq!(status(form(&two, 10_000_000, 1).await), Some(413));
        let many = vec![("name=\"a\"", ""); MAX_PARTS + 1];
        assert_eq!(status(form(&many, 10_000_000, 1).await), Some(413));
    }

    #[tokio::test]
    async fn refuses_broken_forms() {
        let _alone = crate::web::tests::USES_HELD.lock().await;
        for body in ["", "x", "--x\r\n", "--x\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nabc"] {
            let done = parse(body.into(), KIND.into(), 1000, 1).await;
            assert!(matches!(done, Done::Unfit(Refusal(400, _))), "{body:?}");
        }
        let done = parse(Vec::new(), "text/plain".into(), 1000, 1).await;
        assert!(matches!(done, Done::Unfit(Refusal(415, _))));
        assert!(boundary("multipart/form-data").is_none() && !is_form("multipart/mixed; boundary=x"));
    }
}
