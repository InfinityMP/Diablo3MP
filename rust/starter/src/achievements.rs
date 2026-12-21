// SPDX-License-Identifier: GPL-2.0-or-later
//! The names of Diablo III's achievements, read from one's own game files, for a server's Discord bot. The server's
//! export tells achievements by id only: their text is the game's, so it stays out of this project.
//!
//!   diablo3mp achievements --install <folder>
//!
//! prints a line for each achievement that has a name: id, points, title and description, separated by tabs. The
//! achievements are the console list (d3.achievements_console.pb.bin.achu, D3.AchievementsStaticData.AchievementFile),
//! the text is the English StringList\Achievements.stl, from the newest archive that has them. Achievements without a
//! name are hidden ones the game only counts with.
//!
//! The CPK reading is a port of Diablo III Recomp's tools/textures/d3_cpk_read.py (GPL-2.0); see NOTICE.md.

use std::collections::HashMap;
use std::error::Error;
use std::io::Read;
use std::path::{Path, PathBuf};

const LIST: &str = "d3.achievements_console.pb.bin.achu";
const TEXT: &str = "StringList\\Achievements.stl|enUS";
/// The key of a packet's first 8 bytes, when it is coded (d3_cpk_read.py).
const KEY: [u8; 8] = 0x873A_E8E5_3C11_D761u64.to_le_bytes();

type Result<T> = std::result::Result<T, Box<dyn Error>>;

// ---- CPK archives, version 7 (the Switch's)

/// A file name's hash in an archive's index: FNV-1a of its lower-case name, "?" for what is not ASCII.
fn name_hash(name: &[u8]) -> u64 {
    name.iter().fold(0xCBF2_9CE4_8422_2325, |h, &b| {
        let b = if b < 128 { b.to_ascii_lowercase() } else { b'?' };
        (h ^ b as u64).wrapping_mul(0x100_0000_01B3)
    })
}

/// Fields packed one after another, from each byte's highest bit.
struct Bits<'a> {
    b: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn take(&mut self, n: u32) -> Option<u64> {
        let mut v = 0u64;
        for _ in 0..n {
            let bit = (self.b.get(self.at / 8)? >> (7 - self.at % 8)) & 1;
            v = v.checked_shl(1).unwrap_or(0) | bit as u64;
            self.at += 1;
        }
        Some(v)
    }
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize)
}

struct Archive {
    m: Vec<u8>,
    /// name -> (size, where its data starts)
    entries: HashMap<String, (usize, usize)>,
    compressed: bool,
    first: usize,
    sector: usize,
    /// Where each compressed sector's data starts, in the archive's data.
    starts: Vec<usize>,
}

impl Archive {
    fn open(file: &Path) -> Result<Archive> {
        Archive::read(std::fs::read(file)?).ok_or_else(|| format!("{}: not a version 7 CPK", file.display()).into())
    }

    fn read(m: Vec<u8>) -> Option<Archive> {
        let i = |at: usize| u32_at(&m, at).map(|v| v as usize);
        let (magic, version, size, flags) = (u32_at(&m, 0)?, u32_at(&m, 4)?, i(8)? as u64 | (i(12)? as u64) << 32, i(16)?);
        if magic != 0xA1B2_C3D4 || version != 7 {
            return None;
        }
        let (files, locations, head) = (i(20)?, i(24)?, i(28)?);
        let (size_bits, count_bits, index_bits, location_bits, start_bits, data_bits) = (i(32)?, i(36)?, i(40)?, i(44)?, i(48)?, i(52)?);
        let (unit, sector) = (i(60)?, i(64)?);
        let mut pos = 0x48;
        let record = 64 + size_bits + count_bits + index_bits;
        let mut rows = HashMap::new();
        let mut bits = Bits { b: m.get(pos..)?, at: 0 };
        for _ in 0..files {
            let hash = bits.take(64)?;
            let (size, count, index) = (bits.take(size_bits as u32)?, bits.take(count_bits as u32)?, bits.take(index_bits as u32)?);
            rows.insert(hash, (size as usize, count, index as usize));
        }
        pos += (files * record).div_ceil(8);
        let mut bits = Bits { b: m.get(pos..)?, at: 0 };
        let places: Vec<usize> = (0..locations).map(|_| bits.take(location_bits as u32).map(|v| v as usize)).collect::<Option<_>>()?;
        pos += (locations * location_bits).div_ceil(8);
        let first = if flags & 8 != 0 {
            head
        } else {
            let f = (unit * head) & 0xFFFF_0000;
            if unit > 0 && f % unit != 0 { f + unit } else { f }
        };
        let compressed = flags & 2 != 0;
        let mut starts = Vec::new();
        if compressed {
            let sectors = (sector + m.len()).checked_sub(1 + first)? / sector.max(1);
            let mut bits = Bits { b: m.get(pos..)?, at: 0 };
            starts = (0..sectors).map(|_| bits.take(start_bits as u32).map(|v| v as usize)).collect::<Option<_>>()?;
            pos += (sectors * start_bits).div_ceil(8);
            let d = if data_bits > 0 { data_bits } else { (usize::BITS - sectors.leading_zeros()) as usize };
            pos += (d * (size as usize).div_ceil(sector.max(1))).div_ceil(8);
        }
        let names = pos + 4 * files;
        let mut entries = HashMap::new();
        for n in 0..files {
            let at = names + i(pos + 4 * n)?;
            let end = at + m.get(at..)?.iter().position(|&b| b == 0)?;
            let Some(&(size, count, index)) = rows.get(&name_hash(&m[at..end])) else { continue };
            let start = if count > 0 { places.get(index).copied().unwrap_or(0) } else { 0 };
            entries.insert(m[at..end].iter().map(|&b| b as char).collect(), (size, start));
        }
        Some(Archive { m, entries, compressed, first, sector, starts })
    }

    /// A compressed sector: zlib packets, some with their first bytes coded.
    fn sector(&self, index: usize) -> Vec<u8> {
        let m = &self.m;
        let mut p = self.first + index * self.sector;
        let end = (p + self.sector).min(m.len());
        if index == 0 && m.get(p..p + 6) == Some(&[0; 6]) {
            p += 6;
        }
        let mut out = Vec::new();
        while p + 6 <= end {
            let (Some(lo), Some(hi), Some(z)) = (u16_at(m, p), u16_at(m, p + 2), u16_at(m, p + 4)) else { break };
            if z == 0 {
                break;
            }
            let (size, n) = (z & 0x7FFF, hi << 16 | lo);
            let Some(packed) = m.get(p + 6..p + 6 + size) else { break };
            let mut packed = packed.to_vec();
            if z & 0x8000 != 0 {
                for i in (0..packed.len()).rev() {
                    packed[i] ^= if i < 8 { KEY[i] } else { m[p + 6 + i - 8] };
                }
            }
            let mut plain = Vec::with_capacity(n);
            // (a packet's stream may stop short: what came out is kept, as zlib's decompressobj does)
            let _ = flate2::read::ZlibDecoder::new(&packed[..]).take(n as u64).read_to_end(&mut plain);
            plain.resize(n, 0);
            out.extend(plain);
            p += 6 + size;
        }
        out
    }

    fn file(&self, name: &str) -> Option<Vec<u8>> {
        let &(size, start) = self.entries.get(name)?;
        if !self.compressed {
            return self.m.get(self.first + start..self.first + start + size).map(<[u8]>::to_vec);
        }
        let (mut out, end) = (vec![0; size], start + size);
        let mut s = self.starts.partition_point(|&x| x <= start).saturating_sub(1);
        while s < self.starts.len() && self.starts[s] < end {
            let (data, at) = (self.sector(s), self.starts[s]);
            let (lo, hi) = (at.max(start), (at + data.len()).min(end));
            if lo < hi {
                out[lo - start..hi - start].copy_from_slice(&data[lo - at..hi - at]);
            }
            s += 1;
        }
        Some(out)
    }
}

/// The game's archives, newest first: its update's patches by version, then the base archive with these files.
fn archives(romfs: &Path) -> Vec<PathBuf> {
    let version = |p: &PathBuf| -> Vec<u32> {
        let name = p.file_stem().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
        name.trim_start_matches("patch").split('_').map(|n| n.trim_end_matches(|c: char| c.is_ascii_alphabetic())).filter_map(|n| n.parse().ok()).collect()
    };
    let cpks = |dir: PathBuf| -> Vec<PathBuf> {
        let list = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
        list.filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("cpk"))).collect()
    };
    let mut patches: Vec<PathBuf> = cpks(romfs.join("Update").join("CPKs"));
    patches.retain(|p| p.file_name().is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().starts_with("patch")));
    patches.sort_by(|a, b| (version(b), b).cmp(&(version(a), a)));
    patches.push(romfs.join("CPKs").join("CoreCommon.cpk"));
    patches
}

// ---- the game's files

fn varint(b: &[u8], at: &mut usize) -> Option<u64> {
    let mut v = 0;
    for shift in (0..64).step_by(7) {
        let byte = *b.get(*at)?;
        *at += 1;
        v |= ((byte & 0x7F) as u64) << shift;
        if byte & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

enum Value<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

/// A protocol buffer's fields, in order; None: not one.
fn fields(b: &[u8]) -> Option<Vec<(u64, Value<'_>)>> {
    let (mut at, mut out) = (0, Vec::new());
    while at < b.len() {
        let key = varint(b, &mut at)?;
        let v = match key & 7 {
            0 => Value::Number(varint(b, &mut at)?),
            1 | 5 => {
                let n = if key & 7 == 1 { 8 } else { 4 };
                let v = b.get(at..at + n)?.iter().rev().fold(0, |v, &x| v << 8 | x as u64);
                at += n;
                Value::Number(v)
            }
            2 => {
                let n = usize::try_from(varint(b, &mut at)?).ok()?;
                let v = b.get(at..at.checked_add(n)?)?;
                at += n;
                Value::Bytes(v)
            }
            _ => return None,
        };
        out.push((key >> 3, v));
    }
    Some(out)
}

/// The game's hash of a string's label: h * 33 + each byte.
fn label_hash(label: &str) -> u32 {
    label.bytes().fold(0u32, |h, b| h.wrapping_mul(33).wrapping_add(b as u32))
}

/// A string list (.stl): its texts by their label's hash. After a 16-byte header: where the entries start and their
/// size; each entry is 24 bytes, its text's offset, size and label hash from its 8th byte. Offsets count from byte 16.
fn strings(stl: &[u8]) -> HashMap<u32, String> {
    let mut found = HashMap::new();
    let (Some(start), Some(size)) = (u32_at(stl, 0x28), u32_at(stl, 0x2C)) else { return found };
    for n in 0..size as usize / 24 {
        let e = 0x10 + start as usize + n * 24 + 8;
        let (Some(at), Some(len), Some(hash)) = (u32_at(stl, e), u32_at(stl, e + 4), u32_at(stl, e + 8)) else { break };
        let Some(text) = stl.get(0x10 + at as usize..0x10 + at as usize + len as usize) else { continue };
        found.insert(hash, String::from_utf8_lossy(text).trim_end_matches('\0').to_string());
    }
    found
}

/// For a line of plain text: the game's colour marks ({c:ff00ff00} ... {/c}) out, a controller button's icon
/// ({icon:button1, 2}) as "[button]", and no tabs or line breaks.
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find('{') {
        out += &rest[..i];
        let mark = &rest[i..];
        match mark.find('}') {
            Some(j) if mark.starts_with("{c:") || mark.starts_with("{/c") => rest = &mark[j + 1..],
            Some(j) if mark.starts_with("{icon:") => {
                out += "[button]";
                rest = &mark[j + 1..];
            }
            _ => {
                out.push('{');
                rest = &mark[1..];
            }
        }
    }
    out += rest;
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// (id, points, title, description) of every achievement with a title, by id.
fn named(list: &[u8], text: &HashMap<u32, String>) -> Option<Vec<(u64, u64, String, String)>> {
    let mut found = Vec::new();
    for (n, v) in fields(list)? {
        let (2, Value::Bytes(a)) = (n, v) else { continue };
        let a = fields(a)?;
        let number = |want| a.iter().find_map(|(n, v)| match v {
            Value::Number(x) if *n == want => Some(*x),
            _ => None,
        });
        let mut attributes = HashMap::new();
        for (n, v) in &a {
            let (9, Value::Bytes(b)) = (n, v) else { continue };
            let pair = fields(b)?;
            let get = |want| pair.iter().find_map(|(n, v)| match v {
                Value::Bytes(s) if *n == want => Some(String::from_utf8_lossy(s).into_owned()),
                _ => None,
            });
            attributes.insert(get(1).unwrap_or_default(), get(2).unwrap_or_default());
        }
        let say = |key: &str| {
            let label = attributes.get(key)?.strip_prefix("Achievements:")?;
            text.get(&label_hash(label)).map(|t| plain(t)).filter(|t| !t.is_empty())
        };
        let (Some(id), Some(title)) = (number(1), say(":title:")) else { continue };
        found.push((id, number(5).unwrap_or(0), title, say(":description_earned:").unwrap_or_default()));
    }
    found.sort_by_key(|a| a.0);
    Some(found)
}

pub fn run(install: &Path) -> Result<()> {
    let romfs = install.join("data").join("extracted").join("romfs");
    let (mut list, mut text) = (None, None);
    for file in archives(&romfs).iter().filter(|p| p.exists()) {
        let a = Archive::open(file)?;
        list = list.or_else(|| a.file(LIST));
        text = text.or_else(|| a.file(TEXT));
        if list.is_some() && text.is_some() {
            break;
        }
    }
    let (Some(list), Some(text)) = (list, text) else {
        return Err("The game's achievements are not there: set the game up first (diablo3mp setup).".into());
    };
    let all = named(&list, &strings(&text)).ok_or("The game's list of achievements cannot be read.")?;
    let mut out = String::new();
    for (id, points, title, description) in &all {
        out += &format!("{id}\t{points}\t{title}\t{description}\n");
    }
    print!("{out}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(out: &mut Vec<u8>, mut v: u64) {
        while v > 0x7F {
            out.push(v as u8 | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }

    fn bytes(out: &mut Vec<u8>, n: u64, b: &[u8]) {
        put(out, n << 3 | 2);
        put(out, b.len() as u64);
        out.extend(b);
    }

    #[test]
    fn hashes() {
        // (d3_cpk_read.py's name_hash, and the game's own label hash checked on its files)
        assert_eq!(name_hash(b""), 0xCBF2_9CE4_8422_2325);
        assert_eq!(name_hash(b"A"), name_hash(b"a"));
        assert_eq!(label_hash("ab"), 97 * 33 + 98);
    }

    #[test]
    fn bits_from_the_top() {
        let mut b = Bits { b: &[0b1010_0000, 0xFF], at: 0 };
        assert_eq!((b.take(1), b.take(2), b.take(5), b.take(8), b.take(1)), (Some(1), Some(1), Some(0), Some(0xFF), None));
    }

    #[test]
    fn names_of_achievements() {
        let texts = ["The Hero's Journey", "Reach {c:ffff0000}level 10{/c}\nin\tHardcore."];
        let mut stl = vec![0; 0x10];
        stl.extend([0; 0x18]);
        stl.extend(0x28u32.to_le_bytes());
        stl.extend((24 * 2u32).to_le_bytes());
        stl.extend([0; 8]);
        // (counted from byte 16: the entries at 0x28, 8 bytes on, then 8 bytes, then the texts)
        let data = 0x28 + 8 + 48;
        let mut body = Vec::new();
        for (label, t) in ["Journey_Title", "Journey_Description"].iter().zip(texts) {
            stl.extend([0; 8]);
            stl.extend((data + body.len() as u32).to_le_bytes());
            stl.extend((t.len() as u32 + 1).to_le_bytes());
            stl.extend(label_hash(label).to_le_bytes());
            stl.extend([0; 4]);
            body.extend(t.bytes());
            body.push(0);
        }
        stl.extend([0; 8]);
        stl.extend(body);
        let text = strings(&stl);
        assert_eq!(text.get(&label_hash("Journey_Title")).map(String::as_str), Some("The Hero's Journey"));

        let mut file = Vec::new();
        for (id, title) in [(74_987_243_307_034u64, "Achievements:Journey_Title"), (9, "Achievements:Hidden_Title")] {
            let mut a = Vec::new();
            put(&mut a, 1 << 3);
            put(&mut a, id);
            put(&mut a, 5 << 3);
            put(&mut a, 10);
            for (k, v) in [(":title:", title), (":description_earned:", "Achievements:Journey_Description")] {
                let mut pair = Vec::new();
                bytes(&mut pair, 1, k.as_bytes());
                bytes(&mut pair, 2, v.as_bytes());
                bytes(&mut a, 9, &pair);
            }
            bytes(&mut file, 2, &a);
        }
        let all = named(&file, &text).unwrap();
        assert_eq!(all, [(74_987_243_307_034, 10, "The Hero's Journey".into(), "Reach level 10 in Hardcore.".into())]);
        assert_eq!(plain("a {b} {c:ff}c{/c}"), "a {b} c");
        assert_eq!(plain("pressing {icon:button1, 2} on"), "pressing [button] on");
    }
}
