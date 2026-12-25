//! Values on their way to Postgres and back.
//!
//! Values go there as text, which Postgres reads as whatever the statement needs. Rows come back
//! as Postgres has them, and are turned into Lua's values without copies in between.

use std::error::Error;
use std::ffi::c_int;

use mlua::ffi::{self, lua_State};
use mlua::{Lua, Table};
use tokio_postgres::types::private::BytesMut;
use tokio_postgres::types::{Format, FromSql, IsNull, Kind, ToSql, Type};
use tokio_postgres::Row;

use crate::value::Plain;

type Problem = Box<dyn Error + Sync + Send>;

// To Postgres -----------------------------------------------------------------------------

impl std::fmt::Debug for Plain {
    /// Without the value, which may be secret.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a value")
    }
}

fn number(n: f64) -> String {
    if n.is_infinite() {
        return if n > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    // Without this, zero could be `-0`.
    if n == 0.0 {
        "0".into()
    } else {
        n.to_string()
    }
}

/// A list the way Postgres writes one, `{"a","b"}`.
fn list(all: &[(Plain, Plain)], out: &mut BytesMut) -> Result<(), Problem> {
    let mut items: Vec<(f64, &Plain)> = Vec::new();
    for (key, item) in all {
        let Plain::Number(at) = key else { return Err("Postgres can't hold a table with names".into()) };
        items.push((*at, item));
    }
    items.sort_by(|(a, _), (b, _)| a.total_cmp(b));
    if items.iter().enumerate().any(|(i, (at, _))| *at != (i + 1) as f64) {
        return Err("Postgres can't hold a list with gaps".into());
    }
    out.extend_from_slice(b"{");
    for (i, (_, item)) in items.iter().enumerate() {
        if i > 0 {
            out.extend_from_slice(b",");
        }
        match item {
            Plain::Table(inner) => list(inner, out)?,
            Plain::Text(text) => {
                out.extend_from_slice(b"\"");
                for byte in text {
                    if matches!(byte, b'"' | b'\\') {
                        out.extend_from_slice(b"\\");
                    }
                    out.extend_from_slice(&[*byte]);
                }
                out.extend_from_slice(b"\"");
            }
            Plain::Number(n) => out.extend_from_slice(number(*n).as_bytes()),
            Plain::Boolean(b) => out.extend_from_slice(if *b { b"t" } else { b"f" }),
            Plain::Nil => out.extend_from_slice(b"NULL"),
        }
    }
    out.extend_from_slice(b"}");
    Ok(())
}

impl ToSql for Plain {
    fn to_sql(&self, _: &Type, out: &mut BytesMut) -> Result<IsNull, Problem> {
        match self {
            Plain::Nil => return Ok(IsNull::Yes),
            Plain::Boolean(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
            Plain::Number(n) => out.extend_from_slice(number(*n).as_bytes()),
            Plain::Text(text) => out.extend_from_slice(text),
            Plain::Table(all) => list(all, out)?,
        }
        Ok(IsNull::No)
    }

    fn accepts(_: &Type) -> bool {
        true
    }

    fn encode_format(&self, ty: &Type) -> Format {
        // Bytes would need escapes in a text.
        match (self, base(ty)) {
            (Plain::Text(_), t) if *t == Type::BYTEA => Format::Binary,
            _ => Format::Text,
        }
    }

    fn to_sql_checked(&self, ty: &Type, out: &mut BytesMut) -> Result<IsNull, Problem> {
        self.to_sql(ty, out)
    }
}

// From Postgres ---------------------------------------------------------------------------

/// The type behind a domain.
fn base(ty: &Type) -> &Type {
    match ty.kind() {
        Kind::Domain(inner) => base(inner),
        _ => ty,
    }
}

/// How to read a column.
#[derive(Clone, Copy, Debug, PartialEq)]
enum How {
    Bool,
    Int,
    Float4,
    Float8,
    Numeric,
    Text,
    /// Text after a byte with a version.
    Jsonb,
    Uuid,
    Date,
    Time,
    Void,
}

fn how(ty: &Type) -> Option<How> {
    let ty = base(ty);
    Some(match *ty {
        Type::BOOL => How::Bool,
        Type::INT2 | Type::INT4 | Type::INT8 | Type::OID => How::Int,
        Type::FLOAT4 => How::Float4,
        Type::FLOAT8 => How::Float8,
        Type::NUMERIC => How::Numeric,
        Type::TEXT
        | Type::VARCHAR
        | Type::BPCHAR
        | Type::NAME
        | Type::JSON
        | Type::BYTEA
        | Type::XML
        | Type::UNKNOWN => How::Text,
        Type::CHAR => How::Text,
        Type::JSONB => How::Jsonb,
        Type::UUID => How::Uuid,
        Type::DATE => How::Date,
        Type::TIMESTAMP | Type::TIMESTAMPTZ => How::Time,
        Type::VOID => How::Void,
        _ if matches!(ty.kind(), Kind::Enum(_)) || ty.name() == "citext" => How::Text,
        _ => return None,
    })
}

/// How to read each column, or what is wrong with one.
pub fn readable(columns: &[tokio_postgres::Column]) -> Result<Vec<(Column, String)>, String> {
    let one = |c: &tokio_postgres::Column| {
        let found = match base(c.type_()).kind() {
            Kind::Array(item) => how(item).filter(|h| *h != How::Void).map(|h| Column { how: h, list: true }),
            _ => how(c.type_()).map(|h| Column { how: h, list: false }),
        };
        let wrong =
            || format!("the column `{0}` is {1}, which has to become text, as in `{0}::text`", c.name(), c.type_());
        Ok((found.ok_or_else(wrong)?, c.name().to_string()))
    };
    columns.iter().map(one).collect()
}

/// How to read a column that can be a list.
#[derive(Clone, Copy, Debug)]
pub struct Column {
    how: How,
    list: bool,
}

/// The bytes of a value, as they came.
struct Raw<'a>(&'a [u8]);

impl<'a> FromSql<'a> for Raw<'a> {
    fn from_sql(_: &Type, raw: &'a [u8]) -> Result<Raw<'a>, Problem> {
        Ok(Raw(raw))
    }

    fn accepts(_: &Type) -> bool {
        true
    }
}

fn int(raw: &[u8]) -> i64 {
    match raw.len() {
        2 => i64::from(i16::from_be_bytes([raw[0], raw[1]])),
        4 => i64::from(i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]])),
        8 => i64::from_be_bytes(raw.try_into().unwrap_or_default()),
        _ => 0,
    }
}

/// `numeric` comes as digits to the base of 10000.
fn numeric(raw: &[u8]) -> f64 {
    let at = |i: usize| raw.get(2 * i..2 * i + 2).map_or(0, int);
    match at(2) as u16 {
        0xC000 => return f64::NAN,
        0xD000 => return f64::INFINITY,
        0xF000 => return f64::NEG_INFINITY,
        _ => {}
    }
    let (count, weight) = (at(0) as usize, at(1));
    // As one whole number and an exponent, so that the result is the nearest there is.
    let mut text = String::from(if at(2) == 0 { "" } else { "-" });
    text += "0";
    for i in 0..count {
        text += &format!("{:04}", at(4 + i));
    }
    text += &format!("e{}", (weight - count as i64 + 1) * 4);
    text.parse().unwrap_or(f64::NAN)
}

/// Digits of a fixed number, into a buffer.
fn digits(out: &mut [u8], mut n: i64) {
    for place in out.iter_mut().rev() {
        *place = b'0' + (n % 10) as u8;
        n /= 10;
    }
}

/// `2026-12-24T21:31:52.000Z`, or only the date. Gives how much of it there is.
fn moment(out: &mut [u8; 24], days: i64, ms: Option<i64>) -> Option<usize> {
    // Counting from 1 March of the year 0, leap days come last.
    let shifted = days + 730_425;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let part = (5 * day_of_year + 2) / 153;
    let month = if part < 10 { part + 3 } else { part - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    if !(0..=9999).contains(&year) {
        return None;
    }
    out.copy_from_slice(b"0000-00-00T00:00:00.000Z");
    digits(&mut out[0..4], year);
    digits(&mut out[5..7], month);
    digits(&mut out[8..10], day_of_year - (153 * part + 2) / 5 + 1);
    let Some(ms) = ms else { return Some(10) };
    digits(&mut out[11..13], ms / 3_600_000);
    digits(&mut out[14..16], ms / 60_000 % 60);
    digits(&mut out[17..19], ms / 1000 % 60);
    digits(&mut out[20..23], ms % 1000);
    Some(24)
}

const DAY: i64 = 86_400_000;

/// Give one value to Lua. This can raise an error, so nothing in it may need to be dropped.
unsafe fn push(state: *mut lua_State, how: How, raw: &[u8]) {
    let text = |t: &[u8]| {
        ffi::lua_pushlstring(state, t.as_ptr().cast(), t.len());
    };
    let time = |days: i64, ms: Option<i64>| {
        let mut out = [0; 24];
        match moment(&mut out, days, ms) {
            Some(n) => text(&out[..n]),
            None => text(b"infinity"),
        }
    };
    match how {
        How::Bool => ffi::lua_pushboolean(state, c_int::from(raw.first() == Some(&1))),
        How::Int => ffi::lua_pushnumber(state, int(raw) as f64),
        How::Float4 => {
            // The shortest number that is the same, and not 0.10000000149011612 for 0.1.
            let mut out = [0u8; 32];
            let n = f32::from_be_bytes(raw.try_into().unwrap_or_default());
            let mut rest = &mut out[..];
            let written = std::io::Write::write_fmt(&mut rest, format_args!("{n:e}")).is_ok();
            let left = rest.len();
            let shown = std::str::from_utf8(&out[..32 - left]).ok().filter(|_| written);
            ffi::lua_pushnumber(state, shown.and_then(|t| t.parse().ok()).unwrap_or(f64::from(n)));
        }
        How::Float8 => ffi::lua_pushnumber(state, f64::from_be_bytes(raw.try_into().unwrap_or_default())),
        How::Numeric => {
            let n = numeric(raw);
            ffi::lua_pushnumber(state, n);
        }
        How::Text => text(raw),
        How::Jsonb => text(raw.get(1..).unwrap_or_default()),
        How::Uuid => {
            let mut out = *b"00000000-0000-0000-0000-000000000000";
            let mut at = 0;
            for byte in raw.iter().take(16) {
                for digit in [byte >> 4, byte & 15] {
                    if out[at] == b'-' {
                        at += 1;
                    }
                    out[at] = b"0123456789abcdef"[digit as usize];
                    at += 1;
                }
            }
            text(&out);
        }
        How::Date => time(int(raw), None),
        How::Time => {
            // Postgres has microseconds.
            let ms = int(raw).div_euclid(1000);
            time(ms.div_euclid(DAY), Some(ms.rem_euclid(DAY)));
        }
        How::Void => ffi::lua_pushnil(state),
    }
}

/// The items of a list. `None` for one with several dimensions, or with null in it.
fn items(raw: &[u8]) -> Option<(usize, Items<'_>)> {
    let word = |i: usize| raw.get(4 * i..4 * i + 4).map(int);
    if word(0)? == 0 {
        return Some((0, Items(&[])));
    }
    // Then come whether there are nulls, the type, and the size and first position.
    let one = word(0)? == 1;
    (one && word(1)? == 0).then_some((word(3)? as usize, Items(raw.get(20..)?)))
}

struct Items<'a>(&'a [u8]);

impl<'a> Iterator for Items<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        let size = int(self.0.get(..4)?) as usize;
        let item = self.0.get(4..4 + size)?;
        self.0 = &self.0[4 + size..];
        Some(item)
    }
}

/// What a statement gave.
pub struct Rows {
    pub columns: Vec<(Column, String)>,
    pub rows: Vec<Row>,
    /// How many rows it changed or gave.
    pub changed: u64,
}

fn raw(row: &Row, at: usize) -> Option<&[u8]> {
    row.try_get::<_, Option<Raw>>(at).ok().flatten().map(|r| r.0)
}

impl Rows {
    /// Find what Lua can't have, before anything is made for Lua.
    pub fn check(&self) -> Result<(), String> {
        for (at, (how, name)) in self.columns.iter().enumerate().filter(|(_, (h, _))| h.list) {
            let _ = how;
            if self.rows.iter().filter_map(|r| raw(r, at)).any(|r| items(r).is_none()) {
                return Err(format!(
                    "the list in `{name}` has null or other lists in it; `array_remove({name}, NULL)` leaves null out"
                ));
            }
        }
        Ok(())
    }

    /// The rows as Lua has them, each by the names of its columns.
    pub fn table(&self, lua: &Lua) -> mlua::Result<Table> {
        // SAFETY: only references are alive in there, so an error skips nothing.
        unsafe {
            lua.exec_raw((), |state| {
                ffi::lua_createtable(state, self.rows.len() as c_int, 0);
                // The names once, since each of them is looked up in Lua's list of texts.
                let names = ffi::lua_gettop(state) + 1;
                ffi::luaL_checkstack(state, self.columns.len() as c_int + 8, std::ptr::null());
                for (_, name) in &self.columns {
                    ffi::lua_pushlstring(state, name.as_ptr().cast(), name.len());
                }
                for (n, row) in self.rows.iter().enumerate() {
                    ffi::lua_createtable(state, 0, self.columns.len() as c_int);
                    for (at, (how, _)) in self.columns.iter().enumerate() {
                        let Some(value) = raw(row, at) else { continue };
                        ffi::lua_pushvalue(state, names + at as c_int);
                        if how.list {
                            let (count, all) = items(value).unwrap_or((0, Items(&[])));
                            ffi::lua_createtable(state, count as c_int, 0);
                            for (i, item) in all.enumerate() {
                                push(state, how.how, item);
                                ffi::lua_rawseti(state, -2, (i + 1) as _);
                            }
                        } else {
                            push(state, how.how, value);
                        }
                        ffi::lua_rawset(state, -3);
                    }
                    ffi::lua_rawseti(state, names - 1, (n + 1) as _);
                }
                ffi::lua_settop(state, names - 1);
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_numerics() {
        let digits = |all: &[i16]| all.iter().flat_map(|n| n.to_be_bytes()).collect::<Vec<u8>>();
        assert_eq!(numeric(&digits(&[2, 0, 0, 2, 12, 3400])), 12.34);
        assert_eq!(numeric(&digits(&[1, -1, 0x4000, 4, 5])), -0.0005);
        assert_eq!(numeric(&digits(&[1, 1, 0, 0, 3])), 30000.0);
        assert_eq!(numeric(&digits(&[0, 0, 0, 0])), 0.0);
        assert_eq!(numeric(&digits(&[3, 0, 0, 5, 0, 1000, 5])), 0.1000_0005);
    }

    #[test]
    fn writes_times() {
        let shown = |days, ms| {
            let mut out = [0; 24];
            moment(&mut out, days, ms).map(|n| String::from_utf8_lossy(&out[..n]).to_string())
        };
        assert_eq!(shown(0, None).as_deref(), Some("2000-01-01"));
        assert_eq!(shown(-1, None).as_deref(), Some("1999-12-31"));
        assert_eq!(shown(9490, Some(77_512_034)).as_deref(), Some("2025-12-25T21:31:52.034Z"));
        assert_eq!(shown(59, None).as_deref(), Some("2000-02-29"));
        assert_eq!(shown(i64::from(i32::MAX), None), None);
    }

    #[test]
    fn writes_lists() {
        let of = |all: Vec<Plain>| {
            let all = all.into_iter().enumerate().map(|(i, v)| (Plain::Number((i + 1) as f64), v)).collect();
            let mut out = BytesMut::new();
            Plain::Table(all).to_sql(&Type::TEXT_ARRAY, &mut out).map(|_| String::from_utf8_lossy(&out).to_string())
        };
        let text = |t: &str| Plain::Text(t.into());
        assert_eq!(of(vec![text("a\"b\\"), text("")]).expect("a list"), r#"{"a\"b\\",""}"#);
        assert_eq!(
            of(vec![Plain::Number(1.0), Plain::Number(-2.5), Plain::Boolean(true)]).expect("a list"),
            "{1,-2.5,t}"
        );
        assert_eq!(of(vec![]).expect("a list"), "{}");
    }
}
