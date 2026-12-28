//! The syntax tree. `docs/SPEC.md` has the grammar.

use std::rc::Rc;

use crate::css::Sheet;
use crate::datastar::Claims;
use crate::diag::Span;
use crate::html::{Field, Hole};
use crate::sql::{Dialect, Schema};

#[derive(Clone, Debug)]
pub struct Name {
    pub s: String,
    pub span: Span,
}

/// Identifies an expression, so the checker can leave notes for the emitter.
pub type ExprId = u32;

#[derive(Clone, Debug)]
pub struct Expr {
    pub id: ExprId,
    pub span: Span,
    pub kind: ExprKind,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Nil,
    Bool(bool),
    Num(String),
    /// The literal as written, with its quotes.
    Str(String),
    Name(String),
    Paren(Box<Expr>),
    Field(Box<Expr>, Name),
    Index(Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
    Method(Box<Expr>, Name, Vec<Expr>),
    Table(Vec<Item>),
    /// `NotFound { id = id }`
    Construct(Name, Vec<Item>),
    Unary(&'static str, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Fail(Box<Expr>),
    Cast(Box<Expr>, Type),
    /// `load(id)?`, which passes the errors of the call on.
    Try(Box<Expr>),
    /// `load(id) expect "why"`, which stops the program if the call fails.
    Expect(Box<Expr>, Box<Expr>),
    Fn(Box<FnDef>),
    /// `layer Db => expr`. The function has no parameters and gives the service.
    Layer(Name, Box<FnDef>),
    /// `<p>{text}</p>`
    Html(Vec<Part>),
    /// `route req { GET "/" => home(), _ => other() }`
    Route(Box<Expr>, Vec<RouteArm>),
    /// `match link { Page p => p.title, _ => "" }`
    Match(Box<Expr>, Vec<Case>),
    /// `layer { a, b }`
    Layers(Vec<Expr>),
    /// `` `Hello {name}` ``, with at least one value.
    Text(Vec<TextPart>),
    /// `...list`, only as the last argument of a call.
    Spread(Box<Expr>),
    /// What `cookie theme: Theme = Dark` gives `theme`.
    Cookie(Box<CookieDecl>),
}

impl Expr {
    /// Without parentheses around it.
    pub fn bare(&self) -> &Expr {
        match &self.kind {
            ExprKind::Paren(e) => e.bare(),
            _ => self,
        }
    }

    /// Whether this is a call, which can give several values.
    pub fn is_call(&self) -> bool {
        match &self.kind {
            ExprKind::Call(..) | ExprKind::Method(..) => true,
            ExprKind::Try(e) | ExprKind::Expect(e, _) => e.is_call(),
            _ => false,
        }
    }

    /// The call inside `load(id)?` or `load(id) expect "why"`.
    pub fn called(&self) -> &Expr {
        match &self.bare().kind {
            ExprKind::Try(e) | ExprKind::Expect(e, _) => e.called(),
            _ => self.bare(),
        }
    }

    /// Whether this runs something that may fail: a call, a check with `as`, or an operator,
    /// which a record can define.
    pub fn is_attempt(&self) -> bool {
        match &self.kind {
            ExprKind::Call(..) | ExprKind::Method(..) | ExprKind::Cast(..) => true,
            ExprKind::Unary(op, _) => *op != "not",
            ExprKind::Binary(op, ..) => !matches!(*op, "and" | "or"),
            _ => false,
        }
    }
}

/// A part of a text with values in it.
#[derive(Clone, Debug)]
pub enum TextPart {
    /// A literal as Lua writes it, with its quotes.
    Ready(String),
    Value(Expr),
}

/// A part of HTML in code.
#[derive(Clone, Debug)]
pub enum Part {
    /// HTML that is ready to be sent.
    Ready(String),
    Hole(Hole, Expr),
    /// `data-on:click={$count += 1}`, which runs in the browser.
    Browser(Browser),
}

/// An attribute with LuaJoon for the browser. The names of signals start with `$` here.
#[derive(Clone, Debug)]
pub struct Browser {
    pub attribute: String,
    pub code: Code,
}

#[derive(Clone, Debug)]
pub enum Code {
    /// `data-text={$count + 1}`
    Value(Expr),
    /// `data-on:click={$count += 1; post("/votes")}`
    Act(Vec<Step>),
    /// `data-bind={$name}`, and what kind of field that is on.
    Bind(Name, Field),
}

#[derive(Clone, Debug)]
pub enum Step {
    /// `$count += 1`
    Set(Name, Expr),
    /// `post("/votes", { retry = "never" })`: the method, the address and the options.
    Ask(Name, Expr, Vec<(Name, Expr)>),
}

impl Browser {
    pub fn exprs(&self) -> impl Iterator<Item = &Expr> {
        let all: Vec<&Expr> = match &self.code {
            Code::Value(e) => vec![e],
            Code::Act(steps) => steps.iter().flat_map(Step::exprs).collect(),
            Code::Bind(..) => Vec::new(),
        };
        all.into_iter()
    }
}

impl Step {
    fn exprs(&self) -> impl Iterator<Item = &Expr> {
        let (e, options) = match self {
            Step::Set(_, e) => (e, &[][..]),
            Step::Ask(_, address, options) => (address, options.as_slice()),
        };
        std::iter::once(e).chain(options.iter().map(|(_, e)| e))
    }
}

/// `signal $count: integer = 0`: a variable of the page, in the browser.
#[derive(Clone, Debug)]
pub struct SignalDecl {
    pub name: Name,
    pub ty: Option<Type>,
    pub start: Expr,
    pub exported: bool,
}

/// `cookie theme: Theme = Dark with { days = 365, domain = site }`
#[derive(Clone, Debug)]
pub struct CookieDecl {
    /// What it is called in the browser too.
    pub name: Name,
    pub ty: Type,
    /// What a visitor without it has.
    pub start: Option<Expr>,
    /// How long the browser keeps it. Otherwise until the browser is closed.
    pub seconds: Option<u64>,
    /// The `Site` whose subdomains all get it.
    pub domain: Option<Expr>,
}

#[derive(Clone, Debug)]
pub enum Item {
    /// `...user`, which comes first: the fields that aren't written are taken from there.
    Copy(Expr),
    Pos(Expr),
    Named(Name, Expr),
    Keyed(Expr, Expr),
}

impl Item {
    pub fn value(&self) -> &Expr {
        let (Item::Copy(v) | Item::Pos(v) | Item::Named(_, v) | Item::Keyed(_, v)) = self;
        v
    }
}

/// One line of a `match`.
#[derive(Clone, Debug)]
pub struct Case {
    pub span: Span,
    pub look: Look,
    /// `Paid { total } if total > 100 => ...`
    pub guard: Option<Expr>,
    pub body: CaseBody,
}

/// What a case, or a field in one, asks of a value, and the names it gives: `Paid { total } p`.
#[derive(Clone, Debug)]
pub struct Look {
    pub span: Span,
    pub pattern: Pattern,
    pub fields: Vec<FieldLook>,
    /// The name for the value itself.
    pub binding: Option<Name>,
}

/// `total`, which names the field, or `status = "open"`.
#[derive(Clone, Debug)]
pub struct FieldLook {
    pub name: Name,
    pub look: Option<Look>,
}

impl Look {
    /// Every name it gives to something, but for the later values of `Ok a, b`.
    pub fn names(&self) -> Vec<&Name> {
        let inside = self.fields.iter().flat_map(|f| f.look.as_ref().map_or(vec![&f.name], Look::names));
        self.binding.iter().chain(inside).collect()
    }
}

impl Case {
    /// Whether this is `Ok user => user`, which gives what it matched and nothing else.
    pub fn is_plain(&self) -> bool {
        match (&self.look.binding, &self.body) {
            (Some(b), CaseBody::Expr(e)) if self.guard.is_none() && self.look.fields.is_empty() => {
                matches!(&e.kind, ExprKind::Name(n) if *n == b.s)
            }
            _ => false,
        }
    }

    /// Whether this takes every value of its pattern, or only some.
    pub fn takes_all(&self) -> bool {
        self.guard.is_none() && self.look.fields.iter().all(|f| f.look.is_none())
    }

    /// The same case, where `Ok` is the name of a record.
    pub fn with_record(&self) -> Case {
        let mut case = self.clone();
        if matches!(&case.look.pattern, Pattern::Ok(more) if more.is_empty()) {
            let at = Span { end: self.span.start + "Ok".len() as u32, ..self.span };
            case.look.pattern = Pattern::Names(vec![Name { s: "Ok".to_string(), span: at }]);
        }
        case
    }
}

#[derive(Clone, Debug)]
pub enum Pattern {
    /// `Ok user`, for a call that didn't fail. These are names for its second and later
    /// values.
    Ok(Vec<Name>),
    /// Records or errors.
    Names(Vec<Name>),
    /// Texts, without quotes.
    Texts(Vec<Name>),
    /// Numbers or booleans, as Lua writes them.
    Plain(Vec<Name>),
    Nil,
    /// `_`
    Rest,
}

#[derive(Clone, Debug)]
pub enum CaseBody {
    Expr(Expr),
    /// `do ... end`, only where the `match` is a statement.
    Block(Block),
}

/// One line of a `route`.
#[derive(Clone, Debug)]
pub struct RouteArm {
    /// `None` for `_`, which takes what no other line does.
    pub route: Option<Route>,
    pub form: Option<RouteForm>,
    /// What follows `from`: the other websites that may send this too.
    pub from: Option<Expr>,
    /// The word `prefetch`, if browsers may load the page before someone clicks on a link to it.
    pub prefetch: Option<Span>,
    pub body: Expr,
}

impl RouteArm {
    /// The variables it sets, in the order in which its function takes them.
    pub fn names(&self) -> impl Iterator<Item = &Name> {
        let path = self.route.iter().flat_map(|r| &r.segments).filter_map(Segment::name);
        path.chain(self.form.iter().map(|f| &f.name))
    }
}

/// `(new: NewPost)` after the path.
#[derive(Clone, Debug)]
pub struct RouteForm {
    pub name: Name,
    /// What reads it, `NewPost.fromForm`.
    pub read: Expr,
}

#[derive(Clone, Debug)]
pub struct Route {
    pub method: String,
    pub path: String,
    pub path_span: Span,
    pub segments: Vec<Segment>,
}

/// A part of a path between slashes, from the most to the least specific.
#[derive(Clone, Debug)]
pub enum Segment {
    Text(String),
    /// `:id(integer)`
    Integer(Name),
    /// `:price(number)`
    Number(Name),
    /// `:id`
    Any(Name),
    /// `*path`, which takes the rest and comes last.
    Rest(Name),
}

impl Segment {
    /// The variable it sets.
    pub fn name(&self) -> Option<&Name> {
        match self {
            Segment::Text(_) => None,
            Segment::Integer(n) | Segment::Number(n) | Segment::Any(n) | Segment::Rest(n) => Some(n),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GenericKind {
    Type,
    Errors,
    Services,
}

#[derive(Clone, Debug)]
pub struct GenericName {
    pub kind: GenericKind,
    pub name: Name,
}

/// The parts of a signature after the parameters. `None` means not written.
#[derive(Clone, Debug, Default)]
pub struct Sig {
    pub ret: Option<Type>,
    pub errors: Option<Vec<Name>>,
    pub services: Option<Vec<Name>>,
}

impl Sig {
    pub fn is_empty(&self) -> bool {
        self.ret.is_none() && self.errors.is_none() && self.services.is_none()
    }
}

#[derive(Clone, Debug)]
pub struct Param {
    pub name: Name,
    pub ty: Option<Type>,
    /// `greeting: string = "Hello"`
    pub default: Option<Expr>,
}

#[derive(Clone, Debug)]
pub struct FnDef {
    pub span: Span,
    /// `None` for a function expression. A function of a record is called
    /// `User:greet` or `User.new`, which no variable can be.
    pub name: Option<Name>,
    /// The record that the function belongs to.
    pub owner: Option<Owner>,
    /// Those of the owner come first.
    pub generics: Vec<GenericName>,
    /// A method's first one is `self`.
    pub params: Vec<Param>,
    /// `...parts: string`, which comes last.
    pub rest: Option<Param>,
    pub sig: Sig,
    pub cached: Option<Cached>,
    pub body: FnBody,
}

/// `cached fn card(title: string): Picture with { max = 500 }`
#[derive(Clone, Copy, Debug)]
pub struct Cached {
    /// Of the word `cached`.
    pub span: Span,
    /// How many answers it keeps.
    pub max: u64,
}

/// What the function of `test "a deleted picture is gone"` is called, which no variable can be.
pub fn test_name(what: &str) -> String {
    format!("test \"{what}\"")
}

impl FnDef {
    /// What a test is about, if this is one.
    pub fn test(&self) -> Option<&str> {
        self.name.as_ref()?.s.strip_prefix("test \"")?.strip_suffix('"')
    }

    /// Whether a program starts here: `main`, or a test.
    pub fn is_start(&self) -> bool {
        self.test().is_some() || self.name.as_ref().is_some_and(|n| n.s == "main")
    }
}

#[derive(Clone, Debug)]
pub struct Owner {
    pub name: Name,
    pub generics: usize,
    /// The name after the `:` or `.`.
    pub member: Name,
    /// `fn User:greet()`, not `fn User.new()`.
    pub method: bool,
}

#[derive(Clone, Debug)]
pub enum FnBody {
    Block(Block),
    /// `fn(x) => expr`
    Expr(Expr),
}

#[derive(Clone, Debug)]
pub struct Type {
    pub span: Span,
    pub kind: TypeKind,
}

impl Type {
    /// Whether the type is written with this name.
    pub fn mentions(&self, name: &str) -> bool {
        let any = |all: &[Type]| all.iter().any(|t| t.mentions(name));
        let sig = |s: &Sig| {
            let names = s.errors.iter().chain(&s.services).flatten();
            s.ret.as_ref().is_some_and(|t| t.mentions(name)) || names.into_iter().any(|n| n.s == name)
        };
        match &self.kind {
            TypeKind::Nil | TypeKind::Text(_) => false,
            TypeKind::Name(n, args) => n.s == name || any(args),
            TypeKind::Array(t) | TypeKind::Optional(t) | TypeKind::Read(t) => t.mentions(name),
            TypeKind::Map(k, v) => k.mentions(name) || v.mentions(name),
            TypeKind::Union(all) | TypeKind::Tuple(all) => any(all),
            TypeKind::Fn(f) => {
                f.params.iter().any(|(_, t)| t.mentions(name))
                    || f.variadic.as_ref().is_some_and(|t| t.mentions(name))
                    || sig(&f.sig)
            }
            TypeKind::Layer(_, s) => sig(s),
        }
    }
}

#[derive(Clone, Debug)]
pub enum TypeKind {
    Nil,
    Name(Name, Vec<Type>),
    Array(Box<Type>),
    Map(Box<Type>, Box<Type>),
    Optional(Box<Type>),
    /// `read string[]`
    Read(Box<Type>),
    Union(Vec<Type>),
    /// Several return values, or none for `()`.
    Tuple(Vec<Type>),
    /// `"done"`, without the quotes.
    Text(String),
    Fn(Box<FnType>),
    /// `layer Db & Log fails E needs S`. The signature has no result type.
    Layer(Vec<Name>, Box<Sig>),
}

#[derive(Clone, Debug)]
pub struct FnType {
    pub generics: Vec<GenericName>,
    pub params: Vec<(Option<Name>, Type)>,
    pub variadic: Option<Type>,
    pub sig: Sig,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub stats: Vec<Stat>,
    /// The token that closes the block, such as `end` or `else`.
    pub close: Span,
}

#[derive(Clone, Debug)]
pub struct Stat {
    pub span: Span,
    pub kind: StatKind,
}

#[derive(Clone, Debug)]
pub enum StatKind {
    Local(Vec<(Name, Option<Type>)>, Vec<Expr>),
    Assign(Vec<Expr>, Vec<Expr>),
    /// A call, also with `?` or `expect`, a `fail` or a `match`.
    Expr(Expr),
    Do(Block),
    While(Expr, Block),
    Repeat(Block, Expr),
    If(Vec<(Expr, Block)>, Option<Block>),
    NumFor(Name, Vec<Expr>, Block),
    GenFor(Vec<Name>, Expr, Block),
    Fn(Box<FnDef>),
    Provide(Vec<Given>, Block),
    Return(Vec<Expr>),
    Break,
    Continue,
}

/// One entry of a `provide`.
#[derive(Clone, Debug)]
pub enum Given {
    /// `expr: Db`
    Value(Expr, Name),
    Layer(Expr),
}

impl Given {
    pub fn expr(&self) -> &Expr {
        let (Given::Value(e, _) | Given::Layer(e)) = self;
        e
    }
}

#[derive(Clone, Debug)]
pub struct TypeDecl {
    pub name: Name,
    pub generics: Vec<GenericName>,
    /// `record Note derives Json, Row { ... }`
    pub derives: Vec<Name>,
    /// Fields that JSON or a table calls something else: `url as "html_url": string`.
    pub renamed: Vec<(Name, String)>,
    /// Rules for a field, and what it tells the functions that its record derives:
    /// `title: string with { max = 80 }`.
    pub options: Vec<(Name, Vec<(Name, OptionValue)>)>,
    /// Fields that are only set when the record is made: `read id: number`.
    pub read: Vec<Name>,
    /// Methods of an interface, or of a record that Lua code provides.
    pub methods: Vec<(Name, FnType)>,
    /// Set for a record that is a case of an enum.
    pub case: Option<CaseOf>,
    /// `opaque record Email { ... }`: only its own module can make or change one.
    pub opaque: bool,
    pub kind: TypeDeclKind,
}

/// What tells a case of an enum from the others: the field `tag` holds `text`, when the program
/// runs and in JSON.
#[derive(Clone, Debug)]
pub struct CaseOf {
    pub tag: String,
    pub text: String,
}

#[derive(Clone, Debug)]
pub enum OptionValue {
    /// As Lua writes it.
    Literal(String),
    /// The function in `check = isCode`.
    Name(Name),
}

#[derive(Clone, Debug)]
pub enum TypeDeclKind {
    Record(Vec<(Name, Type)>),
    /// `enum Order { Paid { total: number }, Unpaid }`, by the names of its cases. Each is also
    /// a declaration of its own, a record with [`TypeDecl::case`].
    Enum(Vec<Name>),
    /// `interface Named { name: string }`
    Interface(Vec<(Name, Type)>),
    Error(Vec<(Name, Type)>),
    Service(Vec<(Name, Type)>),
    Alias(Type),
    /// `newtype UserId = string`
    Newtype(Type),
    /// `database Notes from "schema.sql"`, or `from postgres "migrations"`
    Database(DatabaseDecl),
    /// `styles Card from "card.css"`
    Styles(StylesDecl),
}

#[derive(Clone, Debug)]
pub struct StylesDecl {
    pub path: String,
    pub path_span: Span,
    /// Filled in when the module is loaded. `None` if the file has errors.
    pub sheet: Option<Rc<Sheet>>,
}

#[derive(Clone, Debug)]
pub struct DatabaseDecl {
    pub dialect: Dialect,
    /// A file with all the tables, or a directory of migrations.
    pub path: String,
    pub path_span: Span,
    /// Filled in when the module is loaded. `None` if the file has errors.
    pub schema: Option<Rc<Schema>>,
}

#[derive(Clone, Debug)]
pub struct Import {
    pub names: Vec<Name>,
    pub from: String,
    pub from_span: Span,
}

/// `extern module "name" ... end`, found only in declaration files.
#[derive(Clone, Debug)]
pub struct Extern {
    pub module: String,
    pub span: Span,
    pub types: Vec<TypeDecl>,
    pub members: Vec<(Name, Type)>,
    /// Where the names of those with `pure` are: their answers follow from what they are given.
    pub pure: Vec<Span>,
}

#[derive(Clone, Debug)]
pub struct TopStat {
    pub exported: bool,
    /// `const x = f()`: a local whose value is worked out while compiling.
    pub early: bool,
    pub stat: Stat,
}

impl TopStat {
    pub fn cookie(&self) -> Option<&CookieDecl> {
        match &self.stat.kind {
            StatKind::Local(_, values) => match values.as_slice() {
                [Expr { kind: ExprKind::Cookie(c), .. }] => Some(c),
                _ => None,
            },
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Module {
    pub imports: Vec<Import>,
    pub types: Vec<TypeDecl>,
    pub stats: Vec<TopStat>,
    pub externs: Vec<Extern>,
    pub signals: Vec<SignalDecl>,
    /// What the attributes for Datastar say, and where forms and links lead.
    pub datastar: Vec<Claims>,
    pub end: Span,
}
