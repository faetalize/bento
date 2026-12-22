//! The Wayland wire format: writing down an app's requests from libwayland's parsed arguments, and
//! reading the few answers the replay waits for.

use std::ffi::CStr;
use std::fmt;

use super::libwayland::{wl_argument, Lib};

/// One argument's type in a message signature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Type {
    Int,
    Uint,
    Fixed,
    Str,
    Object,
    NewId,
    Array,
    Fd,
}

/// The argument types of a signature like `"2u?os"`: version digits and nullability marks
/// aside, one per argument.
pub fn types(signature: &str) -> impl Iterator<Item = Type> + '_ {
    signature.chars().filter_map(|c| match c {
        'i' => Some(Type::Int),
        'u' => Some(Type::Uint),
        'f' => Some(Type::Fixed),
        's' => Some(Type::Str),
        'o' => Some(Type::Object),
        'n' => Some(Type::NewId),
        'a' => Some(Type::Array),
        'h' => Some(Type::Fd),
        _ => None,
    })
}

#[derive(Debug)]
pub struct WireError(pub String);

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A request, written down.
pub struct Encoded {
    /// The whole message, header included.
    pub bytes: Vec<u8>,
    /// The descriptors it carries, in order. They're libwayland's: copy them to keep them.
    pub fds: Vec<i32>,
    /// The ids of the objects it names.
    pub objects: Vec<u32>,
    /// The ids it creates, with the index of their argument.
    pub new_ids: Vec<(u32, usize)>,
}

fn push_u32(bytes: &mut Vec<u8>, v: u32) {
    bytes.extend_from_slice(&v.to_ne_bytes());
}

fn push_padded(bytes: &mut Vec<u8>, data: &[u8]) {
    bytes.extend_from_slice(data);
    while !bytes.len().is_multiple_of(4) {
        bytes.push(0);
    }
}

/// Writes a request down from the arguments libwayland parsed out of it.
///
/// # Safety
///
/// `args` must be the arguments libwayland parsed for a message with `signature`, still valid.
pub unsafe fn encode(
    lib: &Lib,
    object: u32,
    opcode: u16,
    signature: &str,
    args: &[wl_argument],
) -> Result<Encoded, WireError> {
    let mut bytes = Vec::with_capacity(64);
    push_u32(&mut bytes, object);
    push_u32(&mut bytes, 0);
    let mut encoded = Encoded {
        bytes: Vec::new(),
        fds: Vec::new(),
        objects: Vec::new(),
        new_ids: Vec::new(),
    };

    for (index, ty) in types(signature).enumerate() {
        let Some(arg) = args.get(index) else {
            return Err(WireError(format!(
                "{signature} has more arguments than were given"
            )));
        };
        // SAFETY: the signature says which field of each argument is set.
        unsafe {
            match ty {
                Type::Int | Type::Fixed => push_u32(&mut bytes, arg.i as u32),
                Type::Uint => push_u32(&mut bytes, arg.u),
                Type::NewId => {
                    push_u32(&mut bytes, arg.n);
                    encoded.new_ids.push((arg.n, index));
                }
                Type::Object => {
                    let id = if arg.o.is_null() {
                        0
                    } else {
                        (lib.resource_get_id)(arg.o)
                    };
                    push_u32(&mut bytes, id);
                    encoded.objects.push(id);
                }
                Type::Str => {
                    if arg.s.is_null() {
                        push_u32(&mut bytes, 0);
                    } else {
                        let s = CStr::from_ptr(arg.s).to_bytes_with_nul();
                        push_u32(&mut bytes, s.len() as u32);
                        push_padded(&mut bytes, s);
                    }
                }
                Type::Array => {
                    if arg.a.is_null() {
                        push_u32(&mut bytes, 0);
                    } else {
                        let a = &*arg.a;
                        let data = if a.size == 0 {
                            &[][..]
                        } else {
                            std::slice::from_raw_parts(a.data.cast::<u8>(), a.size)
                        };
                        push_u32(&mut bytes, a.size as u32);
                        push_padded(&mut bytes, data);
                    }
                }
                Type::Fd => encoded.fds.push(arg.h),
            }
        }
    }

    let size = bytes.len();
    if size > 4096 {
        return Err(WireError(format!("a {size}-byte message is too long")));
    }
    bytes[4..8].copy_from_slice(&(((size as u32) << 16) | u32::from(opcode)).to_ne_bytes());
    encoded.bytes = bytes;
    Ok(encoded)
}

/// A message's header: the object, the opcode and the whole message's size.
#[derive(Clone, Copy, Debug)]
pub struct Header {
    pub object: u32,
    pub opcode: u16,
    pub size: usize,
}

impl Header {
    pub fn read(bytes: &[u8]) -> Option<Self> {
        let object = u32::from_ne_bytes(bytes.get(0..4)?.try_into().ok()?);
        let word = u32::from_ne_bytes(bytes.get(4..8)?.try_into().ok()?);
        Some(Self {
            object,
            opcode: (word & 0xffff) as u16,
            size: (word >> 16) as usize,
        })
    }
}

/// A parsed argument.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Arg {
    Int(i32),
    Uint(u32),
    Str(Option<String>),
    Object(u32),
    NewId(u32),
    Array(Vec<u8>),
    Fd,
}

impl Arg {
    pub fn uint(&self) -> Option<u32> {
        match self {
            Arg::Uint(v) | Arg::Object(v) | Arg::NewId(v) => Some(*v),
            Arg::Int(v) => Some(*v as u32),
            _ => None,
        }
    }

    pub fn str(&self) -> Option<&str> {
        match self {
            Arg::Str(Some(s)) => Some(s),
            _ => None,
        }
    }
}

/// Reads the arguments of a whole message, header included, by its signature.
pub fn parse(signature: &str, message: &[u8]) -> Option<Vec<Arg>> {
    let mut pos = 8;
    let word = |pos: &mut usize| -> Option<u32> {
        let v = u32::from_ne_bytes(message.get(*pos..*pos + 4)?.try_into().ok()?);
        *pos += 4;
        Some(v)
    };
    let mut args = Vec::new();
    for ty in types(signature) {
        args.push(match ty {
            Type::Int | Type::Fixed => Arg::Int(word(&mut pos)? as i32),
            Type::Uint => Arg::Uint(word(&mut pos)?),
            Type::Object => Arg::Object(word(&mut pos)?),
            Type::NewId => Arg::NewId(word(&mut pos)?),
            Type::Fd => Arg::Fd,
            Type::Str => {
                let len = word(&mut pos)? as usize;
                if len == 0 {
                    Arg::Str(None)
                } else {
                    let bytes = message.get(pos..pos + len - 1)?;
                    pos += len.div_ceil(4) * 4;
                    Arg::Str(Some(String::from_utf8_lossy(bytes).into_owned()))
                }
            }
            Type::Array => {
                let len = word(&mut pos)? as usize;
                let bytes = message.get(pos..pos + len)?.to_vec();
                pos += len.div_ceil(4) * 4;
                Arg::Array(bytes)
            }
        });
    }
    Some(args)
}

/// Builds a message to send as the app would.
pub fn message(object: u32, opcode: u16, args: &[Arg]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(32);
    push_u32(&mut bytes, object);
    push_u32(&mut bytes, 0);
    for arg in args {
        match arg {
            Arg::Int(v) => push_u32(&mut bytes, *v as u32),
            Arg::Uint(v) | Arg::Object(v) | Arg::NewId(v) => push_u32(&mut bytes, *v),
            Arg::Str(None) => push_u32(&mut bytes, 0),
            Arg::Str(Some(s)) => {
                push_u32(&mut bytes, s.len() as u32 + 1);
                let mut data = s.as_bytes().to_vec();
                data.push(0);
                push_padded(&mut bytes, &data);
            }
            Arg::Array(data) => {
                push_u32(&mut bytes, data.len() as u32);
                push_padded(&mut bytes, data);
            }
            Arg::Fd => (),
        }
    }
    let size = bytes.len() as u32;
    bytes[4..8].copy_from_slice(&((size << 16) | u32::from(opcode)).to_ne_bytes());
    bytes
}

/// Replaces the first argument of a whole message, a 32-bit one like a global's name.
pub fn set_first_word(message: &mut [u8], value: u32) {
    message[8..12].copy_from_slice(&value.to_ne_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures() {
        let all: Vec<_> = types("2?usun").collect();
        assert_eq!(all, [Type::Uint, Type::Str, Type::Uint, Type::NewId]);
    }

    #[test]
    fn messages_round_trip() {
        let args = [
            Arg::Uint(7),
            Arg::Str(Some("wl_compositor".to_owned())),
            Arg::Uint(6),
            Arg::NewId(3),
            Arg::Array(vec![1, 2, 3]),
            Arg::Str(None),
        ];
        let bytes = message(2, 0, &args);
        let header = Header::read(&bytes).unwrap();
        assert_eq!(
            (header.object, header.opcode, header.size),
            (2, 0, bytes.len())
        );
        assert_eq!(parse("usunas", &bytes).unwrap(), args);

        let mut bytes = bytes;
        set_first_word(&mut bytes, 9);
        assert_eq!(parse("usunas", &bytes).unwrap()[0], Arg::Uint(9));
    }
}
