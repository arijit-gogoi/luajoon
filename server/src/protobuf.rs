//! Writes the messages of OpenTelemetry's protocol (OTLP) in the format of Protocol Buffers. The numbers of
//! the fields are those of https://github.com/open-telemetry/opentelemetry-proto. A list is just the same
//! field again, so whoever has several messages can put them after each other.

/// A value of an attribute.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(String),
    Yes(bool),
    Whole(i64),
    Number(f64),
}

impl Value {
    /// Lua doesn't tell `2` from `2.0`.
    pub fn number(n: f64) -> Value {
        if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
            Value::Whole(n as i64)
        } else {
            Value::Number(n)
        }
    }
}

impl From<&str> for Value {
    fn from(text: &str) -> Value {
        Value::Text(text.to_string())
    }
}

/// How the bytes after a field's number are to be read.
const VARINT: u32 = 0;
const EIGHT_BYTES: u32 = 1;
const LENGTH: u32 = 2;
const FOUR_BYTES: u32 = 5;

/// A message while it's written. What has the value that a reader assumes anyway may be left out, and is.
#[derive(Default)]
pub struct Message(Vec<u8>);

impl Message {
    pub fn done(self) -> Vec<u8> {
        self.0
    }

    fn varint(&mut self, mut n: u64) {
        while n >= 0x80 {
            self.0.push(n as u8 | 0x80);
            n >>= 7;
        }
        self.0.push(n as u8);
    }

    fn head(&mut self, field: u32, way: u32) {
        self.varint(u64::from(field << 3 | way));
    }

    pub fn uint(&mut self, field: u32, n: u64) {
        if n != 0 {
            self.head(field, VARINT);
            self.varint(n);
        }
    }

    pub fn fixed64(&mut self, field: u32, n: u64) {
        self.head(field, EIGHT_BYTES);
        self.0.extend(n.to_le_bytes());
    }

    pub fn fixed32(&mut self, field: u32, n: u32) {
        self.head(field, FOUR_BYTES);
        self.0.extend(n.to_le_bytes());
    }

    pub fn double(&mut self, field: u32, n: f64) {
        self.fixed64(field, n.to_bits());
    }

    /// Numbers of eight bytes each, in one piece.
    pub fn packed(&mut self, field: u32, all: impl Iterator<Item = u64>) {
        let bytes: Vec<u8> = all.flat_map(u64::to_le_bytes).collect();
        self.bytes(field, &bytes);
    }

    /// Text, bytes, or a message inside this one.
    pub fn bytes(&mut self, field: u32, bytes: &[u8]) {
        self.head(field, LENGTH);
        self.varint(bytes.len() as u64);
        self.0.extend_from_slice(bytes);
    }

    pub fn text(&mut self, field: u32, text: &str) {
        if !text.is_empty() {
            self.bytes(field, text.as_bytes());
        }
    }

    pub fn message(&mut self, field: u32, write: impl FnOnce(&mut Message)) {
        let mut inner = Message::default();
        write(&mut inner);
        self.bytes(field, &inner.0);
    }

    /// An `AnyValue`.
    pub fn value(&mut self, field: u32, value: &Value) {
        self.message(field, |m| match value {
            Value::Text(text) => m.bytes(1, text.as_bytes()),
            // These are written also when they are 0, or the value would be none at all.
            Value::Yes(yes) => {
                m.head(2, VARINT);
                m.varint((*yes).into());
            }
            Value::Whole(n) => {
                m.head(3, VARINT);
                m.varint(*n as u64);
            }
            Value::Number(n) => m.double(4, *n),
        });
    }

    /// A `KeyValue`.
    pub fn attribute(&mut self, field: u32, name: &str, value: &Value) {
        self.message(field, |m| {
            m.text(1, name);
            m.value(2, value);
        });
    }
}

/// The first field with this number that has a text or a message.
pub fn find(mut message: &[u8], wanted: u32) -> Option<&[u8]> {
    fn varint(from: &mut &[u8]) -> Option<u64> {
        let mut n = 0;
        for shift in (0..64).step_by(7) {
            let (byte, rest) = from.split_first()?;
            *from = rest;
            n |= u64::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return Some(n);
            }
        }
        None
    }
    while !message.is_empty() {
        let head = varint(&mut message)?;
        let length = match (head & 7) as u32 {
            VARINT => {
                varint(&mut message)?;
                0
            }
            EIGHT_BYTES => 8,
            FOUR_BYTES => 4,
            LENGTH => usize::try_from(varint(&mut message)?).ok()?,
            _ => return None,
        };
        let (value, rest) = message.split_at_checked(length)?;
        if head >> 3 == u64::from(wanted) && (head & 7) as u32 == LENGTH {
            return Some(value);
        }
        message = rest;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_messages() {
        let mut m = Message::default();
        m.uint(1, 300);
        m.uint(2, 0);
        m.text(3, "hi");
        m.fixed32(16, 1);
        m.attribute(4, "n", &Value::number(-1.0));
        let wanted: &[u8] = &[
            0x08, 0xAC, 0x02, 0x1A, 2, b'h', b'i', 0x85, 0x01, 1, 0, 0, 0, 0x22, 16, 0x0A, 1, b'n', 0x12, 11, 0x18,
            0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x01,
        ];
        let made = m.done();
        assert_eq!(made, wanted);
        assert_eq!(find(&made, 3), Some(&b"hi"[..]));
        assert_eq!(find(&made, 5), None);
        assert_eq!(find(&made[..5], 3), None);
    }

    #[test]
    fn tells_whole_numbers() {
        assert_eq!(Value::number(2.0), Value::Whole(2));
        assert_eq!(Value::number(2.5), Value::Number(2.5));
        assert_eq!(Value::number(1e300), Value::Number(1e300));
    }
}
