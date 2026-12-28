//! What the functions of Postgres take and give.

use super::{Dialect, Kind, Value};

/// What an argument has to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arg {
    Is(Kind),
    /// A list of texts.
    Texts,
    /// Whatever comes, but not a bare `?`, whose type Postgres then wouldn't know.
    Any,
    /// What the first argument is a list of.
    Item,
}

/// When the result is null.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Null {
    /// If an argument is.
    Strict,
    Never,
    /// Also otherwise.
    Maybe,
}

pub struct Function {
    pub args: Vec<Arg>,
    /// How many of them have to be there.
    pub least: usize,
    /// Whether the last one can come any number of times.
    pub many: bool,
    /// `None` is the kind of the first argument.
    pub gives: Option<Kind>,
    pub null: Null,
}

/// Each line has names, then arguments and a result by a letter each. What is in parentheses can
/// be left out, `*` allows more of the last one, and after the result `!` is never null
/// and `?` always may be.
const FUNCTIONS: &str = "
abs = n =
ceil ceiling floor sign = n w
round trunc = n(w) n
sqrt exp ln degrees radians sin cos tan asin acos atan cbrt = n n
atan2 power pow mod div gcd = nn n
log = n(n) n
random pi = n
width_bucket = nnnw w
length char_length character_length octet_length ascii = s w
lower upper initcap reverse md5 quote_ident = s s
trim btrim ltrim rtrim = s(s) s
replace translate = sss s
substr substring = sw(w) s
left right repeat = sw s
lpad rpad = sw(s) s
strpos = ss w
split_part = ssw s
starts_with = ss b
regexp_replace = sss(s) s
regexp_count = ss w
concat = a* s!
concat_ws = sa* s
format = sa* s
chr = w s
to_char = as s
to_number = ss n
unaccent = s s
similarity word_similarity = ss n
string_to_array = ss L
array_to_string = as(s) s
cardinality = a w
array_length = aw w?
array_append array_remove = ae =
array_position = ae w?
now transaction_timestamp statement_timestamp clock_timestamp = t!
date_trunc = st(s) t
date_part = st n
extract = a n
timezone = st t
age = t(t) i
to_timestamp = n t
to_date = ss d
make_date = www d
date = t d
gen_random_uuid uuidv4 uuidv7 = u!
nextval currval = s w
lastval = w
setval = sw(b) w
to_json to_jsonb row_to_json array_to_json = a j
json_build_object jsonb_build_object json_build_array jsonb_build_array = (a*) j!
jsonb_set jsonb_insert = jLj(b) j
jsonb_strip_nulls = j j
json_array_length jsonb_array_length = j w
json_typeof jsonb_typeof = j s
jsonb_pretty = j s
jsonb_exists = js b
json_extract_path_text jsonb_extract_path_text = js* s?
json_extract_path jsonb_extract_path = js* j?
to_tsvector to_tsquery plainto_tsquery phraseto_tsquery websearch_to_tsquery = s(s) o
setweight = oa o
ts_rank ts_rank_cd = oo(n) n
ts_headline = aa(a)(a) s
encode = ys s
decode = ss y
sha256 = y y
digest = as y
hashtext = s w
pg_column_size = a w
current_setting = s(b) s?
version current_database = s!
";

fn arg(letter: char) -> Option<Arg> {
    Some(match letter {
        'a' => Arg::Any,
        'L' => Arg::Texts,
        'e' => Arg::Item,
        c => Arg::Is(kind(c)?),
    })
}

fn kind(letter: char) -> Option<Kind> {
    Some(match letter {
        'n' => Kind::Num,
        'w' => Kind::Int,
        's' => Kind::Str,
        'b' => Kind::Bool,
        'd' => Kind::Date,
        't' => Kind::Time,
        'i' => Kind::Interval,
        'j' => Kind::Json,
        'u' => Kind::Uuid,
        'y' => Kind::Bytes,
        'o' => Kind::Other,
        _ => return None,
    })
}

/// What a function takes and gives, if it is known. Those that work on many rows aren't here.
pub fn find(name: &str) -> Option<Function> {
    let line = FUNCTIONS.lines().find(|l| l.split(" = ").next().is_some_and(|n| n.split(' ').any(|n| n == name)))?;
    let (_, how) = line.split_once(" = ")?;
    let (takes, gives) = how.rsplit_once(' ').unwrap_or(("", how));
    let (mut args, mut least, mut optional) = (Vec::new(), 0, false);
    for c in takes.chars() {
        if c == '(' {
            optional = true;
        } else if let Some(a) = arg(c) {
            args.push(a);
            least += usize::from(!optional);
        }
    }
    let null = match gives.chars().nth(1) {
        Some('!') => Null::Never,
        Some('?') => Null::Maybe,
        _ => Null::Strict,
    };
    let letter = gives.chars().next()?;
    let gives = if letter == '=' { None } else { Some(kind(letter).unwrap_or(Kind::Str)) };
    Some(Function { args, least, many: takes.contains('*'), gives, null })
}

/// Whether the result is a list of texts.
pub fn gives_texts(name: &str) -> bool {
    name == "string_to_array"
}

/// What to write in Postgres instead of a function that only SQLite has.
pub fn instead(name: &str) -> Option<&'static str> {
    Some(match name {
        "ifnull" => "write `coalesce(...)`",
        "iif" => "write `CASE WHEN ... THEN ... ELSE ... END`",
        "group_concat" => "write `string_agg(text, ',')`",
        "instr" => "write `strpos(text, part)`",
        "datetime" | "julianday" | "unixepoch" | "strftime" => {
            "write `now()`, `date_trunc('day', time)`, `to_char(time, 'YYYY-MM')` or `extract(epoch FROM time)`"
        }
        "total" => "write `coalesce(sum(...), 0)`",
        "last_insert_rowid" | "changes" => "add `RETURNING id` to the change",
        "printf" => "write `format(...)`",
        "json_extract" => "write `column ->> 'name'`",
        _ => return None,
    })
}

/// How a value of one kind and another of a second one add up with `+` and `-`.
pub fn sum(op: &str, a: Value, b: Value) -> Option<Kind> {
    use Kind::*;
    let null = |k: Kind| matches!(k, Null | Any);
    Some(match (a.kind, op, b.kind) {
        (Int, _, Int) => Int,
        (Num | Int, _, Num | Int) => Num,
        (x, _, y) if null(x) || null(y) => {
            if null(x) {
                y
            } else {
                x
            }
        }
        (Date, _, Num | Int) | (Num | Int, "+", Date) => Date,
        (Date, "-", Date) => Int,
        (Date | Time, _, Interval) | (Interval, "+", Date | Time) => Time,
        (Date | Time, "-", Date | Time) => Interval,
        (Interval, _, Interval) => Interval,
        _ => return None,
    })
}

/// Whether a text written in the SQL can be of a kind. Postgres then takes it for that.
pub fn can_be(text: &str, kind: Kind) -> bool {
    let day = |t: &str| super::check::looks_like(t, "0000-00-00");
    match kind {
        Kind::Num => text.trim().parse::<f64>().is_ok(),
        Kind::Int => text.trim().parse::<i64>().is_ok(),
        Kind::Bool => ["true", "false", "t", "f", "yes", "no", "on", "off"].contains(&text),
        Kind::Date => day(text),
        Kind::Time => text.get(..10).is_some_and(day),
        Kind::Uuid => text.len() == 36 && text.chars().all(|c| c == '-' || c.is_ascii_hexdigit()),
        Kind::Json | Kind::Interval | Kind::Bytes | Kind::Other => true,
        Kind::Str | Kind::Enum | Kind::Any | Kind::Null => false,
    }
}

/// The functions that work on many rows.
pub fn aggregates(dialect: Dialect) -> &'static [&'static str] {
    match dialect {
        Dialect::Sqlite => &["count", "sum", "total", "avg", "group_concat", "string_agg"],
        Dialect::Postgres => &[
            "count",
            "sum",
            "avg",
            "min",
            "max",
            "string_agg",
            "array_agg",
            "bool_and",
            "bool_or",
            "every",
            "json_agg",
            "jsonb_agg",
            "json_object_agg",
            "jsonb_object_agg",
            "stddev",
            "variance",
        ],
    }
}
