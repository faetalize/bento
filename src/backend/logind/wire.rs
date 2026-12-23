//! The D-Bus wire format: values, signatures and messages.
//!
//! This covers what bento's logind session needs: building method calls, and reading any message
//! the bus sends, file descriptors included. bento writes little-endian and reads both byte
//! orders, since the bus relays messages in their sender's order.

use std::collections::VecDeque;
use std::fmt;
use std::os::fd::OwnedFd;

/// The largest message the D-Bus specification allows.
const MAX_MESSAGE_LEN: usize = 1 << 27;
/// How deeply containers may nest, per the specification.
const MAX_DEPTH: u32 = 64;

/// A D-Bus value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Byte(u8),
    Bool(bool),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    Double(f64),
    Str(String),
    ObjectPath(String),
    Signature(String),
    /// An index into the message's file descriptors.
    Fd(u32),
    /// The element signature and the elements; the signature keeps empty arrays typed.
    Array(String, Vec<Value>),
    Struct(Vec<Value>),
    DictEntry(Box<Value>, Box<Value>),
    Variant(Box<Value>),
}

impl Value {
    /// The value's type signature.
    pub fn signature(&self) -> String {
        match self {
            Value::Byte(_) => "y".to_owned(),
            Value::Bool(_) => "b".to_owned(),
            Value::I16(_) => "n".to_owned(),
            Value::U16(_) => "q".to_owned(),
            Value::I32(_) => "i".to_owned(),
            Value::U32(_) => "u".to_owned(),
            Value::I64(_) => "x".to_owned(),
            Value::U64(_) => "t".to_owned(),
            Value::Double(_) => "d".to_owned(),
            Value::Str(_) => "s".to_owned(),
            Value::ObjectPath(_) => "o".to_owned(),
            Value::Signature(_) => "g".to_owned(),
            Value::Fd(_) => "h".to_owned(),
            Value::Array(element, _) => format!("a{element}"),
            Value::Struct(fields) => {
                let inner: String = fields.iter().map(Value::signature).collect();
                format!("({inner})")
            }
            Value::DictEntry(key, value) => format!("{{{}{}}}", key.signature(), value.signature()),
            Value::Variant(_) => "v".to_owned(),
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) | Value::ObjectPath(s) | Value::Signature(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_u32(&self) -> Option<u32> {
        match self {
            Value::U32(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_fd_index(&self) -> Option<usize> {
        match self {
            Value::Fd(index) => Some(*index as usize),
            _ => None,
        }
    }

    /// The value inside a variant.
    pub fn as_variant(&self) -> Option<&Value> {
        match self {
            Value::Variant(inner) => Some(inner),
            _ => None,
        }
    }

    pub fn as_struct(&self) -> Option<&[Value]> {
        match self {
            Value::Struct(fields) => Some(fields),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(_, items) => Some(items),
            _ => None,
        }
    }
}

/// A message that doesn't follow the D-Bus wire format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireError(pub String);

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "malformed D-Bus message: {}", self.0)
    }
}

impl std::error::Error for WireError {}

fn malformed<T>(what: impl Into<String>) -> Result<T, WireError> {
    Err(WireError(what.into()))
}

/// Length in bytes of the first complete type in `sig`.
fn first_type_len(sig: &[u8], depth: u32) -> Result<usize, WireError> {
    if depth > MAX_DEPTH {
        return malformed("signature nests too deeply");
    }
    match sig.first() {
        None => malformed("signature ends inside a type"),
        Some(b'a') => Ok(1 + first_type_len(&sig[1..], depth + 1)?),
        Some(b'(') => {
            let mut len = 1;
            loop {
                match sig.get(len) {
                    Some(b')') if len == 1 => return malformed("empty struct in signature"),
                    Some(b')') => return Ok(len + 1),
                    Some(_) => len += first_type_len(&sig[len..], depth + 1)?,
                    None => return malformed("unclosed struct in signature"),
                }
            }
        }
        Some(b'{') => {
            let key = first_type_len(&sig[1..], depth + 1)?;
            if key != 1 || matches!(sig[1], b'v') {
                return malformed("dict entry key isn't a basic type");
            }
            let value = first_type_len(&sig[2..], depth + 1)?;
            match sig.get(2 + value) {
                Some(b'}') => Ok(3 + value),
                _ => malformed("dict entry doesn't have exactly a key and a value"),
            }
        }
        Some(c) if b"ybnqiuxtdsoghv".contains(c) => Ok(1),
        Some(c) => malformed(format!("unknown type code {:?}", *c as char)),
    }
}

/// Splits the first complete type off a signature.
pub fn split_first_type(sig: &str) -> Result<(&str, &str), WireError> {
    let len = first_type_len(sig.as_bytes(), 0)?;
    Ok(sig.split_at(len))
}

/// How a value of the given (complete) type is aligned.
fn alignment(sig: &str) -> usize {
    match sig.as_bytes().first() {
        Some(b'n' | b'q') => 2,
        Some(b'b' | b'i' | b'u' | b's' | b'o' | b'a' | b'h') => 4,
        Some(b'x' | b't' | b'd' | b'(' | b'{') => 8,
        _ => 1,
    }
}

/// Writes values in little-endian. Offsets count from the start of the buffer, which must sit on
/// an 8-byte boundary of the message, as the header and the body both do.
#[derive(Default)]
struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn pad(&mut self, align: usize) {
        while !self.buf.len().is_multiple_of(align) {
            self.buf.push(0);
        }
    }

    fn u32(&mut self, v: u32) {
        self.pad(4);
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn signature(&mut self, sig: &str) {
        self.buf.push(sig.len() as u8);
        self.buf.extend_from_slice(sig.as_bytes());
        self.buf.push(0);
    }

    fn value(&mut self, value: &Value) {
        match value {
            Value::Byte(v) => self.buf.push(*v),
            Value::Bool(v) => self.u32(u32::from(*v)),
            Value::I16(v) => {
                self.pad(2);
                self.buf.extend_from_slice(&v.to_le_bytes());
            }
            Value::U16(v) => {
                self.pad(2);
                self.buf.extend_from_slice(&v.to_le_bytes());
            }
            Value::I32(v) => {
                self.pad(4);
                self.buf.extend_from_slice(&v.to_le_bytes());
            }
            Value::U32(v) | Value::Fd(v) => self.u32(*v),
            Value::I64(v) => {
                self.pad(8);
                self.buf.extend_from_slice(&v.to_le_bytes());
            }
            Value::U64(v) => {
                self.pad(8);
                self.buf.extend_from_slice(&v.to_le_bytes());
            }
            Value::Double(v) => {
                self.pad(8);
                self.buf.extend_from_slice(&v.to_le_bytes());
            }
            Value::Str(s) | Value::ObjectPath(s) => {
                self.u32(s.len() as u32);
                self.buf.extend_from_slice(s.as_bytes());
                self.buf.push(0);
            }
            Value::Signature(s) => self.signature(s),
            Value::Array(element, items) => {
                self.u32(0);
                let len_at = self.buf.len() - 4;
                // The length doesn't count the padding up to the first element.
                self.pad(alignment(element));
                let start = self.buf.len();
                for item in items {
                    self.value(item);
                }
                let len = (self.buf.len() - start) as u32;
                self.buf[len_at..len_at + 4].copy_from_slice(&len.to_le_bytes());
            }
            Value::Struct(fields) => {
                self.pad(8);
                for field in fields {
                    self.value(field);
                }
            }
            Value::DictEntry(key, value) => {
                self.pad(8);
                self.value(key);
                self.value(value);
            }
            Value::Variant(inner) => {
                self.signature(&inner.signature());
                self.value(inner);
            }
        }
    }
}

/// Reads values in the byte order the message says.
struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    big_endian: bool,
}

impl<'a> Reader<'a> {
    fn align(&mut self, align: usize) -> Result<(), WireError> {
        let aligned = self.pos.div_ceil(align) * align;
        if aligned > self.buf.len() {
            return malformed("padding runs past the end");
        }
        self.pos = aligned;
        Ok(())
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], WireError> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|end| *end <= self.buf.len());
        let Some(end) = end else {
            return malformed("value runs past the end");
        };
        let bytes = &self.buf[self.pos..end];
        self.pos = end;
        Ok(bytes)
    }

    fn fixed<const N: usize>(&mut self) -> Result<[u8; N], WireError> {
        self.align(N)?;
        Ok(self.take(N)?.try_into().unwrap())
    }

    fn u16(&mut self) -> Result<u16, WireError> {
        let b = self.fixed()?;
        Ok(if self.big_endian {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        })
    }

    fn u32(&mut self) -> Result<u32, WireError> {
        let b = self.fixed()?;
        Ok(if self.big_endian {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        })
    }

    fn u64(&mut self) -> Result<u64, WireError> {
        let b = self.fixed()?;
        Ok(if self.big_endian {
            u64::from_be_bytes(b)
        } else {
            u64::from_le_bytes(b)
        })
    }

    fn string(&mut self, len: usize) -> Result<String, WireError> {
        let bytes = self.take(len)?;
        if self.take(1)? != [0] {
            return malformed("string isn't nul-terminated");
        }
        String::from_utf8(bytes.to_vec()).or_else(|_| malformed("string isn't UTF-8"))
    }

    fn signature(&mut self) -> Result<String, WireError> {
        let len = self.take(1)?[0] as usize;
        self.string(len)
    }

    /// Reads one value of the complete type `sig`.
    fn value(&mut self, sig: &str, depth: u32) -> Result<Value, WireError> {
        if depth > MAX_DEPTH {
            return malformed("value nests too deeply");
        }
        Ok(match sig.as_bytes()[0] {
            b'y' => Value::Byte(self.take(1)?[0]),
            b'b' => match self.u32()? {
                0 => Value::Bool(false),
                1 => Value::Bool(true),
                _ => return malformed("boolean isn't 0 or 1"),
            },
            b'n' => Value::I16(self.u16()? as i16),
            b'q' => Value::U16(self.u16()?),
            b'i' => Value::I32(self.u32()? as i32),
            b'u' => Value::U32(self.u32()?),
            b'x' => Value::I64(self.u64()? as i64),
            b't' => Value::U64(self.u64()?),
            b'd' => Value::Double(f64::from_bits(self.u64()?)),
            b's' => {
                let len = self.u32()? as usize;
                Value::Str(self.string(len)?)
            }
            b'o' => {
                let len = self.u32()? as usize;
                Value::ObjectPath(self.string(len)?)
            }
            b'g' => Value::Signature(self.signature()?),
            b'h' => Value::Fd(self.u32()?),
            b'a' => {
                let element = &sig[1..];
                let len = self.u32()? as usize;
                if len > MAX_MESSAGE_LEN {
                    return malformed("array is longer than a message can be");
                }
                self.align(alignment(element))?;
                let end = self.pos + len;
                if end > self.buf.len() {
                    return malformed("array runs past the end");
                }
                let mut items = Vec::new();
                while self.pos < end {
                    items.push(self.value(element, depth + 1)?);
                }
                if self.pos != end {
                    return malformed("array elements overrun its length");
                }
                Value::Array(element.to_owned(), items)
            }
            b'(' => {
                self.align(8)?;
                let mut rest = &sig[1..sig.len() - 1];
                let mut fields = Vec::new();
                while !rest.is_empty() {
                    let (field, tail) = split_first_type(rest)?;
                    fields.push(self.value(field, depth + 1)?);
                    rest = tail;
                }
                Value::Struct(fields)
            }
            b'{' => {
                self.align(8)?;
                let (key, rest) = split_first_type(&sig[1..sig.len() - 1])?;
                let (value, _) = split_first_type(rest)?;
                let key = self.value(key, depth + 1)?;
                let value = self.value(value, depth + 1)?;
                Value::DictEntry(Box::new(key), Box::new(value))
            }
            b'v' => {
                let inner = self.signature()?;
                let (ty, rest) = split_first_type(&inner)?;
                if !rest.is_empty() {
                    return malformed("variant holds more than one type");
                }
                Value::Variant(Box::new(self.value(ty, depth + 1)?))
            }
            c => return malformed(format!("unknown type code {:?}", c as char)),
        })
    }

    /// Reads values for each complete type in `sig`, in order.
    fn values(&mut self, mut sig: &str) -> Result<Vec<Value>, WireError> {
        let mut values = Vec::new();
        while !sig.is_empty() {
            let (ty, rest) = split_first_type(sig)?;
            values.push(self.value(ty, 0)?);
            sig = rest;
        }
        Ok(values)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageKind {
    MethodCall = 1,
    MethodReturn = 2,
    Error = 3,
    Signal = 4,
}

/// The sender doesn't want a reply.
pub const NO_REPLY_EXPECTED: u8 = 0x1;

const FIELD_PATH: u8 = 1;
const FIELD_INTERFACE: u8 = 2;
const FIELD_MEMBER: u8 = 3;
const FIELD_ERROR_NAME: u8 = 4;
const FIELD_REPLY_SERIAL: u8 = 5;
const FIELD_DESTINATION: u8 = 6;
const FIELD_SENDER: u8 = 7;
const FIELD_SIGNATURE: u8 = 8;
const FIELD_UNIX_FDS: u8 = 9;

/// A D-Bus message, with the file descriptors that came with it.
#[derive(Debug)]
pub struct Message {
    pub kind: MessageKind,
    pub flags: u8,
    /// Set by the connection when sending.
    pub serial: u32,
    pub path: Option<String>,
    pub interface: Option<String>,
    pub member: Option<String>,
    pub error_name: Option<String>,
    pub reply_serial: Option<u32>,
    pub destination: Option<String>,
    pub sender: Option<String>,
    pub body: Vec<Value>,
    /// [`Value::Fd`]s in the body index into this.
    pub fds: Vec<OwnedFd>,
}

impl Message {
    pub fn method_call(
        destination: &str,
        path: &str,
        interface: &str,
        member: &str,
        body: Vec<Value>,
    ) -> Self {
        Self {
            kind: MessageKind::MethodCall,
            flags: 0,
            serial: 0,
            path: Some(path.to_owned()),
            interface: Some(interface.to_owned()),
            member: Some(member.to_owned()),
            error_name: None,
            reply_serial: None,
            destination: Some(destination.to_owned()),
            sender: None,
            body,
            fds: Vec::new(),
        }
    }

    /// The reply to the method call `call`.
    pub fn method_return(call: &Message, body: Vec<Value>) -> Self {
        Self {
            kind: MessageKind::MethodReturn,
            flags: NO_REPLY_EXPECTED,
            serial: 0,
            path: None,
            interface: None,
            member: None,
            error_name: None,
            reply_serial: Some(call.serial),
            destination: call.sender.clone(),
            sender: None,
            body,
            fds: Vec::new(),
        }
    }

    pub fn signal(path: &str, interface: &str, member: &str, body: Vec<Value>) -> Self {
        Self {
            kind: MessageKind::Signal,
            flags: NO_REPLY_EXPECTED,
            serial: 0,
            path: Some(path.to_owned()),
            interface: Some(interface.to_owned()),
            member: Some(member.to_owned()),
            error_name: None,
            reply_serial: None,
            destination: None,
            sender: None,
            body,
            fds: Vec::new(),
        }
    }

    pub fn is_signal(&self, interface: &str, member: &str) -> bool {
        self.kind == MessageKind::Signal
            && self.interface.as_deref() == Some(interface)
            && self.member.as_deref() == Some(member)
    }

    /// The file descriptor that the body value at `index` refers to.
    pub fn into_fd(mut self, index: usize) -> Option<OwnedFd> {
        let fd_index = self.body.get(index)?.as_fd_index()?;
        (fd_index < self.fds.len()).then(|| self.fds.swap_remove(fd_index))
    }

    /// The message in wire format. Its file descriptors are sent alongside, not in here.
    pub fn encode(&self) -> Vec<u8> {
        let mut body = Writer::default();
        for value in &self.body {
            body.value(value);
        }
        let signature: String = self.body.iter().map(Value::signature).collect();

        let field = |code, value| Value::Struct(vec![Value::Byte(code), Value::Variant(value)]);
        let mut fields = Vec::new();
        let strings = [
            (FIELD_PATH, &self.path, true),
            (FIELD_INTERFACE, &self.interface, false),
            (FIELD_MEMBER, &self.member, false),
            (FIELD_ERROR_NAME, &self.error_name, false),
            (FIELD_DESTINATION, &self.destination, false),
            (FIELD_SENDER, &self.sender, false),
        ];
        for (code, value, is_path) in strings {
            if let Some(value) = value {
                let value = if is_path {
                    Value::ObjectPath(value.clone())
                } else {
                    Value::Str(value.clone())
                };
                fields.push(field(code, Box::new(value)));
            }
        }
        if let Some(serial) = self.reply_serial {
            fields.push(field(FIELD_REPLY_SERIAL, Box::new(Value::U32(serial))));
        }
        if !signature.is_empty() {
            fields.push(field(
                FIELD_SIGNATURE,
                Box::new(Value::Signature(signature)),
            ));
        }
        if !self.fds.is_empty() {
            let count = Value::U32(self.fds.len() as u32);
            fields.push(field(FIELD_UNIX_FDS, Box::new(count)));
        }

        let mut out = Writer::default();
        out.buf
            .extend_from_slice(&[b'l', self.kind as u8, self.flags, 1]);
        out.u32(body.buf.len() as u32);
        out.u32(self.serial);
        out.value(&Value::Array("(yv)".to_owned(), fields));
        out.pad(8);
        out.buf.extend_from_slice(&body.buf);
        out.buf
    }

    /// Length of the message at the start of `buf`, once enough of it has arrived to tell.
    pub fn len_in(buf: &[u8]) -> Result<Option<usize>, WireError> {
        if buf.len() < 16 {
            return Ok(None);
        }
        let big_endian = match buf[0] {
            b'l' => false,
            b'B' => true,
            _ => return malformed("unknown byte order"),
        };
        let mut reader = Reader {
            buf: &buf[..16],
            pos: 4,
            big_endian,
        };
        let body_len = reader.u32()? as usize;
        reader.pos = 12;
        let fields_len = reader.u32()? as usize;
        let len = (16 + fields_len).div_ceil(8) * 8 + body_len;
        if len > MAX_MESSAGE_LEN {
            return malformed("message is longer than the specification allows");
        }
        Ok(Some(len))
    }

    /// Reads one whole message, taking the file descriptors it says it carries from `fds`.
    pub fn decode(buf: &[u8], fds: &mut VecDeque<OwnedFd>) -> Result<Self, WireError> {
        let Some(len) = Self::len_in(buf)? else {
            return malformed("message is cut short");
        };
        if buf.len() != len {
            return malformed("message length doesn't match its header");
        }
        let mut reader = Reader {
            buf,
            pos: 4,
            big_endian: buf[0] == b'B',
        };
        let body_len = reader.u32()? as usize;
        let serial = reader.u32()?;
        let fields = reader.value("a(yv)", 0)?;
        reader.align(8)?;
        let body_start = reader.pos;

        let mut message = Self {
            kind: MessageKind::Signal,
            flags: buf[2],
            serial,
            path: None,
            interface: None,
            member: None,
            error_name: None,
            reply_serial: None,
            destination: None,
            sender: None,
            body: Vec::new(),
            fds: Vec::new(),
        };
        let mut signature = String::new();
        let mut fd_count = 0;
        for field in fields.as_array().unwrap_or_default() {
            let [Value::Byte(code), Value::Variant(value)] = field.as_struct().unwrap_or_default()
            else {
                return malformed("header field isn't a code and a variant");
            };
            let text = value.as_str().map(str::to_owned);
            match *code {
                FIELD_PATH => message.path = text,
                FIELD_INTERFACE => message.interface = text,
                FIELD_MEMBER => message.member = text,
                FIELD_ERROR_NAME => message.error_name = text,
                FIELD_REPLY_SERIAL => message.reply_serial = value.as_u32(),
                FIELD_DESTINATION => message.destination = text,
                FIELD_SENDER => message.sender = text,
                FIELD_SIGNATURE => signature = text.unwrap_or_default(),
                FIELD_UNIX_FDS => fd_count = value.as_u32().unwrap_or(0) as usize,
                // The specification says to ignore fields we don't know.
                _ => (),
            }
        }

        // Take the descriptors before reading the body, so that a body bento can't read doesn't
        // leave them to be handed to the next message.
        if fds.len() < fd_count {
            return malformed("message carries fewer file descriptors than it says");
        }
        message.fds = fds.drain(..fd_count).collect();

        message.kind = match buf[1] {
            1 => MessageKind::MethodCall,
            2 => MessageKind::MethodReturn,
            3 => MessageKind::Error,
            4 => MessageKind::Signal,
            kind => return malformed(format!("unknown message type {kind}")),
        };
        if buf[3] != 1 {
            return malformed(format!("unknown protocol version {}", buf[3]));
        }

        let mut body = Reader {
            buf: &buf[body_start..body_start + body_len],
            pos: 0,
            big_endian: reader.big_endian,
        };
        message.body = body.values(&signature)?;
        if body.pos != body_len {
            return malformed("body is longer than its signature");
        }
        Ok(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rich_body() -> Vec<Value> {
        vec![
            Value::Str("hello".to_owned()),
            Value::Bool(true),
            Value::Byte(7),
            Value::U64(u64::MAX - 1),
            Value::I16(-2),
            Value::Double(1.5),
            Value::Array(
                "{sv}".to_owned(),
                vec![
                    Value::DictEntry(
                        Box::new(Value::Str("Active".to_owned())),
                        Box::new(Value::Variant(Box::new(Value::Bool(false)))),
                    ),
                    Value::DictEntry(
                        Box::new(Value::Str("Seat".to_owned())),
                        Box::new(Value::Variant(Box::new(Value::Struct(vec![
                            Value::Str("seat0".to_owned()),
                            Value::ObjectPath("/org/freedesktop/login1/seat/seat0".to_owned()),
                        ])))),
                    ),
                ],
            ),
            Value::Array("s".to_owned(), vec![]),
            Value::Array("t".to_owned(), vec![]),
            Value::Fd(0),
        ]
    }

    #[test]
    fn split_types() {
        assert_eq!(split_first_type("a{sv}as").unwrap(), ("a{sv}", "as"));
        assert_eq!(split_first_type("(so)b").unwrap(), ("(so)", "b"));
        assert_eq!(split_first_type("a(yv)").unwrap(), ("a(yv)", ""));
        assert!(split_first_type("(").is_err());
        assert!(split_first_type("()").is_err());
        assert!(split_first_type("{vs}").is_err());
        assert!(split_first_type("a").is_err());
        assert!(split_first_type("z").is_err());
    }

    #[test]
    fn signature_of_values() {
        let sig: String = rich_body().iter().map(Value::signature).collect();
        assert_eq!(sig, "sbytnda{sv}asath");
    }

    #[test]
    fn round_trip() {
        let mut message = Message::method_call(
            "org.freedesktop.login1",
            "/org/freedesktop/login1/session/_31",
            "org.freedesktop.login1.Session",
            "TakeDevice",
            rich_body(),
        );
        message.serial = 42;
        message
            .fds
            .push(std::fs::File::open("/dev/null").unwrap().into());
        let bytes = message.encode();
        let body_len = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        assert_eq!(
            (bytes.len() - body_len) % 8,
            0,
            "the body starts on an 8-byte boundary"
        );
        assert_eq!(Message::len_in(&bytes).unwrap(), Some(bytes.len()));
        assert_eq!(Message::len_in(&bytes[..15]).unwrap(), None);

        let mut fds = VecDeque::from(std::mem::take(&mut message.fds));
        let decoded = Message::decode(&bytes, &mut fds).unwrap();
        assert!(fds.is_empty());
        assert_eq!(decoded.fds.len(), 1);
        assert_eq!(decoded.kind, MessageKind::MethodCall);
        assert_eq!(decoded.serial, 42);
        assert_eq!(decoded.path, message.path);
        assert_eq!(decoded.interface, message.interface);
        assert_eq!(decoded.member, message.member);
        assert_eq!(decoded.destination, message.destination);
        assert_eq!(decoded.body, rich_body());
    }

    #[test]
    fn missing_fds_are_an_error() {
        let mut message = Message::method_call("a.b", "/", "a.b", "C", vec![Value::Fd(0)]);
        message
            .fds
            .push(std::fs::File::open("/dev/null").unwrap().into());
        let bytes = message.encode();
        assert!(Message::decode(&bytes, &mut VecDeque::new()).is_err());
    }

    /// Checks bento's encoder against zbus, which is written independently of it.
    #[cfg(feature = "dbus")]
    #[test]
    fn matches_zbus() {
        let body = (
            "seat0",
            true,
            7u8,
            u64::MAX - 1,
            std::collections::HashMap::from([("Active", zbus::zvariant::Value::from(false))]),
        );
        let zbus_message = zbus::Message::method_call("/org/freedesktop/login1", "TakeDevice")
            .unwrap()
            .destination("org.freedesktop.login1")
            .unwrap()
            .interface("org.freedesktop.login1.Session")
            .unwrap()
            .build(&body)
            .unwrap();
        let bytes = zbus_message.data().to_vec();

        let decoded = Message::decode(&bytes, &mut VecDeque::new()).unwrap();
        assert_eq!(decoded.path.as_deref(), Some("/org/freedesktop/login1"));
        assert_eq!(decoded.member.as_deref(), Some("TakeDevice"));
        assert_eq!(
            decoded.body,
            vec![
                Value::Str("seat0".to_owned()),
                Value::Bool(true),
                Value::Byte(7),
                Value::U64(u64::MAX - 1),
                Value::Array(
                    "{sv}".to_owned(),
                    vec![Value::DictEntry(
                        Box::new(Value::Str("Active".to_owned())),
                        Box::new(Value::Variant(Box::new(Value::Bool(false)))),
                    )]
                ),
            ]
        );

        // zbus orders header fields its own way, so compare the bodies, which must match byte
        // for byte.
        let mut ours = Message::method_call("a.b", "/", "a.b", "C", decoded.body.clone());
        ours.serial = 1;
        let ours = ours.encode();
        let our_body = &ours[ours.len() - zbus_message.body().len()..];
        assert_eq!(our_body, &**zbus_message.body().data());
    }
}
