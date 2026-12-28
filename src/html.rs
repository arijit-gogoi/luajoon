//! Reading HTML in code, such as `<p class="intro">{text}</p>`.
//!
//! This is part of the lexer, because quotes and dashes mean something else in
//! text. It checks the structure, and turns everything but the holes into HTML
//! that is ready to be sent. A mistake that a browser would silently repair, such
//! as a `<div>` inside a `<p>`, is an error.

use crate::datastar::{ask, Attribute, By, Claims, VALUE};
use crate::diag::{Diag, Span};
use crate::lexer::{Lexer, Tok, Token};

/// What a hole such as `{name}` may hold, and how it is made safe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hole {
    /// Between tags.
    Text,
    /// The whole value of an attribute: `title={x}`. Without a value, the
    /// attribute is left out.
    Attribute(String),
    /// The same for one that is an address.
    Address(String),
    /// The same for one that is only there or not, such as `disabled`.
    Switch(String),
    /// Part of an attribute: `class="note {kind}"`.
    Part,
    /// The start of an address: `href="{base}/notes"`.
    AddressStart,
    /// A later part of one: `href="/notes/{id}"`.
    AddressPart,
    /// Part of a `style`.
    Number,
    /// The whole value of an attribute that holds JavaScript, where it becomes a value
    /// of that language: `data-show={open}`.
    Json(String),
    /// The same for `data-signals={record}`, whose fields become signals.
    Signals(String),
    /// The whole value of an attribute that acts, such as `data-on:click={$count += 1}`.
    Act(String),
    /// `data-bind={$name}`
    Bind(String, Field),
    /// Part of a text in JavaScript: `data-show="$choice == '{name}'"`.
    ScriptText,
}

/// What a visitor fills in, for `data-bind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    /// Anything that gives text.
    Text,
    /// `<input type="number">` or `range`
    Number,
    Checkbox,
    /// `<input type="file">`, which gives neither.
    File,
}

/// Set the kind of field of `data-bind={$name}`, now that all attributes of the tag are read.
fn bound(m: &mut Markup, attributes: &[(String, Written)]) {
    let Some(Written::Text(kind, _)) = value_of(attributes, "type") else { return };
    let kind = match kind.to_ascii_lowercase().as_str() {
        "number" | "range" => Field::Number,
        "checkbox" => Field::Checkbox,
        "file" => Field::File,
        _ => return,
    };
    let last = m.out.iter_mut().rev().find_map(|t| match &mut t.tok {
        Tok::HtmlHole(Hole::Bind(_, field)) => Some(field),
        _ => None,
    });
    if let (Some(field), true) = (last, value_of(attributes, "data-bind").is_some()) {
        *field = kind;
    }
}

const VOID: &[&str] =
    &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"];

/// Elements whose content is code, and has no holes.
const CODE: &[&str] = &["script", "style"];

/// Elements that keep spaces and line breaks.
const VERBATIM: &[&str] = &["pre", "textarea"];

/// Elements that end a `<p>`. Spaces next to their tags don't show.
const BLOCKS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "details",
    "dialog",
    "dd",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "li",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "search",
    "section",
    "table",
    "ul",
];

/// More elements around which spaces don't show.
const INVISIBLE: &[&str] = &[
    "base", "body", "caption", "col", "colgroup", "head", "html", "legend", "link", "meta", "optgroup", "option",
    "script", "style", "summary", "tbody", "td", "template", "tfoot", "th", "thead", "title", "tr",
];

const OTHERS: &[&str] = &[
    "a", "abbr", "area", "audio", "b", "bdi", "bdo", "br", "button", "canvas", "cite", "code", "data", "datalist",
    "del", "dfn", "em", "embed", "i", "iframe", "img", "input", "ins", "kbd", "label", "map", "mark", "math", "meter",
    "noscript", "object", "output", "picture", "progress", "q", "rp", "rt", "ruby", "s", "samp", "select", "slot",
    "small", "source", "span", "strong", "sub", "sup", "svg", "textarea", "time", "track", "u", "var", "video", "wbr",
];

/// Elements of drawings that HTML doesn't have. A piece of code can begin with one, so that
/// functions can give the parts of an `<svg>`.
const DRAWING: &[&str] = &[
    "circle",
    "clipPath",
    "defs",
    "ellipse",
    "g",
    "line",
    "linearGradient",
    "marker",
    "mask",
    "path",
    "pattern",
    "polygon",
    "polyline",
    "radialGradient",
    "rect",
    "stop",
    "symbol",
    "text",
    "tspan",
    "use",
];

const HEADINGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];

/// Elements that work only directly inside certain others.
const INSIDE: &[(&str, &[&str])] = &[
    ("li", &["ul", "ol", "menu"]),
    ("dt", &["dl", "div"]),
    ("dd", &["dl", "div"]),
    ("tr", &["table", "thead", "tbody", "tfoot"]),
    ("td", &["tr"]),
    ("th", &["tr"]),
    ("thead", &["table"]),
    ("tbody", &["table"]),
    ("tfoot", &["table"]),
    ("caption", &["table"]),
    ("colgroup", &["table"]),
    ("col", &["colgroup"]),
    ("option", &["select", "datalist", "optgroup"]),
    ("optgroup", &["select"]),
    ("head", &["html"]),
    ("body", &["html"]),
    ("html", &[]),
];

/// Elements that hold only certain others, and no text.
const HOLDS: &[(&str, &[&str])] = &[
    ("ul", &["li"]),
    ("ol", &["li"]),
    ("table", &["caption", "colgroup", "thead", "tbody", "tfoot", "tr"]),
    ("thead", &["tr"]),
    ("tbody", &["tr"]),
    ("tfoot", &["tr"]),
    ("tr", &["td", "th"]),
    ("colgroup", &["col"]),
    ("select", &["option", "optgroup", "hr"]),
    ("optgroup", &["option"]),
    ("html", &["head", "body"]),
    ("head", &["title", "meta", "link", "base", "style", "noscript"]),
];

/// Attributes of every element.
const GLOBAL: &[&str] = &[
    "accesskey",
    "autocapitalize",
    "autocorrect",
    "autofocus",
    "class",
    "contenteditable",
    "dir",
    "draggable",
    "enterkeyhint",
    "exportparts",
    "hidden",
    "id",
    "inert",
    "inputmode",
    "is",
    "itemid",
    "itemprop",
    "itemref",
    "itemscope",
    "itemtype",
    "lang",
    "nonce",
    "part",
    "popover",
    "role",
    "slot",
    "spellcheck",
    "style",
    "tabindex",
    "title",
    "translate",
];

const OWN: &[(&str, &[&str])] = &[
    ("a", &["download", "href", "hreflang", "ping", "referrerpolicy", "rel", "target", "type"]),
    ("area", &["alt", "coords", "download", "href", "ping", "referrerpolicy", "rel", "shape", "target"]),
    ("audio", &["autoplay", "controls", "crossorigin", "loop", "muted", "preload", "src"]),
    ("base", &["href", "target"]),
    ("blockquote", &["cite"]),
    (
        "button",
        &[
            "command",
            "commandfor",
            "disabled",
            "form",
            "formaction",
            "formenctype",
            "formmethod",
            "formnovalidate",
            "formtarget",
            "name",
            "popovertarget",
            "popovertargetaction",
            "type",
            "value",
        ],
    ),
    ("canvas", &["height", "width"]),
    ("col", &["span"]),
    ("colgroup", &["span"]),
    ("data", &["value"]),
    ("del", &["cite", "datetime"]),
    ("details", &["name", "open"]),
    ("dialog", &["closedby", "open"]),
    ("embed", &["height", "src", "type", "width"]),
    ("fieldset", &["disabled", "form", "name"]),
    ("form", &["accept-charset", "action", "autocomplete", "enctype", "method", "name", "novalidate", "rel", "target"]),
    (
        "iframe",
        &[
            "allow",
            "allowfullscreen",
            "height",
            "loading",
            "name",
            "referrerpolicy",
            "sandbox",
            "src",
            "srcdoc",
            "width",
        ],
    ),
    (
        "img",
        &[
            "alt",
            "crossorigin",
            "decoding",
            "fetchpriority",
            "height",
            "ismap",
            "loading",
            "referrerpolicy",
            "sizes",
            "src",
            "srcset",
            "usemap",
            "width",
        ],
    ),
    (
        "input",
        &[
            "accept",
            "alt",
            "autocomplete",
            "capture",
            "checked",
            "dirname",
            "disabled",
            "form",
            "formaction",
            "formenctype",
            "formmethod",
            "formnovalidate",
            "formtarget",
            "height",
            "list",
            "max",
            "maxlength",
            "min",
            "minlength",
            "multiple",
            "name",
            "pattern",
            "placeholder",
            "popovertarget",
            "popovertargetaction",
            "readonly",
            "required",
            "size",
            "src",
            "step",
            "type",
            "value",
            "width",
        ],
    ),
    ("ins", &["cite", "datetime"]),
    ("label", &["for"]),
    ("li", &["value"]),
    (
        "link",
        &[
            "as",
            "blocking",
            "color",
            "crossorigin",
            "disabled",
            "fetchpriority",
            "href",
            "hreflang",
            "imagesizes",
            "imagesrcset",
            "integrity",
            "media",
            "referrerpolicy",
            "rel",
            "sizes",
            "type",
        ],
    ),
    ("map", &["name"]),
    ("meta", &["charset", "content", "http-equiv", "media", "name", "property"]),
    ("meter", &["high", "low", "max", "min", "optimum", "value"]),
    ("object", &["data", "form", "height", "name", "type", "width"]),
    ("ol", &["reversed", "start", "type"]),
    ("optgroup", &["disabled", "label"]),
    ("option", &["disabled", "label", "selected", "value"]),
    ("output", &["for", "form", "name"]),
    ("progress", &["max", "value"]),
    ("q", &["cite"]),
    (
        "script",
        &[
            "async",
            "blocking",
            "crossorigin",
            "defer",
            "fetchpriority",
            "integrity",
            "nomodule",
            "referrerpolicy",
            "src",
            "type",
        ],
    ),
    ("select", &["autocomplete", "disabled", "form", "multiple", "name", "required", "size"]),
    ("slot", &["name"]),
    ("source", &["height", "media", "sizes", "src", "srcset", "type", "width"]),
    ("style", &["blocking", "media"]),
    ("td", &["colspan", "headers", "rowspan"]),
    ("template", &["shadowrootmode"]),
    (
        "textarea",
        &[
            "autocomplete",
            "cols",
            "dirname",
            "disabled",
            "form",
            "maxlength",
            "minlength",
            "name",
            "placeholder",
            "readonly",
            "required",
            "rows",
            "wrap",
        ],
    ),
    ("th", &["abbr", "colspan", "headers", "rowspan", "scope"]),
    ("time", &["datetime"]),
    ("track", &["default", "kind", "label", "src", "srclang"]),
    (
        "video",
        &[
            "autoplay",
            "controls",
            "crossorigin",
            "disablepictureinpicture",
            "height",
            "loop",
            "muted",
            "playsinline",
            "poster",
            "preload",
            "src",
            "width",
        ],
    ),
];

/// Attributes that are only there or not.
const SWITCHES: &[&str] = &[
    "allowfullscreen",
    "async",
    "autofocus",
    "autoplay",
    "checked",
    "controls",
    "default",
    "defer",
    "disabled",
    "disablepictureinpicture",
    "formnovalidate",
    "inert",
    "ismap",
    "itemscope",
    "loop",
    "multiple",
    "muted",
    "nomodule",
    "novalidate",
    "open",
    "playsinline",
    "readonly",
    "required",
    "reversed",
    "selected",
];

const ADDRESSES: &[&str] = &[
    "action",
    "cite",
    "formaction",
    "href",
    "hx-delete",
    "hx-get",
    "hx-patch",
    "hx-post",
    "hx-put",
    "itemid",
    "ping",
    "poster",
    "src",
    "xlink:href",
];

fn known(element: &str) -> bool {
    BLOCKS.contains(&element) || INVISIBLE.contains(&element) || OTHERS.contains(&element)
}

/// Elements around which spaces don't show.
fn blockish(element: &str) -> bool {
    BLOCKS.contains(&element) || INVISIBLE.contains(&element)
}

fn find<'t>(table: &'t [(&str, &'static [&'static str])], name: &str) -> Option<&'t [&'static str]> {
    table.iter().find(|(n, _)| *n == name).map(|(_, all)| *all)
}

/// Attributes that hold code.
fn is_code(name: &str) -> bool {
    name.starts_with("on") || name.starts_with("hx-on") || name.starts_with("x-") || name == "srcdoc"
}

fn listed(names: &[&str]) -> String {
    let all: Vec<String> = names.iter().map(|n| format!("`<{n}>`")).collect();
    match all.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => all.concat(),
    }
}

struct Open {
    name: String,
    span: Span,
    /// How a `<form>` sends, if that is known.
    method: Option<String>,
    /// Whether this is a `<form>` that surely sends only the names of files.
    no_files: bool,
}

/// An attribute's value.
enum Written {
    /// There is none, or it is all in braces.
    Unknown,
    /// What the source has between the quotes, with [`VALUE`] for values.
    Text(String, Span),
}

/// HTML that is being read.
pub struct Markup {
    pub out: Vec<Token>,
    /// HTML since the last hole, and where it began.
    pub ready: String,
    began: Span,
    /// The elements around the current place. `""` is `<>`.
    open: Vec<Open>,
    /// Whether the last thing written is a tag around which spaces don't show.
    edge: bool,
}

impl Markup {
    pub fn flush(&mut self, now: Span) {
        if !self.ready.is_empty() {
            let text = std::mem::take(&mut self.ready);
            self.out.push(Token { tok: Tok::Html(text), span: self.began });
        }
        self.began = now;
    }

    fn within(&self, names: &[&str]) -> Option<&Open> {
        self.open.iter().rev().find(|o| names.contains(&o.name.as_str()))
    }

    /// Whether the rules of HTML don't apply, as inside `<svg>`.
    fn foreign(&self) -> bool {
        self.within(&["svg", "math"]).is_some() || self.within(DRAWING).is_some()
    }

    fn parent(&self) -> &str {
        self.open.last().map_or("", |o| &o.name)
    }

    /// Why an element can't be here, if it can't.
    fn misplaced(&self, name: &str) -> Option<String> {
        let parent = self.parent();
        if self.open.iter().any(|o| !o.name.is_empty()) && name == "html" {
            return Some("`<html>` must be the outermost element".into());
        }
        if let (Some(places), false) = (find(INSIDE, name), parent.is_empty()) {
            if !places.contains(&parent) && parent != "template" && !parent.contains('-') {
                return Some(format!("`<{name}>` belongs directly inside {}, not `<{parent}>`", listed(places)));
            }
        }
        if let Some(content) = find(HOLDS, parent) {
            if !content.contains(&name) && name != "script" && name != "template" {
                return Some(format!("`<{parent}>` can only hold {}, not `<{name}>`", listed(content)));
            }
        }
        if BLOCKS.contains(&name) && self.within(&["p"]).is_some() {
            return Some(format!("a `<{name}>` can't be inside a `<p>`, which would end before it"));
        }
        let itself = ["a", "button", "form", "label", "option"].contains(&name) && self.within(&[name]).is_some();
        if itself || HEADINGS.contains(&name) && self.within(HEADINGS).is_some() {
            return Some(format!("a `<{name}>` can't be inside another"));
        }
        None
    }
}

fn error<T>(span: Span, msg: impl Into<String>) -> Result<T, Diag> {
    Err(Diag::new(span, msg))
}

/// Note where a form is sent, or a link leads, given a tag's attributes: `action`, `formaction`
/// of a button, or `href`.
/// Gives the method of a `<form>`, for the buttons inside.
fn sends(m: &mut Markup, element: &str, attributes: &[(String, Written)]) -> Option<String> {
    let find = |name: &str| value_of(attributes, name);
    // Browsers send with GET when the method is missing, or one that forms don't have.
    let known = |written: &Written| match written {
        Written::Text(text, _) if !text.contains(VALUE) => Some(match text.to_ascii_uppercase().as_str() {
            method @ ("POST" | "DIALOG") => method.to_string(),
            _ => "GET".to_string(),
        }),
        _ => None,
    };
    let get = || Some("GET".to_string());
    let (by, address, method) = match element {
        "a" | "area" => (By::Link, find("href"), get()),
        "form" => (By::Form, find("action"), find("method").map_or_else(get, known)),
        "button" | "input" => {
            let form = m.within(&["form"]).filter(|_| find("form").is_none());
            let method = find("formmethod").map_or_else(|| form.and_then(|f| f.method.clone()), known);
            (By::Form, find("formaction"), method)
        }
        _ => return None,
    };
    if let (Some(Written::Text(text, at)), true) = (address, method.as_deref() != Some("DIALOG")) {
        if let Some(ask) = ask(by, method.as_deref(), &text.replace("&amp;", "&"), *at) {
            m.flush(*at);
            m.out.push(Token { tok: Tok::Datastar(Claims { asks: vec![ask], ..Claims::default() }), span: *at });
        }
    }
    method
}

fn value_of<'w>(attributes: &'w [(String, Written)], name: &str) -> Option<&'w Written> {
    attributes.iter().find(|(n, _)| n == name).map(|(_, written)| written)
}

/// Whether a form with these attributes can send files, as far as one can tell.
fn takes_files(method: Option<&str>, attributes: &[(String, Written)]) -> bool {
    let kind = match value_of(attributes, "enctype") {
        None => false,
        Some(Written::Text(text, _)) => text.contains(VALUE) || text.eq_ignore_ascii_case("multipart/form-data"),
        Some(Written::Unknown) => true,
    };
    kind && matches!(method, None | Some("POST"))
}

/// Say so if an `<input>` is for a file, and the form around it can't send one.
fn check_file(m: &Markup, element: &str, attributes: &[(String, Written)], at: Span) -> Result<(), Diag> {
    let kind = value_of(attributes, "type");
    let file = matches!(kind, Some(Written::Text(text, _)) if text.eq_ignore_ascii_case("file"));
    let form = m.within(&["form"]).filter(|_| value_of(attributes, "form").is_none());
    if element != "input" || !file || !form.is_some_and(|f| f.no_files) {
        return Ok(());
    }
    let d = Diag::new(at, "this form sends only the name of the file, not what is in it");
    let write = "write `<form method=\"post\" enctype=\"multipart/form-data\" ...>`";
    Err(d.note(format!("{write}, and read it with `receive` of `luajoon.files`")))
}

impl Lexer<'_> {
    /// Whether HTML starts here, given that an operand can.
    pub fn at_markup(&self) -> bool {
        self.peek(0) == b'<' && (self.peek(1).is_ascii_alphabetic() || matches!(self.peek(1), b'>' | b'!'))
    }

    fn spaces(&mut self) -> usize {
        let start = self.pos;
        while self.peek(0).is_ascii_whitespace() {
            self.line += u32::from(self.peek(0) == b'\n');
            self.pos += 1;
        }
        self.pos - start
    }

    /// Read one element, or `<>...</>`, up to its closing tag.
    pub fn markup(&mut self) -> Result<Vec<Token>, Diag> {
        let start = self.here(1);
        let mut m = Markup { out: Vec::new(), ready: String::new(), began: start, open: Vec::new(), edge: true };
        m.out.push(Token { tok: Tok::HtmlStart, span: start });
        loop {
            self.markup_part(&mut m)?;
            if m.open.is_empty() {
                break;
            }
        }
        let span = Span { start: start.start, end: self.pos as u32, line: self.line };
        m.flush(span);
        m.out.push(Token { tok: Tok::HtmlEnd, span });
        Ok(m.out)
    }

    fn markup_part(&mut self, m: &mut Markup) -> Result<(), Diag> {
        if self.pos >= self.bytes.len() {
            let open = m.open.last().map_or((self.here(1), ""), |o| (o.span, &o.name));
            return error(open.0, format!("this `<{0}>` is never closed with `</{0}>`", open.1));
        }
        match (self.peek(0), self.peek(1)) {
            (b'<', b'/') => self.closing_tag(m),
            (b'<', b'!') if self.text[self.pos..].starts_with("<!--") => {
                let Some(len) = self.text[self.pos..].find("-->") else {
                    return error(self.here(4), "this comment is never closed with `-->`");
                };
                self.line += self.text[self.pos..self.pos + len].matches('\n').count() as u32;
                self.pos += len + 3;
                Ok(())
            }
            (b'<', b'!') => Err(Diag::new(self.here(2), "leave this out").note("`<html>` gets its doctype by itself")),
            (b'<', b'>') => {
                m.open.push(Open { name: String::new(), span: self.here(2), method: None, no_files: false });
                self.pos += 2;
                Ok(())
            }
            (b'<', c) if c.is_ascii_alphabetic() => self.opening_tag(m),
            (b'<', _) => Err(Diag::new(self.here(1), "a tag needs a name").note("write `&lt;` for the character")),
            (b'{', _) => {
                let at = self.here(1);
                m.edge = false;
                m.flush(at);
                self.hole(Hole::Text, m)
            }
            (b'}', _) => {
                Err(Diag::new(self.here(1), "this `}` closes nothing").note("write `&#125;` for the character"))
            }
            _ => self.markup_text(m),
        }
    }

    fn markup_text(&mut self, m: &mut Markup) -> Result<(), Diag> {
        let verbatim = m.within(VERBATIM).is_some();
        if self.peek(0).is_ascii_whitespace() && !verbatim {
            self.spaces();
            if !m.edge && !m.ready.ends_with(' ') && find(HOLDS, m.parent()).is_none() {
                m.ready.push(' ');
            }
            return Ok(());
        }
        if let Some(content) = find(HOLDS, m.parent()).filter(|_| !self.peek(0).is_ascii_whitespace()) {
            return error(self.here(1), format!("`<{}>` can only hold {}, not text", m.parent(), listed(content)));
        }
        m.edge = false;
        let rest = &self.text[self.pos..];
        let len = rest.find(|c: char| matches!(c, '<' | '{' | '}') || c.is_ascii_whitespace() && !verbatim);
        let len = len.unwrap_or(rest.len());
        self.line += rest[..len].matches('\n').count() as u32;
        self.pos += len;
        self.ready_text(m, &rest[..len]);
        Ok(())
    }

    /// Add text from the source, which may already contain entities.
    pub fn ready_text(&self, m: &mut Markup, text: &str) {
        for (i, c) in text.char_indices() {
            match c {
                '&' => {
                    let name = text[i + 1..].split(';').next().unwrap_or("");
                    let ended = text[i + 1..].len() > name.len();
                    let letters = name.strip_prefix('#').unwrap_or(name);
                    let entity = ended && !letters.is_empty() && letters.chars().all(|c| c.is_ascii_alphanumeric());
                    m.ready.push_str(if entity { "&" } else { "&amp;" });
                }
                '<' => m.ready.push_str("&lt;"),
                '>' => m.ready.push_str("&gt;"),
                '"' => m.ready.push_str("&quot;"),
                '\0' => {}
                c => m.ready.push(c),
            }
        }
    }

    /// Read `{ ... }`. The tokens inside are LuaJoon.
    pub fn hole(&mut self, kind: Hole, m: &mut Markup) -> Result<(), Diag> {
        let open = self.here(1);
        self.pos += 1;
        self.skip_blank()?;
        if self.peek(0) == b'}' {
            self.pos += 1;
            if kind != Hole::Text {
                return error(open, "this needs a value");
            }
            return Ok(());
        }
        m.out.push(Token { tok: Tok::HtmlHole(kind), span: open });
        self.tokens(&mut m.out, Some(open))?;
        m.began = self.here(1);
        Ok(())
    }

    fn markup_name(&mut self) -> (String, Span) {
        let (start, at) = (self.pos, self.here(0));
        while self.peek(0).is_ascii_alphanumeric() || matches!(self.peek(0), b'-' | b':' | b'_' | b'.' | b'@') {
            self.pos += 1;
        }
        (self.text[start..self.pos].to_string(), Span { end: self.pos as u32, ..at })
    }

    fn closing_tag(&mut self, m: &mut Markup) -> Result<(), Diag> {
        let start = self.here(2);
        self.pos += 2;
        let (name, at) = self.markup_name();
        self.spaces();
        let span = start.to(at);
        let Some(open) = m.open.pop() else { return error(span, format!("`</{name}>` closes nothing")) };
        if VOID.contains(&name.as_str()) {
            return error(span, format!("`<{name}>` holds nothing, so it isn't closed"));
        }
        if open.name != name {
            let msg = format!("expected `</{}>`, found `</{name}>`", open.name);
            return Err(Diag::new(span, msg).note_at(open.span, "this is what has to be closed first"));
        }
        if self.peek(0) != b'>' {
            return error(self.here(1), "expected `>`");
        }
        self.pos += 1;
        if !name.is_empty() {
            self.tag_edge(m, &name);
            m.ready.push_str(&format!("</{name}>"));
        }
        Ok(())
    }

    /// Drop the space before a tag if it wouldn't show.
    fn tag_edge(&self, m: &mut Markup, name: &str) {
        m.edge = blockish(name);
        if m.edge && m.ready.ends_with(' ') && m.within(VERBATIM).is_none() && name != "pre" {
            m.ready.pop();
        }
    }

    fn opening_tag(&mut self, m: &mut Markup) -> Result<(), Diag> {
        let start = self.here(1);
        self.pos += 1;
        let (name, at) = self.markup_name();
        let span = start.to(at);
        let drawing = DRAWING.contains(&name.as_str());
        let outermost = m.open.iter().all(|o| o.name.is_empty());
        let foreign = m.foreign() || drawing && outermost;
        let custom = foreign || name.contains('-');
        if !custom && !known(&name) {
            let lower = name.to_ascii_lowercase();
            if known(&lower) {
                return error(span, format!("write `<{lower}>` in lower case"));
            }
            if drawing {
                return error(span, format!("`<{name}>` belongs inside `<svg>`"));
            }
            let d = Diag::new(span, format!("there is no element `<{name}>`"));
            return Err(d.note("to insert what a function gives, call it in braces, as in `{card(note)}`"));
        }
        if let Some(why) = m.misplaced(&name).filter(|_| !foreign) {
            return error(span, why);
        }
        if name != "pre" || blockish(m.parent()) {
            self.tag_edge(m, &name);
        }
        if name == "html" {
            m.ready.push_str("<!DOCTYPE html>");
        }
        m.ready.push_str(&format!("<{name}"));
        let mut seen: Vec<(String, Written)> = Vec::new();
        loop {
            let space = self.spaces() > 0;
            match (self.peek(0), self.peek(1)) {
                (b'>', _) => {
                    self.pos += 1;
                    m.ready.push('>');
                    break;
                }
                (b'/', b'>') => {
                    self.pos += 2;
                    bound(m, &seen);
                    // Browsers ignore the slash, so write what it means.
                    let void = VOID.contains(&name.as_str());
                    m.ready.push_str(&if void { ">".into() } else { format!("></{name}>") });
                    check_file(m, &name, &seen, span)?;
                    sends(m, &name, &seen);
                    return Ok(());
                }
                (b'{', _) => return error(self.here(1), "write an attribute as `name={value}`"),
                _ if !space => return error(self.here(1), "expected a space, `>` or an attribute"),
                _ => {}
            }
            let (attribute, at) = self.markup_name();
            if attribute.is_empty() {
                if self.pos >= self.bytes.len() {
                    return error(span, "this tag is never closed with `>`");
                }
                return error(self.here(1), "expected an attribute or `>`");
            }
            if seen.iter().any(|(name, _)| *name == attribute) {
                return error(at, format!("`{attribute}` is written twice"));
            }
            let written = self.attribute(m, &name, &attribute, at, custom || name == "svg" || name == "math")?;
            seen.push((attribute, written));
        }
        bound(m, &seen);
        check_file(m, &name, &seen, span)?;
        let method = sends(m, &name, &seen);
        let no_files = name == "form" && !takes_files(method.as_deref(), &seen);
        if VOID.contains(&name.as_str()) && !foreign {
            return Ok(());
        }
        if CODE.contains(&name.as_str()) {
            let rest = &self.text[self.pos..];
            let Some(len) = rest.find(&format!("</{name}")) else {
                return error(span, format!("this `<{name}>` is never closed with `</{name}>`"));
            };
            self.line += rest[..len].matches('\n').count() as u32;
            self.pos += len;
            m.ready.push_str(&rest[..len]);
        }
        m.open.push(Open { name, span, method, no_files });
        Ok(())
    }

    fn attribute(
        &mut self,
        m: &mut Markup,
        element: &str,
        name: &str,
        at: Span,
        custom: bool,
    ) -> Result<Written, Diag> {
        if let Some(datastar) = Attribute::read(name, at)? {
            self.datastar(m, name, at, &datastar)?;
            return Ok(Written::Unknown);
        }
        let code = is_code(name);
        let own = find(OWN, element).unwrap_or(&[]);
        if !custom && !GLOBAL.contains(&name) && !own.contains(&name) && !name.contains('-') && !name.starts_with("on")
        {
            return error(at, format!("`<{element}>` has no attribute `{name}`"));
        }
        let switch = SWITCHES.contains(&name);
        let address = ADDRESSES.contains(&name) || element == "object" && name == "data";
        let refuse_code = |span: Span| {
            let d = Diag::new(span, format!("`{name}` holds code, so a value can't go in it"));
            Err(d.note("put the value in an attribute such as `data-id`, and read it from the script"))
        };
        let refuse_script =
            |span: Span| error(span, "which script to run can't come from a value; start the address with text");
        if self.peek(0) != b'=' {
            m.ready.push_str(&format!(" {name}"));
            return Ok(Written::Unknown);
        }
        self.pos += 1;
        let quote = self.peek(0);
        if quote == b'{' {
            let here = self.here(1);
            if code {
                return refuse_code(here);
            }
            if element == "script" && address {
                return refuse_script(here);
            }
            if name == "style" {
                let d = Diag::new(here, "a whole style can't come from a value");
                return Err(d.note("numbers can be part of one, as in `style=\"width: {percent}%\"`"));
            }
            m.flush(here);
            let name = name.to_string();
            let kind = if switch {
                Hole::Switch(name)
            } else if address {
                Hole::Address(name)
            } else {
                Hole::Attribute(name)
            };
            self.hole(kind, m)?;
            return Ok(Written::Unknown);
        }
        if quote != b'"' && quote != b'\'' {
            return error(self.here(1), "put the value in quotes, or in braces if it is an expression");
        }
        if switch {
            let msg = format!("`{name}` has no value; write only its name, or `{name}={{condition}}`");
            return error(self.here(1), msg);
        }
        let open = self.here(1);
        self.pos += 1;
        m.ready.push_str(&format!(" {name}=\""));
        let mut first = true;
        let mut text = String::new();
        loop {
            let rest = &self.text[self.pos..];
            let Some(len) = rest.find(|c| c == char::from(quote) || c == '{' || c == '}') else {
                return error(open, "this value is never closed");
            };
            self.line += rest[..len].matches('\n').count() as u32;
            self.pos += len;
            self.ready_text(m, &rest[..len]);
            text.push_str(&rest[..len]);
            first &= len == 0;
            let here = self.here(1);
            match self.peek(0) {
                b'}' if !code => return error(here, "this `}` closes nothing"),
                b'{' if name == "srcdoc" => return refuse_code(here),
                b'{' | b'}' if code => {
                    m.ready.push(char::from(self.peek(0)));
                    self.pos += 1;
                }
                b'{' => {
                    if element == "script" && address && first {
                        return refuse_script(here);
                    }
                    let kind = match (name, address, first) {
                        ("style", ..) => Hole::Number,
                        (_, true, true) => Hole::AddressStart,
                        (_, true, false) => Hole::AddressPart,
                        _ => Hole::Part,
                    };
                    m.flush(here);
                    self.hole(kind, m)?;
                    text.push(VALUE);
                    first = false;
                }
                _ => {
                    self.pos += 1;
                    m.ready.push('"');
                    return Ok(Written::Text(text, open.to(self.here(0))));
                }
            }
        }
    }
}
