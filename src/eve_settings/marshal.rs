//! EVE's binary settings format (blue marshal), as used by the
//! `core_char_*.dat` and `core_user_*.dat` files.
//!
//! A file is `~`, a uint32 count of shared objects, one object, then that
//! many uint32 slots. The object is a dict of groups ("ui", "windows",
//! ...), each a dict of key -> (last access time, value).
//!
//! Values are decoded only as far as needed to rebuild the stream:
//! scalars keep their exact bytes, containers are rebuilt. References to
//! shared objects are written out in full, so [`dump`] writes no shared
//! objects (EVE writes such files too, e.g. `core_user__.dat`).
//!
//! Ported from `eve-settings-merge` (Python); [`dump`] must stay byte for
//! byte identical to it.

use std::collections::BTreeSet;
use std::fmt;

const SHARED: u8 = 0x40;
const MARKER: u8 = 0x2D;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

fn err<T>(msg: impl Into<String>) -> Result<T, Error> {
    Err(Error(msg.into()))
}

/// The value of a scalar, for matching keys. Integers of any width
/// compare equal by value, strings of any encoding by text.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Key {
    Int(i128),
    /// An integer too wide for `i128`: its minimal little-endian two's
    /// complement bytes.
    BigInt(Vec<u8>),
    Str(String),
}

impl Key {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Key::Str(s) => Some(s),
            _ => None,
        }
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Key::Int(n) => write!(f, "{n}"),
            Key::BigInt(b) => write!(
                f,
                "0x{}",
                b.iter()
                    .rev()
                    .map(|x| format!("{x:02x}"))
                    .collect::<String>()
            ),
            Key::Str(s) => f.write_str(s),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    /// A scalar: its opcode (without the shared flag) and payload, as
    /// read; `key` is its value as an int or string, if it has one.
    Raw {
        bytes: Vec<u8>,
        key: Option<Key>,
    },
    /// A tuple or list.
    Seq {
        op: u8,
        items: Vec<Node>,
    },
    Dict(Vec<(Node, Node)>),
    /// A 0x17 instance.
    Obj(Box<Node>, Box<Node>),
    /// A 0x22/0x23 extended instance: header, list items, dict pairs.
    ObjEx {
        op: u8,
        hdr: Box<Node>,
        items: Vec<Node>,
        pairs: Vec<(Node, Node)>,
    },
}

impl Node {
    pub fn key(&self) -> Option<&Key> {
        match self {
            Node::Raw { key, .. } => key.as_ref(),
            _ => None,
        }
    }

    pub fn key_str(&self) -> Option<&str> {
        self.key().and_then(Key::as_str)
    }

    /// The opcode of a scalar.
    pub fn op(&self) -> Option<u8> {
        match self {
            Node::Raw { bytes, .. } => bytes.first().copied(),
            _ => None,
        }
    }
}

fn int_key(b: &[u8]) -> Key {
    if b.len() <= 16 {
        let neg = b.last().is_some_and(|x| x & 0x80 != 0);
        let mut buf = [if neg { 0xFF } else { 0 }; 16];
        buf[..b.len()].copy_from_slice(b);
        return Key::Int(i128::from_le_bytes(buf));
    }
    // Strip redundant sign bytes so equal values get equal keys.
    let mut v = b.to_vec();
    while v.len() > 1 {
        let (last, prev) = (v[v.len() - 1], v[v.len() - 2]);
        if (last == 0 && prev & 0x80 == 0) || (last == 0xFF && prev & 0x80 != 0) {
            v.pop();
        } else {
            break;
        }
    }
    if v.len() <= 16 {
        return int_key(&v);
    }
    Key::BigInt(v)
}

fn latin1(b: &[u8]) -> String {
    b.iter().map(|&c| c as char).collect()
}

fn utf16(b: &[u8]) -> Result<String, Error> {
    let units: Vec<u16> = b
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    String::from_utf16(&units).map_err(|_| Error("bad UTF-16 string".into()))
}

struct Reader<'a> {
    d: &'a [u8],
    end: usize,
    slots: Vec<u32>,
    saved: Vec<Option<Node>>,
    count: usize,
    p: usize,
}

impl<'a> Reader<'a> {
    fn new(d: &'a [u8]) -> Result<Self, Error> {
        if d.len() < 5 || d[0] != 0x7E {
            return err("not an EVE settings file");
        }
        let n = u32::from_le_bytes([d[1], d[2], d[3], d[4]]) as usize;
        let end = n
            .checked_mul(4)
            .and_then(|s| d.len().checked_sub(s))
            .filter(|&e| e >= 5)
            .ok_or_else(|| Error("bad shared object count".into()))?;
        let slots = d[end..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect();
        Ok(Reader {
            d,
            end,
            slots,
            saved: vec![None; n],
            count: 0,
            p: 5,
        })
    }

    fn byte(&mut self) -> Result<u8, Error> {
        if self.p >= self.end {
            return err("truncated");
        }
        let b = self.d[self.p];
        self.p += 1;
        Ok(b)
    }

    fn peek(&self) -> Result<u8, Error> {
        if self.p >= self.end {
            return err("truncated");
        }
        Ok(self.d[self.p])
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if n > self.end - self.p {
            return err("truncated");
        }
        let b = &self.d[self.p..self.p + n];
        self.p += n;
        Ok(b)
    }

    fn size(&mut self) -> Result<usize, Error> {
        let n = self.byte()?;
        if n == 0xFF {
            let b = self.take(4)?;
            return Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
        }
        Ok(n as usize)
    }

    /// A size, and its bytes as read.
    fn sized(&mut self) -> Result<(usize, &'a [u8]), Error> {
        let start = self.p;
        let n = self.size()?;
        Ok((n, &self.d[start..self.p]))
    }

    fn top(mut self) -> Result<Node, Error> {
        let node = self.load()?;
        if self.p != self.end {
            return err(format!("{} bytes left over", self.end - self.p));
        }
        if self.count != self.saved.len() {
            return err(format!(
                "{} of {} shared objects read",
                self.count,
                self.saved.len()
            ));
        }
        Ok(node)
    }

    fn load(&mut self) -> Result<Node, Error> {
        let op = self.byte()?;
        if op & 0x80 != 0 {
            return err(format!("unknown opcode {op:#x} at {}", self.p - 1));
        }
        let node = self.node(op & 0x3F)?;
        if op & SHARED != 0 {
            if self.count >= self.saved.len() {
                return err("too many shared objects");
            }
            let slot = self.slots[self.count] as usize;
            if slot == 0 || slot > self.saved.len() {
                return err(format!("bad shared slot {slot}"));
            }
            self.saved[slot - 1] = Some(node.clone());
            self.count += 1;
        }
        Ok(node)
    }

    fn raw(op: u8, payload: &[u8], key: Option<Key>) -> Node {
        let mut bytes = Vec::with_capacity(payload.len() + 1);
        bytes.push(op);
        bytes.extend_from_slice(payload);
        Node::Raw { bytes, key }
    }

    fn raw2(op: u8, size: &[u8], payload: &[u8], key: Option<Key>) -> Node {
        let mut bytes = Vec::with_capacity(size.len() + payload.len() + 1);
        bytes.push(op);
        bytes.extend_from_slice(size);
        bytes.extend_from_slice(payload);
        Node::Raw { bytes, key }
    }

    fn node(&mut self, op: u8) -> Result<Node, Error> {
        let fixed = match op {
            0x01 | 0x07 | 0x08 | 0x09 | 0x0B | 0x0E | 0x1F | 0x20 | 0x28 => Some(0),
            0x06 | 0x0F | 0x11 => Some(1),
            0x05 | 0x29 => Some(2),
            0x04 => Some(4),
            0x03 | 0x0A => Some(8),
            _ => None,
        };
        if let Some(n) = fixed {
            let b = self.take(n)?;
            let key = match op {
                0x03..=0x06 => Some(int_key(b)),
                0x07 => Some(Key::Int(-1)),
                0x08 => Some(Key::Int(0)),
                0x09 => Some(Key::Int(1)),
                0x0E | 0x0F => Some(Key::Str(latin1(b))),
                0x28 | 0x29 => Some(Key::Str(utf16(b)?)),
                _ => None,
            };
            return Ok(Self::raw(op, b, key));
        }
        match op {
            0x02 | 0x10 | 0x13 | 0x2E | 0x2F | 0x2B => {
                let (n, sz) = self.sized()?;
                let b = self.take(n)?;
                let key = match op {
                    0x2F => Some(int_key(b)),
                    0x2E => Some(Key::Str(
                        String::from_utf8(b.to_vec())
                            .map_err(|_| Error("bad UTF-8 string".into()))?,
                    )),
                    0x2B => None,
                    _ => Some(Key::Str(latin1(b))),
                };
                Ok(Self::raw2(op, sz, b, key))
            }
            0x12 => {
                let (n, sz) = self.sized()?;
                let b = self.take(n.checked_mul(2).ok_or_else(|| Error("truncated".into()))?)?;
                let key = Some(Key::Str(utf16(b)?));
                Ok(Self::raw2(op, sz, b, key))
            }
            0x14 | 0x15 => {
                let n = self.size()?;
                let mut items = Vec::with_capacity(n.min(4096));
                for _ in 0..n {
                    items.push(self.load()?);
                }
                Ok(Node::Seq { op, items })
            }
            0x24 | 0x26 => Ok(Node::Seq { op, items: vec![] }),
            0x25 | 0x27 => Ok(Node::Seq {
                op,
                items: vec![self.load()?],
            }),
            0x2C => {
                let a = self.load()?;
                let b = self.load()?;
                Ok(Node::Seq {
                    op,
                    items: vec![a, b],
                })
            }
            0x16 => {
                let n = self.size()?;
                let mut items = Vec::with_capacity(n.min(4096));
                for _ in 0..n {
                    let v = self.load()?; // value first, then key
                    let k = self.load()?;
                    items.push((k, v));
                }
                Ok(Node::Dict(items))
            }
            0x17 => {
                let a = self.load()?;
                let b = self.load()?;
                Ok(Node::Obj(Box::new(a), Box::new(b)))
            }
            0x1B => {
                let i = self.size()?;
                match i.checked_sub(1).and_then(|i| self.saved.get(i)) {
                    Some(Some(node)) => Ok(node.clone()),
                    _ => err(format!("bad shared reference {i} at {}", self.p)),
                }
            }
            0x22 | 0x23 => {
                let hdr = self.load()?;
                let mut items = Vec::new();
                while self.peek()? != MARKER {
                    items.push(self.load()?);
                }
                self.p += 1;
                let mut pairs = Vec::new();
                while self.peek()? != MARKER {
                    let k = self.load()?;
                    let v = self.load()?;
                    pairs.push((k, v));
                }
                self.p += 1;
                Ok(Node::ObjEx {
                    op,
                    hdr: Box::new(hdr),
                    items,
                    pairs,
                })
            }
            _ => err(format!("unsupported opcode {op:#x} at {}", self.p - 1)),
        }
    }
}

/// Decode a settings file.
pub fn load(data: &[u8]) -> Result<Node, Error> {
    Reader::new(data)?.top()
}

pub(super) fn size(n: usize, out: &mut Vec<u8>) {
    if n < 0xFF {
        out.push(n as u8);
    } else {
        out.push(0xFF);
        out.extend_from_slice(&(n as u32).to_le_bytes());
    }
}

fn encode(node: &Node, out: &mut Vec<u8>) {
    match node {
        Node::Raw { bytes, .. } => out.extend_from_slice(bytes),
        Node::Seq { op, items } => {
            out.push(*op);
            if matches!(op, 0x14 | 0x15) {
                size(items.len(), out);
            }
            for x in items {
                encode(x, out);
            }
        }
        Node::Dict(items) => {
            out.push(0x16);
            size(items.len(), out);
            for (k, v) in items {
                encode(v, out);
                encode(k, out);
            }
        }
        Node::Obj(a, b) => {
            out.push(0x17);
            encode(a, out);
            encode(b, out);
        }
        Node::ObjEx {
            op,
            hdr,
            items,
            pairs,
        } => {
            out.push(*op);
            encode(hdr, out);
            for x in items {
                encode(x, out);
            }
            out.push(MARKER);
            for (k, v) in pairs {
                encode(k, out);
                encode(v, out);
            }
            out.push(MARKER);
        }
    }
}

/// Encode a settings file, with no shared objects.
pub fn dump(node: &Node) -> Vec<u8> {
    let mut out = vec![b'~', 0, 0, 0, 0];
    encode(node, &mut out);
    out
}

/// Encode `node` and check that it reads back the same, so a bug here
/// can never reach a settings file. `what` names it in the error.
pub fn dump_checked(node: &Node, what: &str) -> Result<Vec<u8>, Error> {
    let data = dump(node);
    let check =
        load(&data).map_err(|e| Error(format!("re-reading the {what} settings failed: {e}")))?;
    if check != *node {
        return err(format!("the {what} settings do not read back the same"));
    }
    Ok(data)
}

/// A comparable form of a node with dicts unordered (and tuples and lists
/// alike), to tell whether two settings hold the same thing.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Canon {
    Bytes(Vec<u8>),
    Key(Key),
    Seq(Vec<Canon>),
    Dict(BTreeSet<(Canon, Canon)>),
    Obj(Box<Canon>, Box<Canon>),
    ObjEx(u8, Box<Canon>, Vec<Canon>, Vec<(Canon, Canon)>),
}

pub fn canon(node: &Node) -> Canon {
    match node {
        Node::Raw { bytes, key } => match key {
            Some(k) => Canon::Key(k.clone()),
            None => Canon::Bytes(bytes.clone()),
        },
        Node::Seq { items, .. } => Canon::Seq(items.iter().map(canon).collect()),
        Node::Dict(items) => Canon::Dict(items.iter().map(|(k, v)| (canon(k), canon(v))).collect()),
        Node::Obj(a, b) => Canon::Obj(Box::new(canon(a)), Box::new(canon(b))),
        Node::ObjEx {
            op,
            hdr,
            items,
            pairs,
        } => Canon::ObjEx(
            *op,
            Box::new(canon(hdr)),
            items.iter().map(canon).collect(),
            pairs.iter().map(|(k, v)| (canon(k), canon(v))).collect(),
        ),
    }
}

#[cfg(test)]
pub(super) mod test_util {
    //! Builders for synthetic settings, so tests never need real files.
    use super::*;

    pub fn s(text: &str) -> Node {
        // 0x13: a latin-1 string with a size.
        let mut bytes = vec![0x13];
        size(text.len(), &mut bytes);
        bytes.extend(text.bytes());
        Node::Raw {
            bytes,
            key: Some(Key::Str(text.into())),
        }
    }

    pub fn u(text: &str) -> Node {
        // 0x2E: a UTF-8 string.
        let mut bytes = vec![0x2E];
        size(text.len(), &mut bytes);
        bytes.extend(text.bytes());
        Node::Raw {
            bytes,
            key: Some(Key::Str(text.into())),
        }
    }

    pub fn i(n: i32) -> Node {
        let mut bytes = vec![0x04];
        bytes.extend(n.to_le_bytes());
        Node::Raw {
            bytes,
            key: Some(Key::Int(n.into())),
        }
    }

    pub fn dict(items: Vec<(Node, Node)>) -> Node {
        Node::Dict(items)
    }

    /// A setting: (FILETIME, value).
    pub fn setting(v: Node) -> Node {
        let mut bytes = vec![0x03];
        bytes.extend(133_000_000_000_000_000i64.to_le_bytes());
        let time = Node::Raw {
            bytes,
            key: Some(Key::Int(133_000_000_000_000_000)),
        };
        Node::Seq {
            op: 0x2C,
            items: vec![time, v],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_util::*;
    use super::*;

    #[test]
    fn round_trips_a_synthetic_file() {
        let root = dict(vec![(
            s("ui"),
            dict(vec![
                (s("slotOrder"), setting(dict(vec![(i(42), i(7))]))),
                (u("name"), setting(u("Ships ✓"))),
            ]),
        )]);
        let data = dump(&root);
        assert_eq!(load(&data).unwrap(), root);
        assert_eq!(dump_checked(&root, "test").unwrap(), data);
    }

    #[test]
    fn expands_shared_objects() {
        // A list holding one shared string twice: the first occurrence
        // carries the shared flag (slot 1), the second is a reference.
        let mut d = vec![b'~', 1, 0, 0, 0];
        d.extend([0x15, 2]); // list of 2
        d.extend([0x13 | SHARED, 2, b'h', b'i']);
        d.extend([0x1B, 1]);
        d.extend(1u32.to_le_bytes());
        let node = load(&d).unwrap();
        let hi = s("hi");
        assert_eq!(
            node,
            Node::Seq {
                op: 0x15,
                items: vec![hi.clone(), hi]
            }
        );
        // Written back without shared objects.
        let out = dump(&node);
        assert_eq!(&out[..5], b"~\0\0\0\0");
        assert_eq!(load(&out).unwrap(), node);
    }

    #[test]
    fn keeps_scalar_bytes_exactly() {
        // A string whose size uses the long form although it is short:
        // re-emitted as read.
        let mut d = vec![b'~', 0, 0, 0, 0, 0x13, 0xFF];
        d.extend(2u32.to_le_bytes());
        d.extend(b"ok");
        let node = load(&d).unwrap();
        assert_eq!(dump(&node), d);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(load(b"").is_err());
        assert!(load(b"x\0\0\0\0\x01").is_err());
        assert!(load(b"~\0\0\0\0").is_err()); // no object
        assert!(load(b"~\0\0\0\0\x01\x01").is_err()); // left over
        assert!(load(b"~\x05\0\0\0\x01").is_err()); // bad count
        assert!(load(b"~\0\0\0\0\x1B\x01").is_err()); // dangling reference
        assert!(load(b"~\0\0\0\0\x99").is_err()); // unknown opcode
    }

    #[test]
    fn int_keys_compare_by_value() {
        assert_eq!(int_key(&[5]), Key::Int(5));
        assert_eq!(int_key(&[5, 0, 0, 0]), Key::Int(5));
        assert_eq!(int_key(&[0xFF, 0xFF]), Key::Int(-1));
        let mut wide = vec![5];
        wide.extend([0; 20]);
        assert_eq!(int_key(&wide), Key::Int(5));
    }

    #[test]
    fn canon_ignores_dict_order() {
        let a = dict(vec![(s("a"), i(1)), (s("b"), i(2))]);
        let b = dict(vec![(s("b"), i(2)), (s("a"), i(1))]);
        assert_ne!(a, b);
        assert_eq!(canon(&a), canon(&b));
        assert_ne!(canon(&a), canon(&dict(vec![(s("a"), i(1))])));
    }
}
