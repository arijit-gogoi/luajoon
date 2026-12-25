//! Values that can go from one Lua to another.

use mlua::{IntoLua, Lua, Result, Value};

/// Deeper tables are an error, and so are those that contain themselves.
const MAX_DEPTH: usize = 20;

pub enum Plain {
    Nil,
    Boolean(bool),
    Number(f64),
    Text(Vec<u8>),
    Table(Vec<(Plain, Plain)>),
}

impl Plain {
    pub fn read(value: &Value) -> Result<Plain> {
        Plain::read_at(value, 0)
    }

    fn read_at(value: &Value, depth: usize) -> Result<Plain> {
        Ok(match value {
            Value::Nil => Plain::Nil,
            Value::Boolean(b) => Plain::Boolean(*b),
            Value::Integer(n) => Plain::Number(*n as f64),
            Value::Number(n) => Plain::Number(*n),
            Value::String(s) => Plain::Text(s.as_bytes().to_vec()),
            Value::Table(t) if depth < MAX_DEPTH => {
                let mut all = Vec::new();
                for pair in t.pairs::<Value, Value>() {
                    let (k, v) = pair?;
                    all.push((Plain::read_at(&k, depth + 1)?, Plain::read_at(&v, depth + 1)?));
                }
                Plain::Table(all)
            }
            Value::Table(_) => return Err(mlua::Error::runtime("a table is too deep for another thread")),
            other => return Err(mlua::Error::runtime(format!("a {} can't go to another thread", other.type_name()))),
        })
    }
}

impl IntoLua for Plain {
    fn into_lua(self, lua: &Lua) -> Result<Value> {
        Ok(match self {
            Plain::Nil => Value::Nil,
            Plain::Boolean(b) => Value::Boolean(b),
            Plain::Number(n) => Value::Number(n),
            Plain::Text(s) => Value::String(lua.create_string(s)?),
            Plain::Table(all) => {
                let t = lua.create_table()?;
                for (k, v) in all {
                    t.raw_set(k, v)?;
                }
                Value::Table(t)
            }
        })
    }
}
