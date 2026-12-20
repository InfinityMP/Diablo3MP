//! The typed byte buffer, and the replies and pushes built from it.

use std::sync::atomic::{AtomicU64, Ordering};

pub const T_BOOL: u8 = 0x01;
pub const T_U8: u8 = 0x03;
pub const T_I32: u8 = 0x07;
pub const T_U32: u8 = 0x08;
pub const T_I64: u8 = 0x09;
pub const T_U64: u8 = 0x0A;
pub const T_STRING: u8 = 0x10;
pub const T_BLOB: u8 = 0x13;
pub const T_STRUCT: u8 = 0x17;
/// An array of type t is tagged 100 + t.
const T_ARRAY: u8 = 100;

#[derive(Default)]
pub struct Writer(pub Vec<u8>);

impl Writer {
    #[cfg(test)]
    pub fn bool(&mut self, v: bool) -> &mut Self {
        self.0.extend([T_BOOL, v as u8]);
        self
    }
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.0.extend([T_U8, v]);
        self
    }
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.0.push(T_U32);
        self.0.extend(v.to_le_bytes());
        self
    }
    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.0.push(T_U64);
        self.0.extend(v.to_le_bytes());
        self
    }
    pub fn i64(&mut self, v: i64) -> &mut Self {
        self.0.push(T_I64);
        self.0.extend(v.to_le_bytes());
        self
    }
    pub fn string(&mut self, s: &str) -> &mut Self {
        self.0.push(T_STRING);
        self.0.extend(s.bytes().filter(|b| *b != 0));
        self.0.push(0);
        self
    }
    pub fn blob(&mut self, p: &[u8]) -> &mut Self {
        self.0.push(T_BLOB);
        self.u32(p.len() as u32);
        self.0.extend(p);
        self
    }
    /// Values that are already typed.
    pub fn raw(&mut self, p: &[u8]) -> &mut Self {
        self.0.extend(p);
        self
    }
}

/// Reads typed values. None: another type, or the end.
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }
    pub fn peek(&self) -> Option<u8> {
        self.buf.get(self.pos).copied()
    }
    fn fixed<const N: usize>(&mut self, tag: u8) -> Option<[u8; N]> {
        if self.peek()? != tag {
            return None;
        }
        let v = self.buf.get(self.pos + 1..self.pos + 1 + N)?;
        self.pos += 1 + N;
        v.try_into().ok()
    }
    pub fn bool(&mut self) -> Option<bool> {
        self.fixed::<1>(T_BOOL).map(|v| v[0] != 0)
    }
    pub fn u8(&mut self) -> Option<u8> {
        self.fixed::<1>(T_U8).map(|v| v[0])
    }
    pub fn u32(&mut self) -> Option<u32> {
        self.fixed(T_U32).map(u32::from_le_bytes)
    }
    pub fn u64(&mut self) -> Option<u64> {
        self.fixed(T_U64).map(u64::from_le_bytes)
    }
    pub fn i64(&mut self) -> Option<i64> {
        self.fixed(T_I64).map(i64::from_le_bytes)
    }
    pub fn string(&mut self) -> Option<String> {
        if self.peek()? != T_STRING {
            return None;
        }
        let rest = &self.buf[self.pos + 1..];
        let end = rest.iter().position(|b| *b == 0)?;
        self.pos += end + 2;
        Some(String::from_utf8_lossy(&rest[..end]).into_owned())
    }
    pub fn blob(&mut self) -> Option<Vec<u8>> {
        if self.peek()? != T_BLOB {
            return None;
        }
        let start = self.pos;
        self.pos += 1;
        let v = self.u32().and_then(|n| self.buf.get(self.pos..self.pos.checked_add(n as usize)?));
        match v {
            Some(v) => {
                self.pos += v.len();
                Some(v.to_vec())
            }
            None => {
                self.pos = start;
                None
            }
        }
    }
    /// A run of u64s and u64 arrays, up to limit.
    pub fn u64_list(&mut self, limit: usize) -> Vec<u64> {
        let mut out = Vec::new();
        while out.len() < limit {
            match self.peek() {
                Some(T_U64) => match self.u64() {
                    Some(v) => out.push(v),
                    None => break,
                },
                Some(t) if t == T_ARRAY + T_U64 => {
                    self.pos += 1;
                    if self.u32().is_none() {
                        break; // (the byte count)
                    }
                    let Some(n) = self.buf.get(self.pos..self.pos + 4) else { break };
                    let n = u32::from_le_bytes(n.try_into().unwrap()) as usize;
                    self.pos += 4;
                    let take = n.min(limit - out.len());
                    for _ in 0..take {
                        let Some(v) = self.buf.get(self.pos..self.pos + 8) else { return out };
                        out.push(u64::from_le_bytes(v.try_into().unwrap()));
                        self.pos += 8;
                    }
                    if take < n {
                        break;
                    }
                }
                _ => break,
            }
        }
        out
    }
    /// What is left, without the request's closing zero.
    pub fn rest(&mut self) -> Vec<u8> {
        let v = &self.buf[self.pos.min(self.buf.len())..];
        self.pos = self.buf.len();
        v.strip_suffix(&[0]).unwrap_or(v).to_vec()
    }
}

// ---- replies

static TRANSACTION: AtomicU64 = AtomicU64::new(1);

fn envelope(error: u32) -> Writer {
    let mut w = Writer::default();
    w.u64(TRANSACTION.fetch_add(1, Ordering::Relaxed)).u32(error);
    w
}

/// A successful reply with count results, already written one after another in results.
pub fn rows(task: u8, count: u32, results: &Writer) -> Vec<u8> {
    let mut w = envelope(0);
    w.u8(task).u32(count);
    if count > 0 {
        w.u32(count).raw(&results.0);
    }
    w.0
}

pub fn empty(task: u8) -> Vec<u8> {
    rows(task, 0, &Writer::default())
}

/// Fails the task at once (no reply at all would time out and end the whole sign-in).
pub fn fail() -> Vec<u8> {
    envelope(1).0
}

// ---- untyped reading, for matchmaking attributes and logs

/// One value: a number, or the length of a string or blob.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Value {
    pub tag: u8,
    pub n: i64,
}

fn scalar_size(tag: u8) -> Option<usize> {
    Some(match tag {
        T_BOOL | 0x02 | T_U8 => 1,
        0x04..=0x06 => 2,
        T_I32 | T_U32 | 0x0D => 4,
        T_I64 | T_U64 | 0x0E => 8,
        _ => return None,
    })
}

/// Every value of b, or None when it holds a type not known here.
pub fn values(b: &[u8]) -> Option<Vec<Value>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let tag = b[i];
        if let Some(size) = scalar_size(tag) {
            let v = b.get(i + 1..i + 1 + size)?;
            let mut le = [0u8; 8];
            le[..size].copy_from_slice(v);
            let n = u64::from_le_bytes(le);
            out.push(Value { tag, n: if tag == T_I32 { n as u32 as i32 as i64 } else { n as i64 } });
            i += 1 + size;
        } else if tag == T_STRING {
            let end = b[i + 1..].iter().position(|c| *c == 0)?;
            out.push(Value { tag, n: end as i64 });
            i += end + 2;
        } else if tag == T_BLOB || tag == T_STRUCT {
            let mut r = Reader { buf: b, pos: i + 1 };
            let n = r.u32()? as usize;
            b.get(r.pos..r.pos.checked_add(n)?)?;
            out.push(Value { tag, n: n as i64 });
            i = r.pos + n;
        } else if tag == 0 && i == b.len() - 1 {
            break;
        } else {
            return None;
        }
    }
    Some(out)
}

/// For logs: small numbers as they are; ids, strings and blobs never by content.
pub fn describe(b: &[u8]) -> String {
    let Some(v) = values(b) else { return format!("({} bytes, unknown layout)", b.len()) };
    v.iter()
        .map(|v| match v.tag {
            T_STRING => format!("str[{}]", v.n),
            T_BLOB | T_STRUCT => format!("blob[{}]", v.n),
            T_I64 | T_U64 if !(0..=u32::MAX as i64).contains(&v.n) => "id".into(),
            _ => v.n.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut w = Writer::default();
        w.u32(7).u64(9).string("Config.txt").blob(&[1, 2, 3]).u8(4);
        w.0.push(0);
        let mut r = Reader::new(&w.0);
        assert_eq!(r.u32(), Some(7));
        assert_eq!(r.blob(), None);
        assert_eq!(r.u64(), Some(9));
        assert_eq!(r.string().as_deref(), Some("Config.txt"));
        assert_eq!(r.blob(), Some(vec![1, 2, 3]));
        assert_eq!(r.rest(), vec![T_U8, 4]);
    }

    #[test]
    fn hostile_lengths() {
        let b = [T_BLOB, T_U32, 0xff, 0xff, 0xff, 0xff, 1];
        assert_eq!(Reader::new(&b).blob(), None);
        assert_eq!(values(&b), None);
        let arr = [T_ARRAY + T_U64, T_U32, 8, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 1, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(Reader::new(&arr).u64_list(512), vec![1]);
    }
}
