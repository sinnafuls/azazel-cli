//! The part of the protobuf wire format, Connect's envelope and `google.protobuf.Value` that the
//! Cursor protocol uses.

use std::io::Read;

use serde_json::Value;

/// A frame or message longer than this is taken for garbage rather than buffered.
const MAX_FRAME: usize = 64 * 1024 * 1024;
/// Deeper JSON than this is refused: decoding it would recurse once per level.
const MAX_DEPTH: u32 = 100;

/// Envelope flag of a gzip-compressed frame.
pub(super) const COMPRESSED: u8 = 0x01;
/// Envelope flag of the frame that ends a stream; its payload is JSON.
pub(super) const END_STREAM: u8 = 0x02;

/// What the server sent could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Malformed;

/// A message being written.
#[derive(Default)]
pub(super) struct Writer(Vec<u8>);

impl Writer {
    pub(super) fn new() -> Self {
        Writer::default()
    }

    fn varint(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.0.push(value as u8 | 0x80);
            value >>= 7;
        }
        self.0.push(value as u8);
    }

    fn key(&mut self, field: u32, wire: u8) {
        self.varint(u64::from(field) << 3 | u64::from(wire));
    }

    /// A varint field; left out when zero, as proto3 does.
    pub(super) fn uint(self, field: u32, value: u64) -> Self {
        match value {
            0 => self,
            _ => self.varint_field(field, value),
        }
    }

    /// A varint field written whatever it holds (a member of a `oneof`).
    fn varint_field(mut self, field: u32, value: u64) -> Self {
        self.key(field, 0);
        self.varint(value);
        self
    }

    /// A length-delimited field, written even when empty: an empty message still says which
    /// member of a `oneof` is meant.
    pub(super) fn bytes(mut self, field: u32, value: &[u8]) -> Self {
        self.key(field, 2);
        self.varint(value.len() as u64);
        self.0.extend_from_slice(value);
        self
    }

    pub(super) fn string(self, field: u32, value: &str) -> Self {
        match value {
            "" => self,
            _ => self.bytes(field, value.as_bytes()),
        }
    }

    pub(super) fn message(self, field: u32, value: Writer) -> Self {
        self.bytes(field, &value.0)
    }

    pub(super) fn done(self) -> Vec<u8> {
        self.0
    }
}

#[derive(Debug, Clone, Copy)]
enum Field<'a> {
    Varint(u64),
    Fixed64(u64),
    Bytes(&'a [u8]),
    Fixed32,
}

/// A message that has been read: its fields in the order they came.
pub(super) struct Message<'a>(Vec<(u32, Field<'a>)>);

fn read_varint(buf: &mut &[u8]) -> Result<u64, Malformed> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = buf.split_first().ok_or(Malformed)?;
        *buf = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Ok(value);
        }
    }
    Err(Malformed)
}

fn take<'a>(buf: &mut &'a [u8], len: u64) -> Result<&'a [u8], Malformed> {
    let len = usize::try_from(len).map_err(|_| Malformed)?;
    let (head, rest) = buf.split_at_checked(len).ok_or(Malformed)?;
    *buf = rest;
    Ok(head)
}

impl<'a> Message<'a> {
    pub(super) fn read(mut buf: &'a [u8]) -> Result<Self, Malformed> {
        let mut fields = Vec::new();
        while !buf.is_empty() {
            let key = read_varint(&mut buf)?;
            let number = u32::try_from(key >> 3).map_err(|_| Malformed)?;
            if number == 0 {
                return Err(Malformed);
            }
            let field = match key & 7 {
                0 => Field::Varint(read_varint(&mut buf)?),
                1 => {
                    let bytes = take(&mut buf, 8)?.try_into().map_err(|_| Malformed)?;
                    Field::Fixed64(u64::from_le_bytes(bytes))
                }
                2 => {
                    let len = read_varint(&mut buf)?;
                    Field::Bytes(take(&mut buf, len)?)
                }
                5 => {
                    take(&mut buf, 4)?;
                    Field::Fixed32
                }
                _ => return Err(Malformed),
            };
            fields.push((number, field));
        }
        Ok(Message(fields))
    }

    /// The numbers of the fields present.
    pub(super) fn numbers(&self) -> impl Iterator<Item = u32> + '_ {
        self.0.iter().map(|(number, _)| *number)
    }

    fn last(&self, field: u32) -> Option<Field<'a>> {
        self.0.iter().rev().find(|(n, _)| *n == field).map(|(_, f)| *f)
    }

    pub(super) fn uint(&self, field: u32) -> u64 {
        match self.last(field) {
            Some(Field::Varint(value)) => value,
            _ => 0,
        }
    }

    pub(super) fn bytes(&self, field: u32) -> &'a [u8] {
        match self.last(field) {
            Some(Field::Bytes(value)) => value,
            _ => &[],
        }
    }

    pub(super) fn string(&self, field: u32) -> String {
        String::from_utf8_lossy(self.bytes(field)).into_owned()
    }

    /// Every value of a repeated length-delimited field.
    pub(super) fn repeated(&self, field: u32) -> impl Iterator<Item = &'a [u8]> + '_ {
        self.0.iter().filter_map(move |(n, f)| match f {
            Field::Bytes(value) if *n == field => Some(*value),
            _ => None,
        })
    }

    /// The embedded message `field`, when it is there.
    pub(super) fn message(&self, field: u32) -> Result<Option<Message<'a>>, Malformed> {
        match self.last(field) {
            Some(Field::Bytes(value)) => Message::read(value).map(Some),
            _ => Ok(None),
        }
    }
}

/// `value` as a serialised `google.protobuf.Value`.
pub(super) fn encode_value(value: &Value) -> Vec<u8> {
    value_writer(value).done()
}

fn value_writer(value: &Value) -> Writer {
    let writer = Writer::new();
    match value {
        Value::Null => writer.varint_field(1, 0),
        Value::Number(number) => {
            let mut writer = writer;
            writer.key(2, 1);
            writer
                .0
                .extend_from_slice(&number.as_f64().unwrap_or_default().to_le_bytes());
            writer
        }
        Value::String(text) => writer.bytes(3, text.as_bytes()),
        Value::Bool(flag) => writer.varint_field(4, u64::from(*flag)),
        Value::Object(map) => {
            let entries = map.iter().fold(Writer::new(), |entries, (name, value)| {
                entries.message(1, Writer::new().string(1, name).message(2, value_writer(value)))
            });
            writer.message(5, entries)
        }
        Value::Array(items) => {
            let list = items
                .iter()
                .fold(Writer::new(), |list, item| list.message(1, value_writer(item)));
            writer.message(6, list)
        }
    }
}

/// A serialised `google.protobuf.Value` as JSON.
pub(super) fn decode_value(bytes: &[u8]) -> Result<Value, Malformed> {
    value_at(bytes, 0)
}

fn value_at(bytes: &[u8], depth: u32) -> Result<Value, Malformed> {
    if depth > MAX_DEPTH {
        return Err(Malformed);
    }
    let message = Message::read(bytes)?;
    let Some(&(kind, field)) = message.0.last() else {
        return Err(Malformed);
    };
    Ok(match (kind, field) {
        (1, Field::Varint(_)) => Value::Null,
        (2, Field::Fixed64(bits)) => number(f64::from_bits(bits)),
        (3, Field::Bytes(text)) => Value::String(String::from_utf8(text.to_vec()).map_err(|_| Malformed)?),
        (4, Field::Varint(flag)) => Value::Bool(flag != 0),
        (5, Field::Bytes(object)) => {
            let mut map = serde_json::Map::new();
            for entry in Message::read(object)?.repeated(1) {
                let entry = Message::read(entry)?;
                map.insert(entry.string(1), value_at(entry.bytes(2), depth + 1)?);
            }
            Value::Object(map)
        }
        (6, Field::Bytes(list)) => Value::Array(
            Message::read(list)?
                .repeated(1)
                .map(|item| value_at(item, depth + 1))
                .collect::<Result<_, _>>()?,
        ),
        _ => return Err(Malformed),
    })
}

/// A whole number stays one: tools reject `3.0` where they take an integer.
fn number(value: f64) -> Value {
    const EXACT: f64 = 9_007_199_254_740_992.0;
    if value.fract() == 0.0 && value.abs() <= EXACT {
        return Value::from(value as i64);
    }
    serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
}

/// `payload` in an uncompressed Connect envelope.
pub(super) fn frame(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 5);
    out.push(0);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// Cuts a Connect stream into its frames.
#[derive(Default)]
pub(super) struct Frames(Vec<u8>);

impl Frames {
    pub(super) fn push(&mut self, chunk: &[u8]) {
        self.0.extend_from_slice(chunk);
    }

    /// The next whole frame as its flags and its payload, decompressed.
    pub(super) fn pop(&mut self) -> Result<Option<(u8, Vec<u8>)>, Malformed> {
        let Some(&[flags, a, b, c, d]) = self.0.first_chunk::<5>() else {
            return Ok(None);
        };
        let len = u32::from_be_bytes([a, b, c, d]) as usize;
        if len > MAX_FRAME {
            return Err(Malformed);
        }
        if self.0.len() < 5 + len {
            return Ok(None);
        }
        let mut payload: Vec<u8> = self.0.drain(..5 + len).skip(5).collect();
        if flags & COMPRESSED != 0 {
            let mut plain = Vec::new();
            flate2::read::GzDecoder::new(payload.as_slice())
                .take(MAX_FRAME as u64 + 1)
                .read_to_end(&mut plain)
                .map_err(|_| Malformed)?;
            if plain.len() > MAX_FRAME {
                return Err(Malformed);
            }
            payload = plain;
        }
        Ok(Some((flags, payload)))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_json_value_survives_the_round_trip_with_its_empty_and_zero_members() {
        let value = json!({
            "text": "", "zero": 0, "no": false, "none": null, "half": 0.5, "big": -12,
            "list": [], "object": {}, "nested": [{"a": [true, "x"]}],
        });
        assert_eq!(decode_value(&encode_value(&value)), Ok(value));
    }

    #[test]
    fn frames_are_cut_wherever_the_chunks_break() {
        let mut bytes = frame(b"one");
        bytes.extend(frame(b""));
        let mut frames = Frames::default();
        let mut got = Vec::new();
        for byte in bytes {
            frames.push(&[byte]);
            while let Some((_, payload)) = frames.pop().unwrap() {
                got.push(payload);
            }
        }
        assert_eq!(got, [b"one".to_vec(), Vec::new()]);
    }

    #[test]
    fn a_truncated_message_is_refused() {
        assert!(Message::read(&[0x0a, 0x05, b'a']).is_err());
    }
}
