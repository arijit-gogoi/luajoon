// Written by `luajoon`, around the functions of a crate. src/native/ there explains it.

#![allow(unused, non_snake_case, clippy::all)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// The arguments of a call.
struct Reader<'a>(&'a [u64]);

/// The result of a call.
struct Writer(Vec<u64>);

/// Gives 0 for a result, 1 for an error of the function and 2 for a bug.
type Function = fn(&mut Reader, &mut Writer) -> Result<u32, String>;

/// Larger whole numbers aren't exact in Lua.
const MAX_WHOLE: i128 = (1 << 53) - 1;
/// What a thread keeps for its next call, in words.
const KEPT: usize = 1 << 17;

impl Reader<'_> {
    fn word(&mut self) -> Result<u64, String> {
        let (first, rest) = self.0.split_first().ok_or("is missing")?;
        self.0 = rest;
        Ok(*first)
    }

    fn number(&mut self) -> Result<f64, String> {
        self.word().map(f64::from_bits)
    }

    fn whole<T: TryFrom<i128>>(&mut self) -> Result<T, String> {
        let n = self.number()?;
        let fits = if n.fract() == 0.0 { T::try_from(n as i128).ok() } else { None };
        fits.ok_or_else(|| format!("can't be {n}: Rust takes `{}` there", std::any::type_name::<T>()))
    }

    fn boolean(&mut self) -> Result<bool, String> {
        Ok(self.number()? != 0.0)
    }

    fn count(&mut self) -> Result<usize, String> {
        self.whole()
    }

    fn bytes(&mut self) -> Result<Vec<u8>, String> {
        let length = self.count()?;
        let words = length.div_ceil(8);
        if words > self.0.len() {
            return Err("is cut off".into());
        }
        let (own, rest) = self.0.split_at(words);
        self.0 = rest;
        let mut out = Vec::with_capacity(words * 8);
        for word in own {
            out.extend_from_slice(&word.to_ne_bytes());
        }
        out.truncate(length);
        Ok(out)
    }

    fn text(&mut self) -> Result<String, String> {
        String::from_utf8(self.bytes()?).map_err(|_| "isn't UTF-8, and Rust takes a `String` there".into())
    }

    fn list<T>(&mut self, mut one: impl FnMut(&mut Self) -> Result<T, String>) -> Result<Vec<T>, String> {
        let count = self.count()?;
        // Not more than there can be, whatever it says.
        let mut out = Vec::with_capacity(count.min(self.0.len()));
        for _ in 0..count {
            out.push(one(self)?);
        }
        Ok(out)
    }

    fn map<T, M: FromIterator<(String, T)>>(
        &mut self,
        mut one: impl FnMut(&mut Self) -> Result<T, String>,
    ) -> Result<M, String> {
        let count = self.count()?;
        (0..count).map(|_| Ok((self.text()?, one(self)?))).collect()
    }

    fn optional<T>(&mut self, one: impl FnOnce(&mut Self) -> Result<T, String>) -> Result<Option<T>, String> {
        if self.boolean()? {
            one(self).map(Some)
        } else {
            Ok(None)
        }
    }
}

impl Writer {
    fn number(&mut self, n: f64) {
        self.0.push(n.to_bits());
    }

    fn whole<T: TryInto<i128>>(&mut self, n: T) -> Result<(), String> {
        let exact = n.try_into().ok().filter(|n: &i128| (-MAX_WHOLE..=MAX_WHOLE).contains(n));
        self.number(exact.ok_or("the result is a whole number that is too large for Lua")? as f64);
        Ok(())
    }

    fn boolean(&mut self, b: bool) {
        self.number(f64::from(u8::from(b)));
    }

    fn count(&mut self, n: usize) {
        self.number(n as f64);
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.count(bytes.len());
        self.0.reserve(bytes.len().div_ceil(8));
        for part in bytes.chunks(8) {
            let mut word = [0; 8];
            word[..part.len()].copy_from_slice(part);
            self.0.push(u64::from_ne_bytes(word));
        }
    }

    fn text(&mut self, text: &str) {
        self.bytes(text.as_bytes());
    }
}

fn run(number: u32, input: &[u64], w: &mut Writer) -> u32 {
    let result = match find(number) {
        Some(function) => catch_unwind(AssertUnwindSafe(|| function(&mut Reader(input), w))),
        None => Ok(Err("the Rust code was built for another version of the program".into())),
    };
    let problem = match result {
        Ok(Ok(status)) => return status,
        Ok(Err(problem)) => problem,
        Err(panic) => {
            let text = panic.downcast_ref::<String>().map(String::as_str);
            let text = text.or_else(|| panic.downcast_ref::<&str>().copied()).unwrap_or("no message");
            format!("Rust panicked: {text}")
        }
    };
    w.0.clear();
    w.text(&problem);
    2
}

/// Call a function. The result stays where `output` then points until the same thread
/// calls again.
///
/// # Safety
///
/// `input` must point to `length` words, and the other two must be valid to write to.
#[no_mangle]
pub unsafe extern "C" fn luajoon_call(
    number: u32,
    input: *const u64,
    length: usize,
    output: *mut *const u64,
    written: *mut usize,
) -> u32 {
    thread_local! {
        static RESULT: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    }
    // SAFETY: the caller says so. Without arguments, `input` is still not null.
    let input = unsafe { std::slice::from_raw_parts(input, length) };
    RESULT.with_borrow_mut(|kept| {
        let mut w = Writer(std::mem::take(kept));
        w.0.clear();
        w.0.shrink_to(KEPT);
        let status = run(number, input, &mut w);
        *kept = w.0;
        // SAFETY: as above.
        unsafe {
            *output = kept.as_ptr();
            *written = kept.len();
        }
        status
    })
}
