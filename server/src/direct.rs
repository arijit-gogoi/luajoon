//! Functions that Lua calls several times in each request, written against Lua's C API.
//! mlua's conversions would take most of their time.
//!
//! A Lua error, such as when memory runs out, jumps over Rust code without dropping what it
//! holds. So whatever could raise one happens outside of [`guard`], where nothing is left to
//! drop. What needs memory in Lua is only `push`.

use std::cell::{Cell, RefCell};
use std::ffi::{c_int, c_void};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

use mlua::ffi::{self, lua_State};
use mlua::{LightUserData, Lua, Result, Table};

use crate::engine::Host;
use crate::shared::{Dictionary, Item};
use crate::web::{Answer, Content, Request};

/// How long a statement of SQLite can run in the Lua that asks, before it goes to a thread.
const SHORT: Duration = Duration::from_micros(500);

thread_local! {
    /// Texts on their way to Lua, so that nothing has to be dropped after `push`.
    static BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// What a function gives to Lua: nothing more than a value of its own, or a text in `BUFFER`.
enum Given {
    Nil,
    Number(f64),
    Boolean(bool),
    Buffer,
    /// Nil, and a problem in `BUFFER`.
    Problem,
}

fn write(text: &[u8]) {
    BUFFER.with_borrow_mut(|b| {
        b.clear();
        b.extend_from_slice(text);
    });
}

/// Run what never raises a Lua error, and turn a panic into a problem.
fn guard(body: impl FnOnce() -> std::result::Result<Given, String>) -> Given {
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(Ok(given)) => given,
        Ok(Err(problem)) => {
            write(problem.as_bytes());
            Given::Problem
        }
        Err(_) => {
            write(b"there is a bug in the server");
            Given::Problem
        }
    }
}

/// Give values to Lua. This can raise an error.
unsafe fn push(state: *mut lua_State, given: Given) -> c_int {
    let buffer = || {
        let (start, length) = BUFFER.with_borrow(|b| (b.as_ptr(), b.len()));
        ffi::lua_pushlstring(state, start.cast(), length);
    };
    match given {
        Given::Nil => ffi::lua_pushnil(state),
        Given::Number(n) => ffi::lua_pushnumber(state, n),
        Given::Boolean(b) => ffi::lua_pushboolean(state, b.into()),
        Given::Buffer => buffer(),
        Given::Problem => {
            ffi::lua_pushnil(state);
            buffer();
            return 2;
        }
    }
    1
}

/// A text on the stack, for as long as it is there. Other values aren't converted.
unsafe fn text<'a>(state: *mut lua_State, at: c_int) -> Option<&'a [u8]> {
    if ffi::lua_type(state, at) != ffi::LUA_TSTRING {
        return None;
    }
    let mut length = 0;
    let start = ffi::lua_tolstring(state, at, &mut length);
    Some(std::slice::from_raw_parts(start.cast(), length))
}

/// The host, which each function has as its upvalue.
unsafe fn host<'a>(state: *mut lua_State) -> &'a Host {
    &*ffi::lua_touserdata(state, ffi::lua_upvalueindex(1)).cast::<Host>()
}

/// `answer(id, status, headers, body)`: the body is a text, nil, or true for a stream.
/// Gives true, or false if a header isn't a text, or nil and a problem.
unsafe extern "C-unwind" fn answer(state: *mut lua_State) -> c_int {
    let given = guard(|| {
        let host = host(state);
        let id = ffi::lua_tonumber(state, 1) as u64;
        let mut answer = Answer::new(ffi::lua_tonumber(state, 2) as u16)?;
        if ffi::lua_type(state, 3) != ffi::LUA_TTABLE {
            return Err("a response needs a table of headers".into());
        }
        ffi::lua_settop(state, 4);
        ffi::lua_pushnil(state);
        while ffi::lua_next(state, 3) != 0 {
            let (Some(name), Some(value)) = (text(state, 5), text(state, 6)) else {
                return Ok(Given::Boolean(false));
            };
            if name == b"Set-Cookie" {
                // Several cookies are several headers.
                for line in value.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
                    answer.add(name, line)?;
                }
            } else {
                answer.add(name, value)?;
            }
            ffi::lua_settop(state, 5);
        }
        let content = match ffi::lua_type(state, 4) {
            ffi::LUA_TNIL => Some(Content::Nothing),
            ffi::LUA_TBOOLEAN => None,
            _ => Some(Content::Whole(text(state, 4).ok_or("the body of a response must be a text")?.to_vec())),
        };
        host.answer(id, answer, content)?;
        Ok(Given::Boolean(true))
    });
    push(state, given)
}

/// `finish(id, whole)`
unsafe extern "C-unwind" fn finish(state: *mut lua_State) -> c_int {
    let given = guard(|| {
        host(state).finish(ffi::lua_tonumber(state, 1) as u64, ffi::lua_toboolean(state, 2) != 0);
        Ok(Given::Nil)
    });
    push(state, given)
}

/// `route(id, number)`: a request has taken the route that `routeNumber` gave this number.
unsafe extern "C-unwind" fn route(state: *mut lua_State) -> c_int {
    let given = guard(|| {
        host(state).take_route(ffi::lua_tonumber(state, 1) as u64, ffi::lua_tonumber(state, 2) as usize);
        Ok(Given::Nil)
    });
    push(state, given)
}

/// `get(dictionary, key)`: the value, or nil and maybe a problem. The dictionary is what its
/// `pointer()` gives. Those live as long as the server.
unsafe extern "C-unwind" fn get(state: *mut lua_State) -> c_int {
    let given = guard(|| {
        let dictionary = ffi::lua_touserdata(state, 1).cast::<Dictionary>().as_ref();
        let (Some(dictionary), Some(key)) = (dictionary, text(state, 2)) else {
            return Err("a key must be a text".into());
        };
        let read = |item: Option<&Item>| match item {
            None => Given::Nil,
            Some(Item::Number(n)) => Given::Number(*n),
            Some(Item::Text(t)) => {
                write(t);
                Given::Buffer
            }
        };
        Ok(dictionary.read(key, read)?)
    });
    push(state, given)
}

const fn escapes() -> [bool; 256] {
    let mut out = [false; 256];
    let special = b"&<>\"'";
    let mut i = 0;
    while i < special.len() {
        out[special[i] as usize] = true;
        i += 1;
    }
    out
}
static ESCAPES: [bool; 256] = escapes();

fn write_escaped(text: &[u8], first: usize) {
    BUFFER.with_borrow_mut(|out| {
        out.clear();
        out.extend_from_slice(&text[..first]);
        for byte in &text[first..] {
            match byte {
                b'&' => out.extend_from_slice(b"&amp;"),
                b'<' => out.extend_from_slice(b"&lt;"),
                b'>' => out.extend_from_slice(b"&gt;"),
                b'"' => out.extend_from_slice(b"&quot;"),
                b'\'' => out.extend_from_slice(b"&#39;"),
                other => out.push(*other),
            }
        }
    });
}

/// `escape(text)`, for HTML. It does the same as `escape` in runtime/luajoon/html.lua.
unsafe extern "C-unwind" fn escape(state: *mut lua_State) -> c_int {
    let Some(text) = text(state, 1) else {
        return push(state, guard(|| Err("only a text can be escaped".into())));
    };
    // Most texts have nothing to replace.
    let Some(first) = text.iter().position(|b| ESCAPES[*b as usize]) else {
        ffi::lua_settop(state, 1);
        return 1;
    };
    let given = guard(|| {
        write_escaped(text, first);
        Ok(Given::Buffer)
    });
    push(state, given)
}

/// SQLite calls this while a statement runs. It stops one that has run for longer than
/// [`SHORT`]. `began` is empty until the first call.
unsafe extern "C" fn too_long(began: *mut c_void) -> c_int {
    let began = &*began.cast::<Cell<Option<Instant>>>();
    match began.get() {
        None => began.set(Some(Instant::now())),
        Some(at) => return (at.elapsed() > SHORT).into(),
    }
    0
}

/// `short()` makes the time for a statement begin anew.
unsafe extern "C-unwind" fn short(state: *mut lua_State) -> c_int {
    host(state).statement.set(None);
    0
}

/// Add these functions to the module `luajoon.host`.
///
/// # Safety
/// `host` must stay where it is for as long as Lua can call the functions.
pub unsafe fn add(lua: &Lua, module: &Table, host: &Host) -> Result<()> {
    let functions: [(&str, mlua::lua_CFunction); 6] =
        [("answer", answer), ("finish", finish), ("route", route), ("get", get), ("escape", escape), ("short", short)];
    let pointer = std::ptr::from_ref(host).cast_mut().cast::<c_void>();
    for (name, function) in functions {
        let closure: mlua::Function = lua.exec_raw(LightUserData(pointer), |state| {
            ffi::lua_pushcclosure(state, function, 1);
        })?;
        module.set(name, closure)?;
    }
    module.set("tooLong", LightUserData(too_long as *mut c_void))?;
    module.set("statement", LightUserData(host.statement.as_ptr().cast()))
}

/// What the program gets for a request.
pub fn request_table(lua: &Lua, r: &Request) -> Result<Table> {
    let address = r.address.to_string();
    // SAFETY: only references are alive in there, so an error skips nothing.
    unsafe {
        lua.exec_raw((), |state| {
            let push = |text: &[u8]| {
                ffi::lua_pushlstring(state, text.as_ptr().cast(), text.len());
            };
            ffi::lua_createtable(state, 0, 9);
            ffi::lua_pushboolean(state, r.https.into());
            ffi::lua_setfield(state, -2, c"https".as_ptr());
            for (name, value) in [
                (c"method", r.method.as_bytes()),
                (c"path", &r.path),
                (c"rawPath", r.raw_path.as_bytes()),
                (c"address", address.as_bytes()),
                (c"body", &r.body),
            ] {
                push(value);
                ffi::lua_setfield(state, -2, name.as_ptr());
            }
            ffi::lua_createtable(state, 0, r.query.len() as c_int);
            for (name, value) in &r.query {
                push(name);
                push(value);
                ffi::lua_rawset(state, -3);
            }
            ffi::lua_setfield(state, -2, c"query".as_ptr());
            ffi::lua_createtable(state, 0, r.headers.len() as c_int);
            for (name, value) in &r.headers {
                push(name.as_bytes());
                push(value);
                ffi::lua_rawset(state, -3);
            }
            ffi::lua_setfield(state, -2, c"headers".as_ptr());
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_html() {
        let escaped = |text: &str| {
            let first = text.bytes().position(|b| ESCAPES[b as usize]);
            write_escaped(text.as_bytes(), first.unwrap_or(text.len()));
            BUFFER.with_borrow(|b| String::from_utf8(b.clone()).expect("text"))
        };
        assert_eq!(escaped("a <b> & \"c\" 'd' é"), "a &lt;b&gt; &amp; &quot;c&quot; &#39;d&#39; é");
        assert_eq!(escaped("plain"), "plain");
        assert_eq!(escaped(""), "");
    }
}
