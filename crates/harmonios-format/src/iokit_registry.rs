//! IOKit `OSSerializeBinary` / `OSSerialize` XML codec, Apple flattened
//! DeviceTree (`IM4P` / raw) parser, and `registry.bin` builder & loader.
//!
//! Shared between:
//! - `tools/converter` (firmware preparation: `DeviceTree.*.im4p` -> `registry.bin` + `identity`)
//! - `harmonios-runtime` (`IOKit` MIG / Mach kernel subsystem serving `backboardd`,
//!   `SpringBoard`, `mobileactivationd`, `usermanagerd`, `keybagd`, `powerd`, and apps).

use std::fmt::Write as _;

pub const PLANE_IO_SERVICE: u64 = 1;
pub const PLANE_IO_DEVICE_TREE: u64 = 2;

const MAX_IOKIT_DEPTH: usize = 64;

const S_DICT: u32 = 0x0100_0000;
const S_ARRAY: u32 = 0x0200_0000;
const S_SET: u32 = 0x0300_0000;
const S_NUMBER: u32 = 0x0400_0000;
const S_SYMBOL: u32 = 0x0800_0000;
const S_STRING: u32 = 0x0900_0000;
const S_DATA: u32 = 0x0A00_0000;
const S_BOOL: u32 = 0x0B00_0000;
const S_REF: u32 = 0x0C00_0000;
const S_END: u32 = 0x8000_0000;

/// Ordered IOKit `OSObject` tree value compatible with `OSSerializeBinary` and `OSSerialize` XML.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OsValue {
    Dict(Vec<(String, OsValue)>),
    Array(Vec<OsValue>),
    Set(Vec<OsValue>),
    Number { bits: u32, raw: u64 },
    String(String),
    Data(Vec<u8>),
    Bool(bool),
}

impl OsValue {
    pub fn num64(v: u64) -> Self {
        Self::Number { bits: 64, raw: v }
    }

    pub fn num32(v: u32) -> Self {
        Self::Number {
            bits: 32,
            raw: v as u64,
        }
    }

    pub fn str(s: impl Into<String>) -> Self {
        Self::String(s.into())
    }

    pub fn data(b: impl Into<Vec<u8>>) -> Self {
        Self::Data(b.into())
    }

    pub fn dict(entries: Vec<(&str, OsValue)>) -> Self {
        Self::Dict(
            entries
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        )
    }

    pub fn is_float(&self) -> bool {
        matches!(self, Self::Number { bits: 31 | 63, .. })
    }

    pub fn real(&self) -> Option<f64> {
        match *self {
            Self::Number { bits: 63, raw } => Some(f64::from_bits(raw)),
            Self::Number { bits: 31, raw } => Some(f32::from_bits(raw as u32) as f64),
            Self::Number { raw, .. } => Some((raw as i64) as f64),
            _ => None,
        }
    }

    pub fn integer(&self) -> Option<u64> {
        match *self {
            Self::Number { bits: 31 | 63, .. } => {
                let d = self.real()?;
                if d > -9.2e18 && d < 9.2e18 {
                    Some((d as i64) as u64)
                } else {
                    Some(u64::MAX)
                }
            }
            Self::Number { raw, .. } => Some(raw),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Data(b) => Some(b.as_slice()),
            Self::String(s) => Some(s.as_bytes()),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match *self {
            Self::Bool(b) => Some(b),
            _ => None,
        }
    }

    pub fn as_dict(&self) -> Option<&[(String, OsValue)]> {
        match self {
            Self::Dict(d) => Some(d.as_slice()),
            _ => None,
        }
    }

    pub fn as_dict_mut(&mut self) -> Option<&mut Vec<(String, OsValue)>> {
        match self {
            Self::Dict(d) => Some(d),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[OsValue]> {
        match self {
            Self::Array(a) | Self::Set(a) => Some(a.as_slice()),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&OsValue> {
        let entries = self.as_dict()?;
        entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// Semantic equality used by IOKit property matching (`OSString` matches NUL-trimmed `OSData`).
    pub fn os_equal(&self, other: &OsValue) -> bool {
        match (self, other) {
            (Self::Number { .. }, Self::Number { .. }) => {
                if self.is_float() || other.is_float() {
                    self.real() == other.real()
                } else {
                    self.integer() == other.integer()
                }
            }
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::String(a), Self::String(b)) => a == b,
            (Self::Data(a), Self::Data(b)) => a == b,
            (Self::String(s), Self::Data(d)) | (Self::Data(d), Self::String(s)) => {
                let mut trimmed = d.as_slice();
                while trimmed.last() == Some(&0) {
                    trimmed = &trimmed[..trimmed.len() - 1];
                }
                trimmed == s.as_bytes()
            }
            (Self::Array(a), Self::Array(b)) | (Self::Set(a), Self::Set(b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.os_equal(y))
            }
            (Self::Dict(a), Self::Dict(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(k, v)| other.get(k).is_some_and(|ov| v.os_equal(ov)))
            }
            _ => false,
        }
    }
}

pub fn dict_get<'a>(dict: &'a [(String, OsValue)], key: &str) -> Option<&'a OsValue> {
    dict.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

pub fn dict_set(dict: &mut Vec<(String, OsValue)>, key: impl Into<String>, val: OsValue) {
    let key = key.into();
    if let Some(slot) = dict.iter_mut().find(|(k, _)| *k == key) {
        slot.1 = val;
    } else {
        dict.push((key, val));
    }
}

pub fn dict_del(dict: &mut Vec<(String, OsValue)>, key: &str) {
    if let Some(idx) = dict.iter().position(|(k, _)| k == key) {
        dict.remove(idx);
    }
}

// ---- OSSerializeBinary codec ----

pub fn serialize_os_binary(root: &OsValue) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    out.extend_from_slice(&[0xd3, 0, 0, 0]);
    ser_binary_value(&mut out, root, true);
    out
}

fn push_word(out: &mut Vec<u8>, w: u32) {
    out.extend_from_slice(&w.to_le_bytes());
}

fn push_padded_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(bytes);
    while (out.len() & 3) != 0 {
        out.push(0);
    }
}

fn ser_binary_value(out: &mut Vec<u8>, val: &OsValue, last: bool) {
    let e = if last { S_END } else { 0 };
    match val {
        OsValue::Dict(items) => {
            push_word(out, S_DICT | e | (items.len() as u32));
            for (i, (k, v)) in items.iter().enumerate() {
                let kb_len = k.len() + 1;
                push_word(out, S_SYMBOL | (kb_len as u32));
                out.extend_from_slice(k.as_bytes());
                out.push(0);
                while (out.len() & 3) != 0 {
                    out.push(0);
                }
                ser_binary_value(out, v, i + 1 == items.len());
            }
        }
        OsValue::Array(items) => {
            push_word(out, S_ARRAY | e | (items.len() as u32));
            for (i, item) in items.iter().enumerate() {
                ser_binary_value(out, item, i + 1 == items.len());
            }
        }
        OsValue::Set(items) => {
            push_word(out, S_SET | e | (items.len() as u32));
            for (i, item) in items.iter().enumerate() {
                ser_binary_value(out, item, i + 1 == items.len());
            }
        }
        OsValue::Number { bits, raw } => {
            push_word(out, S_NUMBER | e | (*bits & 0x00ff_ffff));
            out.extend_from_slice(&raw.to_le_bytes());
        }
        OsValue::String(s) => {
            push_word(out, S_STRING | e | (s.len() as u32));
            push_padded_bytes(out, s.as_bytes());
        }
        OsValue::Data(b) => {
            push_word(out, S_DATA | e | (b.len() as u32));
            push_padded_bytes(out, b);
        }
        OsValue::Bool(b) => {
            push_word(out, S_BOOL | e | u32::from(*b));
        }
    }
}

pub fn parse_os_binary(bytes: &[u8]) -> Result<OsValue, String> {
    if bytes.len() < 4 || (bytes[0] != 0xd3 && bytes[0] != 0xd4) {
        return Err("invalid OSSerializeBinary magic".into());
    }
    let mut parser = BinParser {
        bytes,
        pos: 4,
        objs: Vec::new(),
    };
    let (val, _) = parser.parse_one(0)?;
    Ok(val)
}

struct BinParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    objs: Vec<Option<OsValue>>,
}

impl<'a> BinParser<'a> {
    fn next_word(&mut self) -> Result<u32, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("truncated OSSerializeBinary word".into());
        }
        let w = u32::from_le_bytes(self.bytes[self.pos..self.pos + 4].try_into().unwrap());
        self.pos += 4;
        Ok(w)
    }

    fn parse_one(&mut self, depth: usize) -> Result<(OsValue, bool), String> {
        if depth >= MAX_IOKIT_DEPTH {
            return Err("OSSerializeBinary recursion limit exceeded".into());
        }
        let key = self.next_word()?;
        let kind = key & 0x7f00_0000;
        let len = (key & 0x00ff_ffff) as usize;
        let end = (key & S_END) != 0;
        let padded = (len + 3) & !3;

        if kind == S_REF {
            let Some(Some(referenced)) = self.objs.get(len) else {
                return Err(format!("invalid OSSerializeBinary object reference {len}"));
            };
            return Ok((referenced.clone(), end));
        }

        let my_index = self.objs.len();
        self.objs.push(None);

        let val = match kind {
            S_DICT => {
                let mut entries = Vec::with_capacity(len.min(256));
                let mut e = len == 0;
                while !e {
                    let (k_val, _) = self.parse_one(depth + 1)?;
                    let (v_val, is_end) = self.parse_one(depth + 1)?;
                    e = is_end;
                    let mut ks = match k_val {
                        OsValue::String(s) => s,
                        OsValue::Data(b) => String::from_utf8_lossy(&b).into_owned(),
                        _ => return Err("non-string dictionary key in OSSerializeBinary".into()),
                    };
                    while ks.ends_with('\0') {
                        ks.pop();
                    }
                    entries.push((ks, v_val));
                }
                OsValue::Dict(entries)
            }
            S_ARRAY | S_SET => {
                let mut items = Vec::with_capacity(len.min(256));
                let mut e = len == 0;
                while !e {
                    let (item, is_end) = self.parse_one(depth + 1)?;
                    e = is_end;
                    items.push(item);
                }
                if kind == S_ARRAY {
                    OsValue::Array(items)
                } else {
                    OsValue::Set(items)
                }
            }
            S_NUMBER => {
                if self.pos + 8 > self.bytes.len() {
                    return Err("truncated OSSerializeBinary number".into());
                }
                let raw =
                    u64::from_le_bytes(self.bytes[self.pos..self.pos + 8].try_into().unwrap());
                self.pos += 8;
                OsValue::Number {
                    bits: len as u32,
                    raw,
                }
            }
            S_SYMBOL => {
                if self.pos + padded > self.bytes.len() {
                    return Err("truncated OSSerializeBinary symbol".into());
                }
                let raw_len = len.saturating_sub(1);
                let slice = &self.bytes[self.pos..self.pos + raw_len];
                self.pos += padded;
                let trimmed = slice.split(|&b| b == 0).next().unwrap_or(slice);
                OsValue::String(String::from_utf8_lossy(trimmed).into_owned())
            }
            S_STRING => {
                if self.pos + padded > self.bytes.len() {
                    return Err("truncated OSSerializeBinary string".into());
                }
                let mut slice = &self.bytes[self.pos..self.pos + len];
                self.pos += padded;
                if slice.last() == Some(&0) {
                    slice = &slice[..slice.len() - 1];
                }
                OsValue::String(String::from_utf8_lossy(slice).into_owned())
            }
            S_DATA => {
                if self.pos + padded > self.bytes.len() {
                    return Err("truncated OSSerializeBinary data".into());
                }
                let data = self.bytes[self.pos..self.pos + len].to_vec();
                self.pos += padded;
                OsValue::Data(data)
            }
            S_BOOL => OsValue::Bool(len != 0),
            _ => return Err(format!("unsupported OSSerializeBinary tag {kind:#x}")),
        };

        self.objs[my_index] = Some(val.clone());
        Ok((val, end))
    }
}

// ---- OSSerialize XML codec (IOKit raw XML & plist wrapper compatible) ----

pub fn serialize_os_xml(val: &OsValue) -> String {
    let mut out = String::new();
    ser_xml_value(&mut out, val);
    out
}

fn xml_escape(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            _ => out.push(ch),
        }
    }
}

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn ser_xml_value(out: &mut String, val: &OsValue) {
    match val {
        OsValue::Dict(entries) => {
            out.push_str("<dict>");
            for (k, v) in entries {
                out.push_str("<key>");
                xml_escape(out, k);
                out.push_str("</key>");
                ser_xml_value(out, v);
            }
            out.push_str("</dict>");
        }
        OsValue::Array(items) => {
            out.push_str("<array>");
            for item in items {
                ser_xml_value(out, item);
            }
            out.push_str("</array>");
        }
        OsValue::Set(items) => {
            out.push_str("<set>");
            for item in items {
                ser_xml_value(out, item);
            }
            out.push_str("</set>");
        }
        OsValue::Number { bits, raw } => {
            let _ = write!(out, "<integer size=\"{bits}\">0x{raw:x}</integer>");
        }
        OsValue::String(s) => {
            out.push_str("<string>");
            xml_escape(out, s);
            out.push_str("</string>");
        }
        OsValue::Bool(b) => {
            out.push_str(if *b { "<true/>" } else { "<false/>" });
        }
        OsValue::Data(d) => {
            out.push_str("<data>");
            let mut i = 0;
            while i < d.len() {
                let b0 = d[i] as u32;
                let b1 = if i + 1 < d.len() { d[i + 1] as u32 } else { 0 };
                let b2 = if i + 2 < d.len() { d[i + 2] as u32 } else { 0 };
                let x = (b0 << 16) | (b1 << 8) | b2;
                out.push(B64_TABLE[((x >> 18) & 63) as usize] as char);
                out.push(B64_TABLE[((x >> 12) & 63) as usize] as char);
                out.push(if i + 1 < d.len() {
                    B64_TABLE[((x >> 6) & 63) as usize] as char
                } else {
                    '='
                });
                out.push(if i + 2 < d.len() {
                    B64_TABLE[(x & 63) as usize] as char
                } else {
                    '='
                });
                i += 3;
            }
            out.push_str("</data>");
        }
    }
}

/// Parse an IOKit serialized property buffer (either `OSSerializeBinary` `0xd3`/`0xd4`
/// or `OSSerialize` XML with or without `<plist>` / `<?xml>` / `<!DOCTYPE>` headers).
pub fn parse_os_prop(bytes: &[u8]) -> Result<OsValue, String> {
    if bytes.len() >= 4 && (bytes[0] == 0xd3 || bytes[0] == 0xd4) {
        return parse_os_binary(bytes);
    }
    let trimmed = match bytes.iter().position(|&b| b == 0) {
        Some(nul) => &bytes[..nul],
        None => bytes,
    };
    let text = std::str::from_utf8(trimmed).map_err(|e| format!("invalid UTF-8 XML: {e}"))?;
    parse_os_xml(text)
}

pub fn parse_os_xml(input: &str) -> Result<OsValue, String> {
    let mut parser = XmlParser {
        s: input.as_bytes(),
        pos: 0,
        refs: Vec::new(),
    };
    parser.parse_root()
}

struct XmlParser<'a> {
    s: &'a [u8],
    pos: usize,
    refs: Vec<(u32, OsValue)>,
}

impl<'a> XmlParser<'a> {
    fn skip_ws_and_headers(&mut self) {
        loop {
            while self.pos < self.s.len() && self.s[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
            if self.s[self.pos..].starts_with(b"<?") {
                if let Some(end) = self.find_sub(b"?>") {
                    self.pos = end + 2;
                    continue;
                }
            }
            if self.s[self.pos..].starts_with(b"<!--") {
                if let Some(end) = self.find_sub(b"-->") {
                    self.pos = end + 3;
                    continue;
                }
            }
            if self.s[self.pos..].starts_with(b"<!") {
                if let Some(end) = self.find_byte(b'>') {
                    self.pos = end + 1;
                    continue;
                }
            }
            break;
        }
    }

    fn find_byte(&self, needle: u8) -> Option<usize> {
        self.s[self.pos..]
            .iter()
            .position(|&b| b == needle)
            .map(|off| self.pos + off)
    }

    fn find_sub(&self, needle: &[u8]) -> Option<usize> {
        self.s[self.pos..]
            .windows(needle.len())
            .position(|w| w == needle)
            .map(|off| self.pos + off)
    }

    fn next_tag(&mut self) -> Result<(String, String, bool, bool), String> {
        self.skip_ws_and_headers();
        if self.pos >= self.s.len() || self.s[self.pos] != b'<' {
            return Err("expected XML '<'".into());
        }
        let end = self.find_byte(b'>').ok_or("unclosed XML tag")?;
        let raw = std::str::from_utf8(&self.s[self.pos + 1..end]).map_err(|e| e.to_string())?;
        self.pos = end + 1;
        let mut t = raw.trim();
        let close = t.starts_with('/');
        if close {
            t = t[1..].trim();
        }
        let empty = t.ends_with('/');
        if empty {
            t = t[..t.len() - 1].trim();
        }
        let (name, attrs) = match t.find(|c: char| c.is_ascii_whitespace()) {
            Some(sp) => (&t[..sp], t[sp..].trim()),
            None => (t, ""),
        };
        Ok((name.to_string(), attrs.to_string(), close, empty))
    }

    fn read_text(&mut self) -> Result<String, String> {
        let end = self.find_byte(b'<').ok_or("unterminated XML text")?;
        let raw = std::str::from_utf8(&self.s[self.pos..end]).map_err(|e| e.to_string())?;
        self.pos = end;
        let mut r = String::with_capacity(raw.len());
        let bytes = raw.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'&' {
                if raw[i..].starts_with("&lt;") {
                    r.push('<');
                    i += 4;
                    continue;
                }
                if raw[i..].starts_with("&gt;") {
                    r.push('>');
                    i += 4;
                    continue;
                }
                if raw[i..].starts_with("&amp;") {
                    r.push('&');
                    i += 5;
                    continue;
                }
            }
            let ch = raw[i..].chars().next().unwrap();
            r.push(ch);
            i += ch.len_utf8();
        }
        Ok(r)
    }

    fn parse_root(&mut self) -> Result<OsValue, String> {
        self.skip_ws_and_headers();
        let save = self.pos;
        let (name, _, close, empty) = self.next_tag()?;
        if name == "plist" && !close && !empty {
            let v = self.parse_value(0)?;
            let _ = self.next_tag();
            return Ok(v);
        }
        self.pos = save;
        self.parse_value(0)
    }

    fn attr_u32(attrs: &str, key: &str) -> Option<u32> {
        let needle = format!("{key}=\"");
        let start = attrs.find(&needle)? + needle.len();
        let rest = &attrs[start..];
        let end = rest.find('"')?;
        rest[..end].parse::<u32>().ok()
    }

    fn parse_value(&mut self, depth: usize) -> Result<OsValue, String> {
        if depth >= MAX_IOKIT_DEPTH {
            return Err("OSSerialize XML recursion limit exceeded".into());
        }
        let (name, attrs, close, empty) = self.next_tag()?;
        if close {
            return Err(format!("unexpected closing tag </{name}>"));
        }
        if let Some(idref) = Self::attr_u32(&attrs, "IDREF") {
            if !empty {
                let _ = self.next_tag();
            }
            if let Some((_, v)) = self.refs.iter().find(|(id, _)| *id == idref) {
                return Ok(v.clone());
            }
        }
        let my_id = Self::attr_u32(&attrs, "ID");
        let val = match name.as_str() {
            "true" => OsValue::Bool(true),
            "false" => OsValue::Bool(false),
            "dict" => {
                let mut entries = Vec::new();
                if !empty {
                    loop {
                        let save = self.pos;
                        let (n2, _, c2, _) = self.next_tag()?;
                        if c2 && n2 == "dict" {
                            break;
                        }
                        if n2 != "key" {
                            self.pos = save;
                            return Err(format!("expected <key> in <dict>, found <{n2}>"));
                        }
                        let k = self.read_text()?;
                        let (kn, _, kc, _) = self.next_tag()?;
                        if !kc || kn != "key" {
                            return Err("expected </key>".into());
                        }
                        let v = self.parse_value(depth + 1)?;
                        entries.push((k, v));
                    }
                }
                OsValue::Dict(entries)
            }
            "array" | "set" => {
                let mut items = Vec::new();
                if !empty {
                    loop {
                        let save = self.pos;
                        let (n2, _, c2, _) = self.next_tag()?;
                        if c2 && n2 == name {
                            break;
                        }
                        self.pos = save;
                        items.push(self.parse_value(depth + 1)?);
                    }
                }
                if name == "array" {
                    OsValue::Array(items)
                } else {
                    OsValue::Set(items)
                }
            }
            "string" | "symbol" => {
                if empty {
                    OsValue::String(String::new())
                } else {
                    let t = self.read_text()?;
                    let _ = self.next_tag()?;
                    OsValue::String(t)
                }
            }
            "integer" => {
                let bits = Self::attr_u32(&attrs, "size").unwrap_or(64);
                let raw = if empty {
                    0
                } else {
                    let t = self.read_text()?;
                    let _ = self.next_tag()?;
                    let st = t.trim();
                    if let Some(hex) = st.strip_prefix("0x").or_else(|| st.strip_prefix("0X")) {
                        u64::from_str_radix(hex, 16).unwrap_or(0)
                    } else if st.starts_with('-') {
                        st.parse::<i64>().map(|v| v as u64).unwrap_or(0)
                    } else {
                        st.parse::<u64>().unwrap_or(0)
                    }
                };
                OsValue::Number { bits, raw }
            }
            "data" => {
                if empty {
                    OsValue::Data(Vec::new())
                } else {
                    let t = self.read_text()?;
                    let _ = self.next_tag()?;
                    OsValue::Data(decode_base64(&t))
                }
            }
            _ => return Err(format!("unsupported OSSerialize XML tag <{name}>")),
        };
        if let Some(id) = my_id {
            self.refs.push((id, val.clone()));
        }
        Ok(val)
    }
}

fn decode_base64(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0u32;
    for b in s.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => continue,
        };
        acc = (acc << 6) | (v as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    out
}

// ---- Flattened Apple DeviceTree & IM4P DER header ----

#[derive(Clone, Debug)]
pub struct DtProp {
    pub name: String,
    pub value: Vec<u8>,
    pub placeholder: bool,
}

#[derive(Clone, Debug)]
pub struct DtNode {
    pub props: Vec<DtProp>,
    pub children: Vec<DtNode>,
}

impl DtNode {
    pub fn prop(&self, name: &str) -> Option<&[u8]> {
        self.props
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.value.as_slice())
    }
}

pub fn cstr_bytes(b: &[u8]) -> &str {
    let slice = b.split(|&c| c == 0).next().unwrap_or(b);
    std::str::from_utf8(slice).unwrap_or("")
}

/// Extract the payload OCTET STRING from an Apple `IM4P` DER container.
/// Returns `(payload_bytes, is_lzfse_compressed)`.
pub fn parse_im4p_payload(bytes: &[u8]) -> Result<(&[u8], bool), String> {
    fn der_header(b: &[u8], p: usize) -> Result<(u8, usize, usize), String> {
        if p + 2 > b.len() {
            return Err("short IM4P header".into());
        }
        let tag = b[p];
        let mut len = b[p + 1] as usize;
        let mut start = p + 2;
        if (len & 0x80) != 0 {
            let n = len & 0x7f;
            if n == 0 || n > 4 || start + n > b.len() {
                return Err("bad IM4P DER length".into());
            }
            len = 0;
            for i in 0..n {
                len = (len << 8) | (b[start + i] as usize);
            }
            start += n;
        }
        if start + len > b.len() {
            return Err("truncated IM4P DER field".into());
        }
        Ok((tag, start, start + len))
    }

    let (tag, mut p, end) = der_header(bytes, 0)?;
    if tag != 0x30 {
        return Err("IM4P outer tag is not SEQUENCE (0x30)".into());
    }
    let mut fields: Vec<(u8, &[u8])> = Vec::with_capacity(6);
    while p < end {
        let (ftag, s, e) = der_header(bytes, p)?;
        fields.push((ftag, &bytes[s..e]));
        p = e;
    }
    if fields.len() < 4 || fields[0].1 != b"IM4P" || fields[3].0 != 0x04 {
        return Err("invalid IM4P structure".into());
    }
    let payload = fields[3].1;
    let is_lzfse = payload.starts_with(b"bvx");
    Ok((payload, is_lzfse))
}

pub fn parse_device_tree(bytes: &[u8]) -> Result<DtNode, String> {
    fn parse_node(b: &[u8], mut off: usize, depth: usize) -> Result<(DtNode, usize), String> {
        if depth >= MAX_IOKIT_DEPTH {
            return Err("DeviceTree recursion limit exceeded".into());
        }
        if off + 8 > b.len() {
            return Err("short DeviceTree node header".into());
        }
        let nprops = u32::from_le_bytes(b[off..off + 4].try_into().unwrap()) as usize;
        let nchildren = u32::from_le_bytes(b[off + 4..off + 8].try_into().unwrap()) as usize;
        off += 8;
        let mut props = Vec::with_capacity(nprops.min(256));
        for _ in 0..nprops {
            if off + 36 > b.len() {
                return Err("short DeviceTree property header".into());
            }
            let name = cstr_bytes(&b[off..off + 32]).to_string();
            let raw_len = u32::from_le_bytes(b[off + 32..off + 36].try_into().unwrap());
            let placeholder = (raw_len & 0x8000_0000) != 0;
            let len = (raw_len & 0x7fff_ffff) as usize;
            if off + 36 + len > b.len() {
                return Err("short DeviceTree property payload".into());
            }
            let value = b[off + 36..off + 36 + len].to_vec();
            props.push(DtProp {
                name,
                value,
                placeholder,
            });
            off += 36 + ((len + 3) & !3);
        }
        let mut children = Vec::with_capacity(nchildren.min(256));
        for _ in 0..nchildren {
            let (child, next) = parse_node(b, off, depth + 1)?;
            children.push(child);
            off = next;
        }
        Ok((DtNode { props, children }, off))
    }

    let (root, _) = parse_node(bytes, 0, 0)?;
    Ok(root)
}

// ---- IOKit Registry Tree & Builder ----

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegNode {
    pub name: String,
    pub class: String,
    pub chain: Vec<String>,
    pub planes: u64,
    pub props: Vec<(String, OsValue)>,
    pub id: u64,
    pub children: Vec<RegNode>,
}

impl RegNode {
    pub fn to_os_value(&self) -> OsValue {
        let chain = OsValue::Array(self.chain.iter().cloned().map(OsValue::String).collect());
        let children = OsValue::Array(self.children.iter().map(RegNode::to_os_value).collect());
        OsValue::Dict(vec![
            ("name".into(), OsValue::String(self.name.clone())),
            ("class".into(), OsValue::String(self.class.clone())),
            ("chain".into(), chain),
            ("id".into(), OsValue::num64(self.id)),
            ("planes".into(), OsValue::num64(self.planes)),
            ("props".into(), OsValue::Dict(self.props.clone())),
            ("children".into(), children),
        ])
    }

    pub fn from_os_value(val: &OsValue) -> Result<Self, String> {
        Self::from_os_value_depth(val, 0)
    }

    fn from_os_value_depth(val: &OsValue, depth: usize) -> Result<Self, String> {
        if depth >= MAX_IOKIT_DEPTH {
            return Err("registry node recursion limit exceeded".into());
        }
        let name = val
            .get("name")
            .and_then(OsValue::as_str)
            .ok_or("registry node missing name")?
            .to_string();
        let class = val
            .get("class")
            .and_then(OsValue::as_str)
            .unwrap_or("IOService")
            .to_string();
        let chain = val
            .get("chain")
            .and_then(OsValue::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(OsValue::as_str)
                    .map(ToOwned::to_owned)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| vec![class.clone()]);
        let id = val
            .get("id")
            .and_then(OsValue::integer)
            .ok_or("registry node missing id")?;
        let planes = val.get("planes").and_then(OsValue::integer).unwrap_or(1);
        let props = val
            .get("props")
            .and_then(OsValue::as_dict)
            .map(ToOwned::to_owned)
            .unwrap_or_default();
        let mut children = Vec::new();
        if let Some(arr) = val.get("children").and_then(OsValue::as_array) {
            for child in arr {
                children.push(Self::from_os_value_depth(child, depth + 1)?);
            }
        }
        Ok(Self {
            name,
            class,
            chain,
            planes,
            props,
            id,
            children,
        })
    }
}

struct IdGen {
    next: u64,
}

impl IdGen {
    fn take(&mut self) -> u64 {
        let id = self.next;
        self.next += 1;
        id
    }
}

fn fnv1a_32(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in bytes {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

fn volume_uuid(bsd: &str) -> String {
    let sum = fnv1a_32(bsd.as_bytes()) % 0xffff_ffff;
    format!("D27A{sum:08X}-0000-4000-8000-000000000001")
}

fn base_chain() -> Vec<String> {
    vec![
        "IOService".into(),
        "IORegistryEntry".into(),
        "OSObject".into(),
    ]
}

fn prepend_chain(prefix: &[&str], tail: &[String]) -> Vec<String> {
    let mut out: Vec<String> = prefix.iter().map(|s| (*s).to_string()).collect();
    out.extend_from_slice(tail);
    out
}

fn make_service(
    name: &str,
    cls: &str,
    chain: &[String],
    extra: Vec<(&str, OsValue)>,
    ids: &mut IdGen,
) -> RegNode {
    let mut props = vec![
        ("IOClass".into(), OsValue::str(cls)),
        ("IOProviderClass".into(), OsValue::str("IOResources")),
        ("IOMatchCategory".into(), OsValue::str(cls)),
        (
            "IOUserClientClass".into(),
            OsValue::str(format!("{cls}UserClient")),
        ),
    ];
    for (k, v) in extra {
        dict_set(&mut props, k, v);
    }
    RegNode {
        name: name.into(),
        class: cls.into(),
        chain: prepend_chain(&[cls], chain),
        planes: PLANE_IO_SERVICE,
        props,
        id: ids.take(),
        children: Vec::new(),
    }
}

fn make_hid_service(
    ids: &mut IdGen,
    name: &str,
    product: &str,
    page: u64,
    usage: u64,
    extra: Vec<(&str, OsValue)>,
) -> RegNode {
    let base = base_chain();
    let mut props = vec![
        ("IOClass".into(), OsValue::str("IOHIDEventDriver")),
        ("IOProviderClass".into(), OsValue::str("IOHIDInterface")),
        (
            "IOUserClientClass".into(),
            OsValue::str("IOHIDEventServiceUserClient"),
        ),
        ("HIDServiceSupport".into(), OsValue::Bool(true)),
        ("Built-In".into(), OsValue::Bool(true)),
        ("Transport".into(), OsValue::str("SPI")),
        ("Product".into(), OsValue::str(product)),
        ("Manufacturer".into(), OsValue::str("Apple Inc.")),
        ("VendorID".into(), OsValue::num64(0x05AC)),
        ("ProductID".into(), OsValue::num64(0)),
        ("LocationID".into(), OsValue::num64(0)),
        ("PrimaryUsagePage".into(), OsValue::num64(page)),
        ("PrimaryUsage".into(), OsValue::num64(usage)),
        (
            "DeviceUsagePairs".into(),
            OsValue::Array(vec![OsValue::dict(vec![
                ("DeviceUsagePage", OsValue::num64(page)),
                ("DeviceUsage", OsValue::num64(usage)),
            ])]),
        ),
        ("ReportInterval".into(), OsValue::num64(8333)),
    ];
    for (k, v) in extra {
        dict_set(&mut props, k, v);
    }
    RegNode {
        name: name.into(),
        class: "IOHIDEventDriver".into(),
        chain: prepend_chain(&["IOHIDEventDriver", "IOHIDEventService"], &base),
        planes: PLANE_IO_SERVICE,
        props,
        id: ids.take(),
        children: Vec::new(),
    }
}

/// The two guests share the Apple TVOS product name, but have different
/// launchers, hardware and input devices. Never infer one from the OS alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TvGuest {
    AppleTv,
    HomeView,
}

impl TvGuest {
    pub fn from_model(model: &str) -> Option<Self> {
        match model {
            "AppleTV14,1" => Some(Self::AppleTv),
            "HomeAccessory17,1" => Some(Self::HomeView),
            _ => None,
        }
    }

    pub fn launcher(self) -> &'static str {
        match self {
            Self::AppleTv => "com.apple.PineBoard",
            Self::HomeView => "com.apple.BreadBoard",
        }
    }
}

fn default_placeholder_fill(name: &str, model: &str) -> Option<Vec<u8>> {
    let is_watch = model.starts_with("Watch");
    let is_pad = model.starts_with("iPad");
    if let Some(tv) = TvGuest::from_model(model) {
        let apple_tv = tv == TvGuest::AppleTv;
        match name {
            "chip-id" if !apple_tv => return Some(0x8140u32.to_le_bytes().to_vec()),
            "board-id" => return Some(2u32.to_le_bytes().to_vec()),
            "model-number" => return apple_tv.then(|| b"MN873\0".to_vec()),
            "regulatory-model-number" => return apple_tv.then(|| b"A2737\0".to_vec()),
            _ => {}
        }
    }
    if is_watch {
        match name {
            "chip-id" => return Some(0x8310u32.to_le_bytes().to_vec()),
            "board-id" => return Some(0x08u32.to_le_bytes().to_vec()),
            "regulatory-model-number" => return Some(b"A2978\0".to_vec()),
            _ => {}
        }
    } else if is_pad {
        match name {
            "serial-number" => return Some(b"F2LXJ0NN0J31\0".to_vec()),
            "mlb-serial-number" => return Some(b"C07J31000000000AB\0".to_vec()),
            "region-info" => return Some(b"LL/A\0".to_vec()),
            "model-number" => return Some(b"MK7M3\0".to_vec()),
            "regulatory-model-number" => return Some(b"A2567\0".to_vec()),
            "board-id" => return Some(0x04u32.to_le_bytes().to_vec()),
            _ => {}
        }
    }
    match name {
        "serial-number" => Some(b"F2LXJ0NN0D27\0".to_vec()),
        "mlb-serial-number" => Some(b"C07D27000000000AB\0".to_vec()),
        "region-info" => Some(b"CH/A\0".to_vec()),
        "model-number" => Some(b"MPUX3\0".to_vec()),
        "regulatory-model-number" => Some(b"A2649\0".to_vec()),
        "config-number" => Some(vec![0u8; 16]),
        "unique-chip-id" => Some(0x001A_2B3C_4D5E_6F70u64.to_le_bytes().to_vec()),
        "chip-id" => Some(0x8110u32.to_le_bytes().to_vec()),
        "board-id" => Some(0x0Eu32.to_le_bytes().to_vec()),
        "mac-address-wifi0" | "local-mac-address" => Some(vec![0x02, 0xd2, 0x7a, 0x00, 0x00, 0x01]),
        "mac-address-bluetooth0" => Some(vec![0x02, 0xd2, 0x7a, 0x00, 0x00, 0x02]),
        "mac-address-ethernet0" => Some(vec![0x02, 0xd2, 0x7a, 0x00, 0x00, 0x03]),
        _ => None,
    }
}

fn dt_to_reg_nodes(dt: &DtNode, ids: &mut IdGen, model: &str) -> RegNode {
    let mut props = Vec::with_capacity(dt.props.len() + 8);
    for p in &dt.props {
        if p.placeholder {
            if let Some(filled) = default_placeholder_fill(&p.name, model) {
                dict_set(&mut props, p.name.clone(), OsValue::Data(filled));
            }
            continue;
        }
        dict_set(&mut props, p.name.clone(), OsValue::Data(p.value.clone()));
    }
    let name = dt
        .prop("name")
        .map(cstr_bytes)
        .filter(|s| !s.is_empty())
        .unwrap_or("device-tree")
        .to_string();

    if name == "sep" {
        dict_set(
            &mut props,
            "sepfw-loaded",
            OsValue::Data(1u32.to_le_bytes().to_vec()),
        );
    } else if name == "chosen" {
        let scale: u32 = if model.starts_with("Watch") || model.starts_with("iPad") || TvGuest::from_model(model).is_some() { 2 } else { 3 };
        dict_set(
            &mut props,
            "display-scale",
            OsValue::Data(scale.to_le_bytes().to_vec()),
        );
        if !model.starts_with("Watch") {
            // Demoted production fuse state: mobileactivationd hactivates so SpringBoard
            // reaches the real Home Screen without SEP/baseband activation.
            for (k, v) in [
                ("certificate-production-status", 1u32),
                ("certificate-security-mode", 1u32),
                ("effective-production-status-ap", 0u32),
                ("effective-production-status-sep", 1u32),
                ("effective-security-mode-ap", 1u32),
                ("effective-security-mode-sep", 1u32),
            ] {
                dict_set(&mut props, k, OsValue::Data(v.to_le_bytes().to_vec()));
            }
        }
    }

    let mut children = Vec::new();
    for c in &dt.children {
        let cname = c.prop("name").map(cstr_bytes).unwrap_or("");
        if cname == "xART" {
            continue;
        }
        children.push(dt_to_reg_nodes(c, ids, model));
    }

    RegNode {
        name,
        class: "IOService".into(),
        chain: base_chain(),
        planes: PLANE_IO_DEVICE_TREE,
        props,
        id: ids.take(),
        children,
    }
}

fn find_node_mut<'a>(node: &'a mut RegNode, name: &str) -> Option<&'a mut RegNode> {
    if node.name == name {
        return Some(node);
    }
    for child in &mut node.children {
        if let Some(found) = find_node_mut(child, name) {
            return Some(found);
        }
    }
    None
}

fn drop_nodes_named(node: &mut RegNode, target: &str) {
    node.children.retain(|c| c.name != target);
    for child in &mut node.children {
        drop_nodes_named(child, target);
    }
}

fn is_lcd_panel(dt: &DtNode) -> bool {
    dt.children.iter().any(|c| {
        c.prop("name").map(cstr_bytes) == Some("backlight")
            && c.prop("milliAmps2DACTablePart1").is_some()
    })
}

fn build_backlight_service(backlight_node: &RegNode, ids: &mut IdGen) -> RegNode {
    let fixed = |prop: &str| -> u64 {
        dict_get(&backlight_node.props, prop)
            .and_then(OsValue::as_bytes)
            .filter(|b| b.len() == 4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()) as u64)
            .unwrap_or(0)
    };
    let most = fixed("LmaxProduct");
    let mid = fixed("LmidProduct");
    let least = fixed("LminProduct");
    let level = |min: u64, max: u64, val: u64| {
        OsValue::dict(vec![
            ("min", OsValue::num64(min)),
            ("max", OsValue::num64(max)),
            ("value", OsValue::num64(val)),
        ])
    };
    let milli = |f: u64| (f * 1000) >> 16;
    let base = base_chain();
    make_service(
        "AppleARMBacklight",
        "AppleARMBacklight",
        &base,
        vec![
            ("IOProviderClass", OsValue::str("AppleARMIODevice")),
            ("backlight-control", OsValue::Bool(true)),
            (
                "IODisplayParameters",
                OsValue::dict(vec![
                    ("brightness", level(0, 0x10000, 0x8000)),
                    (
                        "BrightnessMilliNits",
                        level(milli(least), milli(most), milli(mid)),
                    ),
                    (
                        "BrightnessMicroAmps",
                        level(
                            0,
                            milli(fixed("calibratedMaxCurrent")),
                            milli(fixed("calibratedMidCurrent")),
                        ),
                    ),
                ]),
            ),
            (
                "backlight-calibration-parameters",
                OsValue::dict(vec![
                    ("lMaxProduct", OsValue::num64(most)),
                    ("lMidProduct", OsValue::num64(mid)),
                    ("lMinProduct", OsValue::num64(least)),
                    ("lMaxPanel", OsValue::num64(most)),
                    ("lMidPanel", OsValue::num64(mid)),
                    ("lMinPanel", OsValue::num64(least)),
                    ("milliAmps2NitsScaleFactor", OsValue::num64(1 << 16)),
                ]),
            ),
        ],
        ids,
    )
}

/// Build the full IOKit registry (`Root` -> `AppleARMPE` + `device-tree`) from a parsed
/// Apple `DeviceTree` (`DeviceTree.*.im4p`).
pub fn build_registry(dt: &DtNode, include_camera: bool) -> RegNode {
    let mut ids = IdGen { next: 0x1000_00100 };
    let model_str = dt.prop("model").map(cstr_bytes).unwrap_or("");
    let is_watch = model_str.starts_with("Watch");
    let tv = TvGuest::from_model(model_str);
    let home = tv == Some(TvGuest::HomeView);

    let mut tree = dt_to_reg_nodes(dt, &mut ids, model_str);
    let base = base_chain();

    let mut services = vec![
        make_service(
            "IOResources",
            "IOResources",
            &base,
            vec![
                ("IOKit", OsValue::Bool(true)),
                ("IOBSD", OsValue::Bool(true)),
                ("IOConsoleUsers", OsValue::Bool(true)),
            ],
            &mut ids,
        ),
        make_service(
            "AppleMobileFileIntegrity",
            "AppleMobileFileIntegrity",
            &base,
            vec![],
            &mut ids,
        ),
        make_service(
            "IOPMrootDomain",
            "IOPMrootDomain",
            &base,
            vec![
                ("SleepSupported", OsValue::Bool(false)),
                ("System Capabilities", OsValue::num64(0x1f)),
            ],
            &mut ids,
        ),
        make_service("IOCoreSurfaceRoot", "IOSurfaceRoot", &base, vec![], &mut ids),
        make_service("AppleSEPManager", "AppleSEPManager", &base, vec![], &mut ids),
        make_service("AppleKeyStore", "AppleKeyStore", &base, vec![], &mut ids),
    ];

    if include_camera {
        services.push(make_service(
            "HarmoniosPreviewScaler",
            "AppleM2ScalerCSCDriver",
            &base,
            vec![(
                "IOSurfaceAcceleratorCapabilitiesDict",
                OsValue::dict(vec![
                    ("IOSurfaceAcceleratorFilterHorizontalTapsCount", OsValue::num64(2)),
                    ("IOSurfaceAcceleratorFilterVerticalTapsCount", OsValue::num64(2)),
                    ("IOSurfaceAcceleratorFilterHorizontalPhasesCount", OsValue::num64(256)),
                    ("IOSurfaceAcceleratorFilterVerticalPhasesCount", OsValue::num64(256)),
                    ("IOSurfaceAcceleratorFilterCoefficientsPrePointBits", OsValue::num64(2)),
                    ("IOSurfaceAcceleratorFilterCoefficientsPostPointBits", OsValue::num64(8)),
                    ("IOSurfaceAcceleratorCapabilitiesSymmetricScaling", OsValue::Bool(false)),
                    ("IOSurfaceAcceleratorCapabilitiesMaxHUpscale", OsValue::num64(4)),
                    ("IOSurfaceAcceleratorCapabilitiesMaxVUpscale", OsValue::num64(4)),
                    ("IOSurfaceAcceleratorCapabilitiesMaxHDownscale", OsValue::num64(4)),
                    ("IOSurfaceAcceleratorCapabilitiesMaxVDownscale", OsValue::num64(4)),
                    ("IOSurfaceAcceleratorCapabilitiesMinSourceWidth", OsValue::num64(2)),
                    ("IOSurfaceAcceleratorCapabilitiesMinSourceHeight", OsValue::num64(2)),
                    ("IOSurfaceAcceleratorCapabilitiesMinDestWidth", OsValue::num64(2)),
                    ("IOSurfaceAcceleratorCapabilitiesMinDestHeight", OsValue::num64(2)),
                ]),
            )],
            &mut ids,
        ));
        services.push(make_service(
            "HarmoniosCamera",
            "AppleCamera",
            &base,
            vec![("FirmwareLoaded", OsValue::Bool(true))],
            &mut ids,
        ));
    }

    services.push(make_service(
        "IOKitDiagnostics",
        "IOKitDiagnostics",
        &base,
        vec![],
        &mut ids,
    ));
    services.push(make_service(
        "IOUserServer",
        "IOUserServer",
        &base,
        vec![],
        &mut ids,
    ));

    // APFS storage hierarchy (`APPLE SSD` -> `Container` -> `AppleAPFSContainer` -> `disk0s1s1..7`)
    let media: Vec<String> = vec![
        "IOMedia".into(),
        "IOStorage".into(),
        "IOService".into(),
        "IORegistryEntry".into(),
        "OSObject".into(),
    ];
    const APFS_CONTENT: &str = "41504653-0000-11AA-AA11-00306543ECAC";
    let make_volume = |ids: &mut IdGen,
                       bsd: &str,
                       role: &str,
                       role_val: u64,
                       name: &str,
                       writable: bool,
                       sealed: bool,
                       snapshot: &str|
     -> RegNode {
        let minor: u64 = bsd
            .rsplit('s')
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(1);
        let props = vec![
            ("BSD Name".into(), OsValue::str(bsd)),
            ("RoleValue".into(), OsValue::num64(role_val)),
            ("BSD Major".into(), OsValue::num64(1)),
            ("BSD Minor".into(), OsValue::num64(minor + 3)),
            (
                "Role".into(),
                OsValue::Array(vec![OsValue::str(role)]),
            ),
            ("FullName".into(), OsValue::str(name)),
            ("UUID".into(), OsValue::str(volume_uuid(bsd))),
            ("Content".into(), OsValue::str(APFS_CONTENT)),
            ("Writable".into(), OsValue::Bool(writable)),
            (
                "Sealed".into(),
                OsValue::str(if sealed { "Yes" } else { "No" }),
            ),
            ("Whole".into(), OsValue::Bool(false)),
            ("Leaf".into(), OsValue::Bool(true)),
            ("Removable".into(), OsValue::Bool(false)),
            ("Ejectable".into(), OsValue::Bool(false)),
            ("Encrypted".into(), OsValue::Bool(!sealed)),
            ("Size".into(), OsValue::num64(4 << 30)),
            ("Preferred Block Size".into(), OsValue::num64(4096)),
            ("Open".into(), OsValue::Bool(true)),
            ("Status".into(), OsValue::str("Online")),
        ];
        let mut kids = Vec::new();
        if !snapshot.is_empty() {
            kids.push(RegNode {
                name: snapshot.into(),
                class: "AppleAPFSSnapshot".into(),
                chain: prepend_chain(&["AppleAPFSSnapshot"], &media),
                planes: PLANE_IO_SERVICE,
                id: ids.take(),
                props: vec![
                    ("BSD Name".into(), OsValue::str(format!("{bsd}s1"))),
                    ("Role".into(), OsValue::Array(vec![OsValue::str(role)])),
                    ("Content".into(), OsValue::str(APFS_CONTENT)),
                    ("Writable".into(), OsValue::Bool(false)),
                ],
                children: Vec::new(),
            });
        }
        RegNode {
            name: name.into(),
            class: "AppleAPFSVolume".into(),
            chain: prepend_chain(&["AppleAPFSVolume"], &media),
            planes: PLANE_IO_SERVICE,
            id: ids.take(),
            props,
            children: kids,
        }
    };

    let container_id = ids.take();
    let mut vol_children = vec![
        make_volume(
            &mut ids,
            "disk0s1s1",
            "System",
            0x1,
            "System",
            false,
            true,
            "com.apple.os.update-0000000000000000",
        ),
        make_volume(&mut ids, "disk0s1s2", "Data", 0x40, "Data", true, false, ""),
        make_volume(
            &mut ids,
            "disk0s1s3",
            "Preboot",
            0x10,
            "Preboot",
            true,
            false,
            "",
        ),
        make_volume(&mut ids, "disk0s1s4", "VM", 0x8, "VM", true, false, ""),
        make_volume(
            &mut ids,
            "disk0s1s5",
            "Update",
            0xC0,
            "Update",
            true,
            false,
            "",
        ),
        make_volume(&mut ids, "disk0s1s6", "xART", 0x100, "xART", true, false, ""),
        make_volume(
            &mut ids,
            "disk0s1s7",
            "Hardware",
            0x140,
            "Hardware",
            true,
            false,
            "",
        ),
    ];
    if home {
        vol_children.push(make_volume(
            &mut ids, "disk0s1s8", "User", 2, "Guest", true, false, "",
        ));
    }
    let mut container = RegNode {
        name: "AppleAPFSContainer".into(),
        class: "AppleAPFSContainer".into(),
        chain: vec![
            "AppleAPFSContainer".into(),
            "IOStorage".into(),
            "IOService".into(),
            "IORegistryEntry".into(),
            "OSObject".into(),
        ],
        planes: PLANE_IO_SERVICE,
        id: container_id,
        props: vec![
            ("BSD Name".into(), OsValue::str("disk0s1")),
            (
                "Content".into(),
                OsValue::str("EF57347C-0000-11AA-AA11-00306543ECAC"),
            ),
            (
                "UUID".into(),
                OsValue::str("D27A0000-0000-4000-8000-0000000000C0"),
            ),
        ],
        children: vol_children,
    };
    if home {
        container.chain.splice(1..1, ["AppleAPFSContainerScheme".into(), "IOPartitionScheme".into()]);
    }
    let physical_id = ids.take();
    let part_id = ids.take();
    let physical = RegNode {
        name: "APPLE SSD".into(),
        class: "IOMedia".into(),
        chain: media.clone(),
        planes: PLANE_IO_SERVICE,
        id: physical_id,
        props: vec![
            ("BSD Name".into(), OsValue::str("disk0")),
            ("Whole".into(), OsValue::Bool(true)),
            ("Size".into(), OsValue::num64(128 << 30)),
            ("BSD Major".into(), OsValue::num64(1)),
            ("BSD Minor".into(), OsValue::num64(0)),
            ("Preferred Block Size".into(), OsValue::num64(4096)),
            ("Content".into(), OsValue::str("GUID_partition_scheme")),
        ],
        children: vec![RegNode {
            name: "Container".into(),
            class: "IOMedia".into(),
            chain: if home { prepend_chain(&["AppleAPFSMedia"], &media) } else { media },
            planes: PLANE_IO_SERVICE,
            id: part_id,
            props: vec![
                ("BSD Name".into(), OsValue::str("disk0s1")),
                (
                    "Content".into(),
                    OsValue::str("7C3457EF-0000-11AA-AA11-00306543ECAC"),
                ),
                ("BSD Major".into(), OsValue::num64(1)),
                ("BSD Minor".into(), OsValue::num64(1)),
                ("Preferred Block Size".into(), OsValue::num64(4096)),
                ("Whole".into(), OsValue::Bool(false)),
                ("Size".into(), OsValue::num64(128 << 30)),
            ],
            children: vec![container],
        }],
    };
    services.push(physical);

    // Input & HID services (`touchscreen`, `buttons`, motion sensors, `ringer`)
    if tv == Some(TvGuest::AppleTv) {
        services.push(make_hid_service(
            &mut ids, "keyboard", "Keyboard", 1, 6, vec![],
        ));
    } else {
        services.push(make_hid_service(
            &mut ids,
            "touchscreen",
            "Touchscreen",
            0x0D,
            0x04,
            vec![("DisplayIntegrated", OsValue::Bool(true))],
        ));
    }
    services.push(make_hid_service(
        &mut ids, "buttons", "Buttons", 0x0C, 0x01, vec![],
    ));
    if !is_watch && tv.is_none() {
        services.push(make_hid_service(
            &mut ids,
            "accel",
            "Accelerometer",
            0xFF00,
            0x03,
            vec![],
        ));
        services.push(make_hid_service(
            &mut ids, "gyro", "Gyro", 0xFF00, 0x09, vec![],
        ));
        services.push(make_hid_service(
            &mut ids, "compass", "Compass", 0xFF00, 0x0A, vec![],
        ));
        services.push(make_hid_service(
            &mut ids,
            "devicemotion",
            "Device Motion",
            0xFF0C,
            0x05,
            vec![(
                "IOCFPlugInTypes",
                OsValue::dict(vec![(
                    "0B842ADD-C395-4352-95F6-6585EB515623",
                    OsValue::str("IOHIDFamily.kext/PlugIns/IOHIDLib.plugin"),
                )]),
            )],
        ));
        services.push(make_hid_service(
            &mut ids,
            "orientation",
            "Device Orientation",
            0x20,
            0x8A,
            vec![],
        ));
        services.push(make_hid_service(
            &mut ids, "ringer", "Ringer", 0x0B, 0x01, vec![],
        ));
    }

    // Battery service (`AppleSmartBattery`)
    let power_chain = prepend_chain(&["IOPMPowerSource"], &base);
    services.push(make_service(
        "AppleSmartBattery",
        "AppleSmartBattery",
        &power_chain,
        vec![
            (
                "IOUserClientClass",
                OsValue::str("AppleSmartBatteryManagerUserClient"),
            ),
            ("BatteryInstalled", OsValue::Bool(false)),
            ("ExternalConnected", OsValue::Bool(false)),
            ("AppleRawExternalConnected", OsValue::Bool(false)),
            ("ExternalChargeCapable", OsValue::Bool(false)),
            ("IsCharging", OsValue::Bool(false)),
            ("FullyCharged", OsValue::Bool(false)),
            ("AtCriticalLevel", OsValue::Bool(false)),
            ("CurrentCapacity", OsValue::num64(0)),
            ("MaxCapacity", OsValue::num64(100)),
            ("AppleRawCurrentCapacity", OsValue::num64(0)),
            ("AppleRawMaxCapacity", OsValue::num64(3279)),
            ("NominalChargeCapacity", OsValue::num64(3279)),
            ("DesignCapacity", OsValue::num64(3279)),
            ("Voltage", OsValue::num64(0)),
            ("Amperage", OsValue::num64(0)),
            ("InstantAmperage", OsValue::num64(0)),
            ("Temperature", OsValue::num64(0)),
            ("CycleCount", OsValue::num64(0)),
            (
                "BatteryData",
                OsValue::dict(vec![
                    ("DesignCapacity", OsValue::num64(3279)),
                    ("NominalChargeCapacity", OsValue::num64(3279)),
                    ("FullAvailableCapacity", OsValue::num64(3279)),
                    ("AppleRawMaxCapacity", OsValue::num64(3279)),
                    ("AppleRawCurrentCapacity", OsValue::num64(0)),
                    ("StateOfCharge", OsValue::num64(0)),
                    ("Voltage", OsValue::num64(0)),
                    ("CycleCount", OsValue::num64(0)),
                ]),
            ),
            ("Serial", OsValue::str("HARMONIOSBATTERY001")),
        ],
        &mut ids,
    ));

    // Remove split-volume `e-apfs` flag so `usermanagerd` boots cleanly on single Data volume.
    if let Some(fs_node) = find_node_mut(&mut tree, "filesystems") {
        dict_del(&mut fs_node.props, "e-apfs");
    }
    // Remove absent Wi-Fi and baseband nodes so `wifid` / cellular `CommCenter` do not hang boot.
    drop_nodes_named(&mut tree, "wlan");
    drop_nodes_named(&mut tree, "baseband");

    // J255AP has an HDMI controller instead of a built-in panel. Present a
    // single primary display to backboardd, even on a tree with both nodes.
    if tv == Some(TvGuest::AppleTv) {
        drop_nodes_named(&mut tree, "dispext0");
        if find_node_mut(&mut tree, "disp0").is_none() {
            let display = RegNode {
                name: "disp0".into(),
                class: "IOService".into(),
                chain: base.clone(),
                planes: PLANE_IO_DEVICE_TREE,
                id: ids.take(),
                props: vec![
                    ("name".into(), OsValue::Data(b"disp0\0".to_vec())),
                    ("device_type".into(), OsValue::Data(b"display-subsystem\0".to_vec())),
                    ("compatible".into(), OsValue::Data(b"disp0,t8110\0".to_vec())),
                    ("primary".into(), OsValue::Data(vec![0; 4])),
                ],
                children: vec![],
            };
            if let Some(io) = find_node_mut(&mut tree, "arm-io") {
                io.children.push(display);
            } else {
                tree.children.push(display);
            }
        }
    }

    // Attach `IOMobileFramebufferShim` under `disp0`.
    if let Some(disp0) = find_node_mut(&mut tree, "disp0") {
        let fb_id = ids.take();
        disp0.children.push(RegNode {
            name: "disp0".into(),
            class: "IOMobileFramebufferShim".into(),
            chain: prepend_chain(&["IOMobileFramebufferShim", "IOMobileFramebuffer"], &base),
            planes: PLANE_IO_SERVICE,
            id: fb_id,
            props: vec![
                ("IOClass".into(), OsValue::str("IOMobileFramebufferShim")),
                ("IOProviderClass".into(), OsValue::str("AppleARMIODevice")),
                (
                    "IOUserClientClass".into(),
                    OsValue::str("IOMobileFramebufferUserClient"),
                ),
                ("IOMFBDisplayExternal".into(), OsValue::Bool(false)),
            ],
            children: Vec::new(),
        });
    }

    if is_lcd_panel(dt) {
        if let Some(bl) = find_node_mut(&mut tree, "backlight") {
            let svc = build_backlight_service(bl, &mut ids);
            bl.children.push(svc);
        }
    }

    let model_bytes = dt
        .prop("model")
        .filter(|b| b.len() > 1)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| b"iPhone14,7\0".to_vec());
    let (compatible_bytes, board) = match dt.prop("compatible").filter(|b| b.len() > 1) {
        Some(c) => (c.to_vec(), cstr_bytes(c).to_string()),
        None => (b"D27AP\0iPhone14,7\0AppleARM\0".to_vec(), "D27AP".into()),
    };

    let platform = RegNode {
        name: board,
        class: "AppleARMPE".into(),
        chain: vec![
            "AppleARMPE".into(),
            "IOPlatformExpertDevice".into(),
            "IOPlatformExpert".into(),
            "IOService".into(),
            "IORegistryEntry".into(),
            "OSObject".into(),
        ],
        planes: PLANE_IO_SERVICE,
        id: ids.take(),
        props: vec![
            ("IOPlatformSerialNumber".into(), OsValue::str("F2LXJ0NN0D27")),
            (
                "IOPlatformUUID".into(),
                OsValue::str("6B0E3C9A-1D27-4F2A-9C11-D27A00000001"),
            ),
            ("model".into(), OsValue::Data(model_bytes)),
            ("compatible".into(), OsValue::Data(compatible_bytes)),
            ("IOPolledInterface".into(), OsValue::str("")),
        ],
        children: services,
    };

    RegNode {
        name: "Root".into(),
        class: "IORegistryEntry".into(),
        chain: vec!["IORegistryEntry".into(), "OSObject".into()],
        planes: PLANE_IO_SERVICE | PLANE_IO_DEVICE_TREE,
        id: 0x1000_00100 - 1,
        props: vec![
            (
                "IOKitBuildVersion".into(),
                OsValue::str("Darwin Kernel Version 27.2.0"),
            ),
            ("OSKernelCPUType".into(), OsValue::num32(0x0100_000C)),
            ("OSKernelCPUSubtype".into(), OsValue::num32(2)),
            (
                "IORegistryPlanes".into(),
                OsValue::dict(vec![
                    ("IOService", OsValue::str("IOService")),
                    ("IODeviceTree", OsValue::str("IODeviceTree")),
                ]),
            ),
        ],
        children: vec![platform, tree],
    }
}

/// Known native panel dimensions `(width_px, height_px, ppi)` for Apple device models.
pub fn builtin_panel_for_model(model: &str) -> Option<(u32, u32, u32)> {
    match model {
        "iPhone14,7" | "iPhone13,2" | "iPhone14,5" => Some((1170, 2532, 460)), // 390x844 @3x
        "iPhone14,8" | "iPhone13,4" | "iPhone14,3" => Some((1284, 2778, 458)), // 428x926 @3x (iPhone 14 Plus / d28ap)
        "iPhone15,2" | "iPhone15,4" | "iPhone16,1" => Some((1179, 2556, 460)), // 393x852 @3x
        "iPhone15,3" | "iPhone15,5" | "iPhone16,2" => Some((1290, 2796, 460)), // 430x932 @3x
        "iPad14,1" | "iPad14,2" => Some((1488, 2266, 326)),
        "AppleTV14,1" => Some((3840, 2160, 160)),
        "HomeAccessory17,1" => Some((1088, 1088, 220)),
        "Watch7,1" | "Watch7,3" => Some((352, 430, 326)),
        "Watch7,2" | "Watch7,4" => Some((396, 484, 326)),
        "Watch7,5" => Some((410, 502, 338)),
        "MacBookAir10,1" => Some((2560, 1600, 227)),
        _ => None,
    }
}

/// Format `System/Library/Caches/harmonios/identity` key-value text for a DeviceTree
/// when the model differs from the default `iPhone14,7` baseline (such as `iPhone14,8` / `d28ap`).
pub fn identity_for_device_tree(
    dt: &DtNode,
    system_version: Option<(&str, &str)>,
) -> Option<String> {
    let model = dt.prop("model").map(cstr_bytes).unwrap_or("");
    if model.is_empty() || model == "iPhone14,7" {
        return None;
    }
    let board = dt.prop("compatible").map(cstr_bytes).unwrap_or("");
    let target_type = dt.prop("target-type").map(cstr_bytes).unwrap_or("");
    let mut lines = vec![
        format!("machine={model}"),
        format!("board={board}"),
        format!("target_type={target_type}"),
    ];
    if model == "AppleTV14,1" {
        lines.push("hostname=Apple-TV".into());
    } else if model == "HomeAccessory17,1" {
        lines.push("hostname=HomeView".into());
    } else if model.starts_with("Watch") {
        lines.push("hostname=Apple-Watch".into());
    } else if model.starts_with("Mac") {
        lines.push("hostname=Mac".into());
    } else if model.starts_with("iPad") {
        lines.push("hostname=iPad".into());
    }
    if let Some((os_ver, os_build)) = system_version {
        if !os_ver.is_empty() {
            lines.push(format!("os_version={os_ver}"));
        }
        if !os_build.is_empty() {
            lines.push(format!("os_build={os_build}"));
        }
    }
    if let Some((w, h, ppi)) = builtin_panel_for_model(model) {
        lines.push(format!("panel_width={w}"));
        lines.push(format!("panel_height={h}"));
        lines.push(format!("panel_ppi={ppi}"));
    }
    let mut out = lines.join("\n");
    out.push('\n');
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_dt_prop(buf: &mut Vec<u8>, name: &str, val: &[u8], placeholder: bool) {
        let mut nb = [0u8; 32];
        let copy_len = name.len().min(31);
        nb[..copy_len].copy_from_slice(&name.as_bytes()[..copy_len]);
        buf.extend_from_slice(&nb);
        let mut len = val.len() as u32;
        if placeholder {
            len |= 0x8000_0000;
        }
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(val);
        while (buf.len() & 3) != 0 {
            buf.push(0);
        }
    }

    #[test]
    fn os_serialize_binary_and_xml_round_trip() {
        let val = OsValue::dict(vec![
            ("IOClass", OsValue::str("IOMobileFramebufferShim")),
            ("IOMFBDisplayExternal", OsValue::Bool(false)),
            ("DisplayScale", OsValue::num32(3)),
            ("Size", OsValue::num64(128 << 30)),
            ("Raw", OsValue::data(vec![1, 2, 3, 4, 5])),
            (
                "Roles",
                OsValue::Array(vec![OsValue::str("System"), OsValue::str("Data")]),
            ),
        ]);

        let bin = serialize_os_binary(&val);
        assert_eq!(&bin[..4], &[0xd3, 0, 0, 0]);
        let parsed_bin = parse_os_binary(&bin).unwrap();
        assert_eq!(parsed_bin, val);

        let xml = serialize_os_xml(&val);
        let parsed_xml = parse_os_prop(xml.as_bytes()).unwrap();
        assert_eq!(parsed_xml, val);
    }

    #[test]
    fn tv_guests_have_distinct_panels_inputs_and_volumes() {
        for (model, panel, host, tv) in [
            ("AppleTV14,1", (3840, 2160, 160), "Apple-TV", true),
            ("HomeAccessory17,1", (1088, 1088, 220), "HomeView", false),
        ] {
            let prop = |key: &str, value: &str| DtProp {
                name: key.into(), value: value.as_bytes().to_vec(), placeholder: false,
            };
            let dt = DtNode {
                props: vec![prop("model", model)],
                children: vec![DtNode {
                    props: vec![prop("name", if tv { "dispext0" } else { "disp0" })],
                    children: vec![],
                }],
            };
            let mut reg = build_registry(&dt, false);
            assert!(find_node_mut(&mut reg, "dispext0").is_none());
            let disp = find_node_mut(&mut reg, "disp0").unwrap();
            assert_eq!(disp.children.len(), 1);
            assert_eq!(disp.children[0].class, "IOMobileFramebufferShim");
            assert_eq!(find_node_mut(&mut reg, "keyboard").is_some(), tv);
            assert_eq!(find_node_mut(&mut reg, "touchscreen").is_some(), !tv);
            assert_eq!(find_node_mut(&mut reg, "Guest").is_some(), !tv);
            assert!(find_node_mut(&mut reg, "gyro").is_none());
            assert_eq!(builtin_panel_for_model(model), Some(panel));
            let id = identity_for_device_tree(&dt, Some(("test", "build"))).unwrap();
            assert!(id.contains(&format!("hostname={host}\n")));
            assert!(id.contains("os_build=build"));
        }
        assert_eq!(TvGuest::from_model("HomeAccessory17,2"), None);
    }

    #[test]
    fn builds_registry_and_identity_from_synthetic_iphone14_8_device_tree() {
        // Root node: 4 props, 4 children (`chosen`, `disp0`, `wlan`, `filesystems`)
        let mut dt_bytes = Vec::new();
        dt_bytes.extend_from_slice(&4u32.to_le_bytes());
        dt_bytes.extend_from_slice(&4u32.to_le_bytes());
        push_dt_prop(&mut dt_bytes, "name", b"device-tree\0", false);
        push_dt_prop(&mut dt_bytes, "model", b"iPhone14,8\0", false);
        push_dt_prop(&mut dt_bytes, "compatible", b"D28AP\0iPhone14,8\0AppleARM\0", false);
        push_dt_prop(&mut dt_bytes, "serial-number", &[0; 16], true);

        // Child 0: chosen (0 children)
        dt_bytes.extend_from_slice(&1u32.to_le_bytes());
        dt_bytes.extend_from_slice(&0u32.to_le_bytes());
        push_dt_prop(&mut dt_bytes, "name", b"chosen\0", false);

        // Child 1: disp0 (0 children)
        dt_bytes.extend_from_slice(&1u32.to_le_bytes());
        dt_bytes.extend_from_slice(&0u32.to_le_bytes());
        push_dt_prop(&mut dt_bytes, "name", b"disp0\0", false);

        // Child 2: wlan (should be stripped)
        dt_bytes.extend_from_slice(&1u32.to_le_bytes());
        dt_bytes.extend_from_slice(&0u32.to_le_bytes());
        push_dt_prop(&mut dt_bytes, "name", b"wlan\0", false);

        // Child 3: filesystems with `e-apfs` (should drop `e-apfs`)
        dt_bytes.extend_from_slice(&2u32.to_le_bytes());
        dt_bytes.extend_from_slice(&0u32.to_le_bytes());
        push_dt_prop(&mut dt_bytes, "name", b"filesystems\0", false);
        push_dt_prop(&mut dt_bytes, "e-apfs", b"1\0", false);

        let dt = parse_device_tree(&dt_bytes).unwrap();
        let reg = build_registry(&dt, false);
        let bin = serialize_os_binary(&reg.to_os_value());
        let decoded = RegNode::from_os_value(&parse_os_binary(&bin).unwrap()).unwrap();
        assert_eq!(decoded, reg);

        // Verify platform board name & key nodes
        assert_eq!(decoded.children[0].name, "D28AP");
        let mut tree = decoded.children[1].clone();
        assert!(find_node_mut(&mut tree, "wlan").is_none());
        let chosen = find_node_mut(&mut tree, "chosen").unwrap();
        assert_eq!(
            dict_get(&chosen.props, "effective-production-status-ap")
                .and_then(OsValue::as_bytes),
            Some(&0u32.to_le_bytes()[..])
        );
        let disp0 = find_node_mut(&mut tree, "disp0").unwrap();
        assert_eq!(disp0.children.len(), 1);
        assert_eq!(disp0.children[0].class, "IOMobileFramebufferShim");
        let fs_node = find_node_mut(&mut tree, "filesystems").unwrap();
        assert!(dict_get(&fs_node.props, "e-apfs").is_none());

        let id_text = identity_for_device_tree(&dt, Some(("27.0", "24A437"))).unwrap();
        assert!(id_text.contains("machine=iPhone14,8"));
        assert!(id_text.contains("panel_width=1284"));
        assert!(id_text.contains("panel_height=2778"));
    }

    #[test]
    fn rejects_excessive_nesting_in_xml_binary_and_devicetree() {
        let mut xml = String::new();
        for _ in 0..80 {
            xml.push_str("<array>");
        }
        for _ in 0..80 {
            xml.push_str("</array>");
        }
        assert!(parse_os_xml(&xml).unwrap_err().contains("recursion limit"));

        let mut bin = vec![0xd3, 0, 0, 0];
        for i in 0..80u32 {
            let end = if i == 79 { S_END } else { 0 };
            bin.extend_from_slice(&(S_ARRAY | end | 1).to_le_bytes());
        }
        assert!(parse_os_binary(&bin).unwrap_err().contains("recursion limit"));

        let mut dt = Vec::new();
        for _ in 0..70 {
            dt.extend_from_slice(&0u32.to_le_bytes());
            dt.extend_from_slice(&1u32.to_le_bytes());
        }
        dt.extend_from_slice(&0u32.to_le_bytes());
        dt.extend_from_slice(&0u32.to_le_bytes());
        assert!(parse_device_tree(&dt).unwrap_err().contains("recursion limit"));
    }
}
