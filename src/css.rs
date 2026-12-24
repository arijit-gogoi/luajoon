//! `styles Card from "card.css"`: finds the classes in a CSS file and gives them
//! names that no other file has.
//!
//! Browsers skip what they don't understand without a word, so this reports the
//! mistakes that are certain: braces and semicolons that are missing, and
//! properties that are one letter off.

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

use crate::lexer::{JOON_ONLY, KEYWORDS};

/// A CSS file, ready for the browser.
#[derive(Debug, PartialEq)]
pub struct Sheet {
    /// The file, as messages show it.
    pub path: String,
    /// What comes before each of its class names, as in `card__title`.
    pub prefix: String,
    /// By the name in LuaJoon, such as `mainTitle` for `.main-title`.
    pub classes: BTreeMap<String, Class>,
    pub css: String,
}

#[derive(Debug, PartialEq)]
pub struct Class {
    /// As written, without the dot.
    pub written: String,
    /// What the browser sees.
    pub name: String,
    /// Where it first is.
    pub at: Range<usize>,
}

#[derive(Debug)]
pub struct Problem {
    pub at: Range<usize>,
    pub msg: String,
    pub note: Option<&'static str>,
}

type Res<T> = Result<T, Problem>;

fn problem<T>(at: Range<usize>, msg: impl Into<String>, note: Option<&'static str>) -> Res<T> {
    Err(Problem { at, msg: msg.into(), note })
}

pub fn read_css(path: &str, prefix: &str, text: &str) -> Res<Sheet> {
    let mut animations = HashSet::new();
    // Twice, because an animation can be used above its `@keyframes`.
    loop {
        let mut r = Reader {
            text,
            at: 0,
            prefix,
            classes: BTreeMap::new(),
            found: HashSet::new(),
            animations: &animations,
            out: String::new(),
        };
        r.body(None)?;
        if r.found.len() == animations.len() {
            return Ok(Sheet { path: path.into(), prefix: prefix.into(), classes: r.classes, css: r.out });
        }
        animations = r.found;
    }
}

/// A prefix from a file's name. Class names start after the first `__`.
pub fn prefix(stem: &str) -> String {
    let words = stem.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty());
    let name = words.collect::<Vec<_>>().join("-");
    if name.starts_with(|c: char| c.is_ascii_alphabetic()) {
        name
    } else {
        format!("css-{name}")
    }
}

/// `mainTitle` for `main-title`.
fn member(class: &str) -> String {
    let mut out = String::new();
    for part in class.split('-').filter(|p| !p.is_empty()) {
        let mut chars = part.chars();
        match chars.next() {
            Some(c) if !out.is_empty() => out.extend(c.to_uppercase()),
            Some(c) => out.push(c),
            None => {}
        }
        out.push_str(chars.as_str());
    }
    out
}

/// Whether adding, dropping, changing or swapping one letter makes `a` into `b`.
pub fn one_off(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[start..], &b[start..]);
    match (a, b) {
        ([], []) => false,
        ([_, x @ ..], [_, y @ ..]) if x == y => true,
        ([p, q, x @ ..], [r, s, y @ ..]) if p == s && q == r && x == y => true,
        ([_, x @ ..], y) if x == y => true,
        (x, [_, y @ ..]) if x == y => true,
        _ => false,
    }
}

fn known() -> impl Iterator<Item = &'static str> {
    PROPERTIES.split_whitespace()
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
    prefix: &'a str,
    classes: BTreeMap<String, Class>,
    /// The names after `@keyframes`, found now and the last time.
    found: HashSet<String>,
    animations: &'a HashSet<String>,
    out: String,
}

fn in_name(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_') || b >= 0x80
}

impl Reader<'_> {
    fn byte(&self, at: usize) -> u8 {
        self.text.as_bytes().get(at).copied().unwrap_or(0)
    }

    /// The end of a comment, string or escape that starts at `at`, or `at`.
    fn past(&self, at: usize) -> Res<usize> {
        match self.byte(at) {
            b'/' if self.byte(at + 1) == b'*' => match self.text[at + 2..].find("*/") {
                Some(n) => Ok(at + 2 + n + 2),
                None => problem(at..at + 2, "this comment never ends", None),
            },
            q @ (b'"' | b'\'') => {
                let mut end = at + 1;
                loop {
                    match self.byte(end) {
                        b'\\' => end += 2,
                        b if b == q => return Ok(end + 1),
                        b'\n' | 0 => return problem(at..at + 1, "this string has no end on its line", None),
                        _ => end += 1,
                    }
                }
            }
            b'\\' => {
                let next = self.text[at + 1..].chars().next();
                Ok(at + 1 + next.map_or(0, char::len_utf8))
            }
            _ => Ok(at),
        }
    }

    fn skip_space(&mut self) -> Res<()> {
        loop {
            let b = self.byte(self.at);
            if b == b'/' && self.byte(self.at + 1) == b'*' {
                self.at = self.past(self.at)?;
            } else if b.is_ascii_whitespace() || b == b';' {
                self.at += 1;
            } else {
                return Ok(());
            }
        }
    }

    /// Where the text from `at` first has one of `;{}` outside brackets. At the
    /// end of the file, the byte is 0.
    fn stop(&self, mut at: usize) -> Res<(usize, u8)> {
        let mut open: Vec<usize> = Vec::new();
        while at < self.text.len() {
            let past = self.past(at)?;
            if past > at {
                at = past;
                continue;
            }
            match self.byte(at) {
                b'(' | b'[' => open.push(at),
                b @ (b')' | b']') => {
                    let start = open.pop();
                    if start.map(|s| self.byte(s)) != Some(if b == b')' { b'(' } else { b'[' }) {
                        return problem(at..at + 1, format!("nothing opens this `{}`", b as char), None);
                    }
                }
                b @ (b';' | b'{' | b'}') => match open.last() {
                    None => return Ok((at, b)),
                    // `url(data:image/png;base64,...)`
                    Some(_) if b == b';' => {}
                    Some(&s) => return problem(s..s + 1, "this bracket is never closed", None),
                },
                _ => {}
            }
            at += 1;
        }
        match open.last() {
            Some(&s) => problem(s..s + 1, "this bracket is never closed", None),
            None => Ok((at, 0)),
        }
    }

    /// The text of a range without comments, and with single spaces.
    fn clean(&self, range: Range<usize>) -> Res<String> {
        let mut out = String::new();
        let mut at = range.start;
        while at < range.end {
            let past = self.past(at)?;
            if past > at {
                if self.byte(at) != b'/' {
                    out.push_str(&self.text[at..past]);
                }
                at = past;
                continue;
            }
            let c = self.text[at..].chars().next().unwrap_or(' ');
            if !c.is_ascii_whitespace() {
                out.push(c);
            } else if !out.ends_with(' ') {
                out.push(' ');
            }
            at += c.len_utf8();
        }
        Ok(out.trim().to_string())
    }

    /// Whether the dot at `at` is part of a number such as `50.5%`, unlike in `h1.a`.
    fn in_number(&self, at: usize, start: usize) -> bool {
        let before = &self.text[start..at];
        let rest = before.trim_end_matches(|c: char| c.is_ascii_digit());
        rest.len() < before.len() && !rest.bytes().last().is_some_and(in_name)
    }

    fn name_end(&self, mut at: usize) -> usize {
        while in_name(self.byte(at)) {
            at += 1;
        }
        at
    }

    /// What is between braces, or the whole file.
    fn body(&mut self, open: Option<usize>) -> Res<()> {
        loop {
            self.skip_space()?;
            let start = self.at;
            if start >= self.text.len() {
                return match open {
                    Some(at) => problem(at..at + 1, "this `{` is never closed", None),
                    None => Ok(()),
                };
            }
            if self.byte(start) == b'}' {
                self.at += 1;
                return match open {
                    Some(_) => Ok(()),
                    None => problem(start..start + 1, "nothing opens this `}`", None),
                };
            }
            let (end, stop) = self.stop(start)?;
            let keyword = &self.text[start..self.name_end(start + 1)];
            if stop == b'{' {
                self.at = end + 1;
                let head = match keyword {
                    "@keyframes" => self.keyframes(start + keyword.len()..end)?,
                    k if k.starts_with('@') && k != "@scope" => self.clean(start..end)?,
                    _ => self.selector(start..end)?,
                };
                self.out.push_str(&head);
                self.out.push('{');
                self.body(Some(end))?;
                self.out.push_str(if open.is_none() { "}\n" } else { "}" });
                continue;
            }
            self.at = end;
            let text = self.clean(start..end)?;
            match keyword {
                "@import" => {
                    let note = "give that file a `styles` declaration too, or link to it in the page";
                    return problem(start..end, "`@import` can't be used here", Some(note));
                }
                "@charset" => {}
                k if k.starts_with('@') => self.out.push_str(&format!("{text};")),
                _ => self.declaration(start..end, open.is_some())?,
            }
        }
    }

    fn keyframes(&mut self, range: Range<usize>) -> Res<String> {
        let name = self.clean(range.clone())?;
        if name.is_empty() || !name.bytes().all(in_name) {
            return problem(range, "`@keyframes` needs a name", None);
        }
        self.found.insert(name.clone());
        Ok(format!("@keyframes {}__{name}", self.prefix))
    }

    fn declaration(&mut self, range: Range<usize>, inside: bool) -> Res<()> {
        let colon = self.text[range.clone()].find(':').map(|n| range.start + n);
        let first = range.start..self.text[range.clone()].find('\n').map_or(range.end, |n| range.start + n);
        let Some(colon) = colon.filter(|_| inside) else {
            let msg = if inside { "expected a property, as in `color: red`" } else { "expected `{` after this" };
            return problem(first, msg, None);
        };
        let at = range.start..range.start + self.text[range.start..colon].trim_end().len();
        let property = self.text[at.clone()].to_ascii_lowercase();
        if property.is_empty() || !property.bytes().all(in_name) {
            return problem(at.start..at.end.max(at.start + 1), "expected a property, as in `color: red`", None);
        }
        let value = self.clean(colon + 1..range.end)?;
        if property.starts_with("--") {
            self.out.push_str(&format!("{}:{value};", &self.text[at]));
            return Ok(());
        }
        if !property.starts_with('-') && !known().any(|p| p == property) {
            if let Some(near) = known().find(|p| one_off(p, &property)) {
                return problem(at, format!("there is no property `{property}`, but there is `{near}`"), None);
            }
        }
        if value.is_empty() {
            return problem(at, format!("`{property}` has no value"), None);
        }
        let mut depth = 0;
        let mut at = colon + 1;
        while at < range.end {
            let past = self.past(at)?;
            match self.byte(at) {
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth -= 1,
                b':' if depth == 0 => {
                    let line = self.text[..at].rfind('\n').map_or(0, |n| n + 1);
                    let end = self.text[..line].trim_end().len().max(colon);
                    let note = "a value can't contain `:`, so this looks like two properties";
                    return problem(end - 1..end, "there should be a `;` after this", Some(note));
                }
                _ => {}
            }
            at = past.max(at + 1);
        }
        let value =
            if matches!(property.as_str(), "animation" | "animation-name") { self.animation(&value) } else { value };
        self.out.push_str(&format!("{property}:{value};"));
        Ok(())
    }

    /// Animations of this file have its prefix too.
    fn animation(&self, value: &str) -> String {
        let rename = |word: &str| match self.animations.contains(word) {
            true => format!("{}__{word}", self.prefix),
            false => word.to_string(),
        };
        let mut out = String::new();
        let mut word = String::new();
        for c in value.chars() {
            if c.is_ascii() && !in_name(c as u8) {
                out += &rename(&std::mem::take(&mut word));
                out.push(c);
            } else {
                word.push(c);
            }
        }
        out + &rename(&word)
    }

    /// A selector with the names of its classes changed, except inside `:global(...)`.
    fn selector(&mut self, range: Range<usize>) -> Res<String> {
        let mut out = String::new();
        let mut at = range.start;
        let mut from = at;
        while at < range.end {
            if self.text[at..range.end].starts_with(":global(") {
                out += &self.clean_part(from..at)?;
                let start = at + ":global(".len();
                let mut depth = 1;
                at = start;
                while at < range.end && depth > 0 {
                    depth += match self.byte(at) {
                        b'(' => 1,
                        b')' => -1,
                        _ => 0,
                    };
                    at += 1;
                }
                out += &self.clean(start..at - 1)?;
                from = at;
                continue;
            }
            let past = self.past(at)?;
            if past > at {
                at = past;
            } else if self.byte(at) == b'[' {
                while self.byte(at) != b']' {
                    at = self.past(at)?.max(at + 1);
                }
            } else if self.byte(at) == b'.' && !self.in_number(at, range.start) {
                out += &self.clean_part(from..at)?;
                let end = self.name_end(at + 1);
                out += &format!(".{}", self.class(at + 1..end)?);
                at = end;
                from = end;
            } else {
                at += 1;
            }
        }
        out += &self.clean_part(from..range.end)?;
        Ok(out.trim().to_string())
    }

    /// Like `clean`, but spaces at the ends stay, because they mean something.
    fn clean_part(&self, range: Range<usize>) -> Res<String> {
        let clean = self.clean(range.clone())?;
        let part = &self.text[range];
        let space = |yes: bool| if yes { " " } else { "" };
        if clean.is_empty() {
            return Ok(space(part.contains(|c: char| c.is_ascii_whitespace())).into());
        }
        let ends =
            (part.starts_with(|c: char| c.is_ascii_whitespace()), part.ends_with(|c: char| c.is_ascii_whitespace()));
        Ok(format!("{}{clean}{}", space(ends.0), space(ends.1)))
    }

    fn class(&mut self, at: Range<usize>) -> Res<String> {
        let written = &self.text[at.clone()];
        if written.is_empty() || written.as_bytes()[0].is_ascii_digit() {
            return problem(at.start - 1..at.end.max(at.start), "expected the name of a class after `.`", None);
        }
        if self.byte(at.end) == b'\\' || !written.is_ascii() {
            let note = Some("write `:global(...)` around a class that code doesn't name");
            return problem(at, "the name of a class can have letters, digits, `-` and `_`", note);
        }
        let member = member(written);
        if member.is_empty() || KEYWORDS.contains(&member.as_str()) && !JOON_ONLY.contains(&member.as_str()) {
            let msg = format!("code can't name the class `{written}`, because the word is reserved");
            return problem(at, msg, None);
        }
        let name = format!("{}__{written}", self.prefix);
        let class = Class { written: written.to_string(), name: name.clone(), at: at.clone() };
        let first = self.classes.entry(member.clone()).or_insert(class);
        if first.written != written {
            let msg = format!("`.{}` and `.{written}` would both be called `{member}` in code", first.written);
            return problem(at, msg, None);
        }
        Ok(name)
    }
}

/// Properties in use, to notice one that is a letter off.
const PROPERTIES: &str = "
    accent-color additive-symbols align-content align-items align-self alignment-baseline all
    anchor-name anchor-scope animation animation-composition animation-delay animation-direction
    animation-duration animation-fill-mode animation-iteration-count animation-name
    animation-play-state animation-range animation-range-end animation-range-start
    animation-timeline animation-timing-function appearance ascent-override aspect-ratio
    backdrop-filter backface-visibility background background-attachment background-blend-mode
    background-clip background-color background-image background-origin background-position
    background-position-x background-position-y background-repeat background-size base-palette
    baseline-shift baseline-source block-size border border-block border-block-color
    border-block-end border-block-end-color border-block-end-style border-block-end-width
    border-block-start border-block-start-color border-block-start-style border-block-start-width
    border-block-style border-block-width border-bottom border-bottom-color
    border-bottom-left-radius border-bottom-right-radius border-bottom-style border-bottom-width
    border-collapse border-color border-end-end-radius border-end-start-radius border-image
    border-image-outset border-image-repeat border-image-slice border-image-source
    border-image-width border-inline border-inline-color border-inline-end border-inline-end-color
    border-inline-end-style border-inline-end-width border-inline-start border-inline-start-color
    border-inline-start-style border-inline-start-width border-inline-style border-inline-width
    border-left border-left-color border-left-style border-left-width border-radius border-right
    border-right-color border-right-style border-right-width border-spacing border-start-end-radius
    border-start-start-radius border-style border-top border-top-color border-top-left-radius
    border-top-right-radius border-top-style border-top-width border-width bottom
    box-decoration-break box-shadow box-sizing break-after break-before break-inside caption-side
    caret caret-color caret-shape clear clip clip-path clip-rule color color-interpolation
    color-scheme column-count column-fill column-gap column-rule column-rule-color column-rule-style
    column-rule-width column-span column-width columns contain contain-intrinsic-block-size
    contain-intrinsic-height contain-intrinsic-inline-size contain-intrinsic-size
    contain-intrinsic-width container container-name container-type content content-visibility
    corner-shape counter-increment counter-reset counter-set cursor cx cy d descent-override
    direction display dominant-baseline empty-cells fallback field-sizing fill fill-opacity
    fill-rule filter flex flex-basis flex-direction flex-flow flex-grow flex-shrink flex-wrap float
    flood-color flood-opacity font font-display font-family font-feature-settings font-kerning
    font-language-override font-optical-sizing font-palette font-size font-size-adjust font-stretch
    font-style font-synthesis font-synthesis-position font-synthesis-small-caps font-synthesis-style
    font-synthesis-weight font-variant font-variant-alternates font-variant-caps
    font-variant-east-asian font-variant-emoji font-variant-ligatures font-variant-numeric
    font-variant-position font-variation-settings font-weight font-width forced-color-adjust gap
    grid grid-area grid-auto-columns grid-auto-flow grid-auto-rows grid-column grid-column-end
    grid-column-gap grid-column-start grid-gap grid-row grid-row-end grid-row-gap grid-row-start
    grid-template grid-template-areas grid-template-columns grid-template-rows hanging-punctuation
    height hyphenate-character hyphenate-limit-chars hyphens image-orientation image-rendering
    inherits initial-letter initial-value inline-size inset inset-block inset-block-end
    inset-block-start inset-inline inset-inline-end inset-inline-start interactivity
    interpolate-size isolation justify-content justify-items justify-self left letter-spacing
    lighting-color line-break line-clamp line-gap-override line-height list-style list-style-image
    list-style-position list-style-type margin margin-block margin-block-end margin-block-start
    margin-bottom margin-inline margin-inline-end margin-inline-start margin-left margin-right
    margin-top margin-trim marker marker-end marker-mid marker-start mask mask-border mask-clip
    mask-composite mask-image mask-mode mask-origin mask-position mask-repeat mask-size mask-type
    math-depth math-shift math-style max-block-size max-height max-inline-size max-width
    min-block-size min-height min-inline-size min-width mix-blend-mode navigation negative
    object-fit object-position object-view-box offset offset-anchor offset-distance offset-path
    offset-position offset-rotate opacity order orphans outline outline-color outline-offset
    outline-style outline-width overflow overflow-anchor overflow-block overflow-clip-margin
    overflow-inline overflow-wrap overflow-x overflow-y overlay override-colors overscroll-behavior
    overscroll-behavior-block overscroll-behavior-inline overscroll-behavior-x overscroll-behavior-y
    pad padding padding-block padding-block-end padding-block-start padding-bottom padding-inline
    padding-inline-end padding-inline-start padding-left padding-right padding-top page
    page-break-after page-break-before page-break-inside paint-order perspective perspective-origin
    place-content place-items place-self pointer-events position position-anchor position-area
    position-try position-try-fallbacks position-try-order position-visibility prefix
    print-color-adjust quotes r range reading-flow reading-order resize right rotate row-gap
    ruby-align ruby-overhang ruby-position rx ry scale scroll-behavior scroll-initial-target
    scroll-margin scroll-margin-block scroll-margin-block-end scroll-margin-block-start
    scroll-margin-bottom scroll-margin-inline scroll-margin-inline-end scroll-margin-inline-start
    scroll-margin-left scroll-margin-right scroll-margin-top scroll-marker-group scroll-padding
    scroll-padding-block scroll-padding-block-end scroll-padding-block-start scroll-padding-bottom
    scroll-padding-inline scroll-padding-inline-end scroll-padding-inline-start scroll-padding-left
    scroll-padding-right scroll-padding-top scroll-snap-align scroll-snap-stop scroll-snap-type
    scroll-target-group scroll-timeline scroll-timeline-axis scroll-timeline-name scrollbar-color
    scrollbar-gutter scrollbar-width shape-image-threshold shape-margin shape-outside
    shape-rendering size size-adjust speak speak-as src stop-color stop-opacity stroke
    stroke-dasharray stroke-dashoffset stroke-linecap stroke-linejoin stroke-miterlimit
    stroke-opacity stroke-width suffix symbols syntax system tab-size table-layout text-align
    text-align-last text-anchor text-autospace text-box text-box-edge text-box-trim
    text-combine-upright text-decoration text-decoration-color text-decoration-line
    text-decoration-skip-ink text-decoration-style text-decoration-thickness text-emphasis
    text-emphasis-color text-emphasis-position text-emphasis-style text-indent text-justify
    text-orientation text-overflow text-rendering text-shadow text-size-adjust text-spacing-trim
    text-transform text-underline-offset text-underline-position text-wrap text-wrap-mode
    text-wrap-style timeline-scope top touch-action transform transform-box transform-origin
    transform-style transition transition-behavior transition-delay transition-duration
    transition-property transition-timing-function translate types unicode-bidi unicode-range
    user-select vector-effect vertical-align view-timeline view-timeline-axis view-timeline-inset
    view-timeline-name view-transition-class view-transition-name visibility white-space
    white-space-collapse widows width will-change word-break word-spacing word-wrap writing-mode x y
    z-index zoom
";

#[cfg(test)]
mod tests {
    use super::*;

    fn css(text: &str) -> String {
        match read_css("card.css", "card", text) {
            Ok(sheet) => sheet.css,
            Err(p) => format!("{}: {}", &text[p.at], p.msg),
        }
    }

    #[test]
    fn gives_classes_the_name_of_their_file() {
        for (text, expected) in [
            (".box { color: red }", ".card__box{color:red;}\n"),
            ("p.a > .b:hover, .c .d{top:.5em;}", "p.card__a > .card__b:hover, .card__c .card__d{top:.5em;}\n"),
            (".a/* .x */ .b /* { */ {}", ".card__a .card__b{}\n"),
            (".a[href=\".b\"]:not(.c) {}", ".card__a[href=\".b\"]:not(.card__c){}\n"),
            ("h1.a, .b2.c, .d-3.e {}", "h1.card__a, .card__b2.card__c, .card__d-3.card__e{}\n"),
            (":global(.dark, .x) .a {}", ".dark, .x .card__a{}\n"),
            (".a { &:hover, .b & { margin: 0 } }", ".card__a{&:hover, .card__b &{margin:0;}}\n"),
            (
                "@media (max-width: 40.5em) { .a { top: 1px; left: 2px } }",
                "@media (max-width: 40.5em){.card__a{top:1px;left:2px;}}\n",
            ),
            (
                ".a { animation: spin 1s, other 2s } @keyframes spin { from { top: 0 } 50.5% { top: 1px } }",
                ".card__a{animation:card__spin 1s, other 2s;}\n@keyframes card__spin{from{top:0;}50.5%{top:1px;}}\n",
            ),
            (
                ":root { --Main: #fff; background: url(data:image/png;base64,ab.c) }",
                ":root{--Main:#fff;background:url(data:image/png;base64,ab.c);}\n",
            ),
            (
                ".a { content: \"} .b\"; -webkit-x: 1; made-up: 1 }",
                ".card__a{content:\"} .b\";-webkit-x:1;made-up:1;}\n",
            ),
            (
                "@layer base, page; @font-face { src: url(\"a.b\") }",
                "@layer base, page;@font-face{src:url(\"a.b\");}\n",
            ),
        ] {
            assert_eq!(css(text), expected, "{text}");
        }
    }

    #[test]
    fn reports_what_a_browser_would_skip() {
        for (text, expected) in [
            (".a { colr: red }", "colr: there is no property `colr`, but there is `color`"),
            (".a { color: red\n  margin: 0 }", "d: there should be a `;` after this"),
            (".a { color: red", "{: this `{` is never closed"),
            (".a { } }", "}: nothing opens this `}`"),
            (".a { color }", "color : expected a property, as in `color: red`"),
            (".a { color: }", "color: `color` has no value"),
            (".a { top: calc(1px + 2px; }", "(: this bracket is never closed"),
            (".a { top: 1px) }", "): nothing opens this `)`"),
            (".a /* { }", "/*: this comment never ends"),
            (".a { content: \"x\n }", "\": this string has no end on its line"),
            ("color: red;", "color: red: expected `{` after this"),
            ("@import \"x.css\";", "@import \"x.css\": `@import` can't be used here"),
            (". a {}", ".: expected the name of a class after `.`"),
            (".sm\\:a {}", "sm: the name of a class can have letters, digits, `-` and `_`"),
            (".end {}", "end: code can't name the class `end`, because the word is reserved"),
            (".a-b {} .aB {}", "aB: `.a-b` and `.aB` would both be called `aB` in code"),
        ] {
            assert_eq!(css(text), expected, "{text}");
        }
    }

    #[test]
    fn names() {
        assert_eq!(member("main-title--big"), "mainTitleBig");
        assert_eq!(prefix("my_card.v2"), "my-card-v2");
        assert_eq!(prefix("404"), "css-404");
        assert!(one_off("color", "colr") && one_off("colr", "color") && one_off("top", "tpo") && one_off("a", "b"));
        assert!(!one_off("top", "top") && !one_off("top", "to-p1"));
    }
}
