//! JSON exactly as Python's `json` module reads and writes it.
//!
//! The preset file is shared with the Python version, so `dumps` has to reproduce
//! `json.dumps(value, indent=2)` byte for byte, including `\uXXXX` escapes for everything
//! outside ASCII, Python's float formatting, unbounded integers and `NaN`/`Infinity`.
//! Strings are kept as UTF-16, which is what those escapes are made of.

pub type Wstr = Vec<u16>;

pub fn wstr(text: &str) -> Wstr {
    text.encode_utf16().collect()
}

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    /// The digits, as Python would print them back.
    Int(String),
    Float(f64),
    Str(Wstr),
    Array(Vec<Json>),
    /// Insertion ordered, like a Python dict.
    Object(Vec<(Wstr, Json)>),
}

impl Json {
    pub fn int(value: u32) -> Json {
        Json::Int(value.to_string())
    }

    pub fn as_object(&self) -> Option<&[(Wstr, Json)]> {
        match self {
            Json::Object(entries) => Some(entries),
            _ => None,
        }
    }

    pub fn get(&self, key: &[u16]) -> Option<&Json> {
        self.as_object()?.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn get_str(&self, key: &str) -> Option<&Json> {
        self.get(&wstr(key))
    }
}

/// `dict[key] = value`: an existing key keeps its place.
pub fn insert(entries: &mut Vec<(Wstr, Json)>, key: Wstr, value: Json) {
    match entries.iter_mut().find(|(k, _)| *k == key) {
        Some(entry) => entry.1 = value,
        None => entries.push((key, value)),
    }
}

const MAX_DEPTH: usize = 200;
/// Python refuses to convert longer integer literals.
const MAX_INT_DIGITS: usize = 4300;

#[derive(Debug)]
pub struct Invalid;

pub fn loads(text: &str) -> Result<Json, Invalid> {
    let mut parser = Parser { text: text.as_bytes(), source: text, at: 0 };
    parser.space();
    let value = parser.value(0)?;
    parser.space();
    if parser.at == parser.text.len() {
        Ok(value)
    } else {
        Err(Invalid)
    }
}

struct Parser<'a> {
    text: &'a [u8],
    source: &'a str,
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn eat(&mut self, word: &str) -> bool {
        let found = self.text[self.at..].starts_with(word.as_bytes());
        if found {
            self.at += word.len();
        }
        found
    }

    fn value(&mut self, depth: usize) -> Result<Json, Invalid> {
        if depth > MAX_DEPTH {
            return Err(Invalid);
        }
        match self.peek().ok_or(Invalid)? {
            b'"' => Ok(Json::Str(self.string()?)),
            b'{' => self.object(depth + 1),
            b'[' => self.array(depth + 1),
            _ if self.eat("null") => Ok(Json::Null),
            _ if self.eat("true") => Ok(Json::Bool(true)),
            _ if self.eat("false") => Ok(Json::Bool(false)),
            _ if self.eat("NaN") => Ok(Json::Float(f64::NAN)),
            _ if self.eat("Infinity") => Ok(Json::Float(f64::INFINITY)),
            _ if self.eat("-Infinity") => Ok(Json::Float(f64::NEG_INFINITY)),
            _ => self.number(),
        }
    }

    fn object(&mut self, depth: usize) -> Result<Json, Invalid> {
        self.at += 1;
        let mut entries = Vec::new();
        self.space();
        if self.eat("}") {
            return Ok(Json::Object(entries));
        }
        loop {
            if self.peek() != Some(b'"') {
                return Err(Invalid);
            }
            let key = self.string()?;
            self.space();
            if !self.eat(":") {
                return Err(Invalid);
            }
            self.space();
            let value = self.value(depth)?;
            insert(&mut entries, key, value);
            self.space();
            if self.eat("}") {
                return Ok(Json::Object(entries));
            }
            if !self.eat(",") {
                return Err(Invalid);
            }
            self.space();
        }
    }

    fn array(&mut self, depth: usize) -> Result<Json, Invalid> {
        self.at += 1;
        let mut items = Vec::new();
        self.space();
        if self.eat("]") {
            return Ok(Json::Array(items));
        }
        loop {
            items.push(self.value(depth)?);
            self.space();
            if self.eat("]") {
                return Ok(Json::Array(items));
            }
            if !self.eat(",") {
                return Err(Invalid);
            }
            self.space();
        }
    }

    fn string(&mut self) -> Result<Wstr, Invalid> {
        self.at += 1;
        let mut out = Vec::new();
        let mut from = self.at;
        loop {
            match self.peek().ok_or(Invalid)? {
                b'"' => {
                    out.extend(self.source[from..self.at].encode_utf16());
                    self.at += 1;
                    return Ok(out);
                }
                b'\\' => {
                    out.extend(self.source[from..self.at].encode_utf16());
                    let escape = *self.text.get(self.at + 1).ok_or(Invalid)?;
                    self.at += 2;
                    out.push(match escape {
                        b'"' => b'"' as u16,
                        b'\\' => b'\\' as u16,
                        b'/' => b'/' as u16,
                        b'b' => 8,
                        b'f' => 12,
                        b'n' => b'\n' as u16,
                        b'r' => b'\r' as u16,
                        b't' => b'\t' as u16,
                        b'u' => {
                            let hex = self.text.get(self.at..self.at + 4).ok_or(Invalid)?;
                            if !hex.iter().all(u8::is_ascii_hexdigit) {
                                return Err(Invalid);
                            }
                            self.at += 4;
                            u16::from_str_radix(std::str::from_utf8(hex).unwrap(), 16).unwrap()
                        }
                        _ => return Err(Invalid),
                    });
                    from = self.at;
                }
                0..=0x1f => return Err(Invalid),
                _ => self.at += 1,
            }
        }
    }

    fn digits(&mut self) -> usize {
        let from = self.at;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        self.at - from
    }

    fn number(&mut self) -> Result<Json, Invalid> {
        let from = self.at;
        self.eat("-");
        if !self.eat("0") && self.digits() == 0 {
            return Err(Invalid);
        }
        let integer_end = self.at;
        let mut float = false;
        if self.peek() == Some(b'.') && matches!(self.text.get(self.at + 1), Some(b'0'..=b'9')) {
            self.at += 1;
            self.digits();
            float = true;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            let before = self.at;
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if self.digits() == 0 {
                self.at = before;
            } else {
                float = true;
            }
        }
        if float {
            return self.source[from..self.at].parse().map(Json::Float).map_err(|_| Invalid);
        }
        let literal = &self.source[from..integer_end];
        if literal.trim_start_matches('-').len() > MAX_INT_DIGITS {
            return Err(Invalid);
        }
        Ok(Json::Int(if literal == "-0" { "0".into() } else { literal.into() }))
    }
}

/// `json.dumps(value, indent=2)`
pub fn dumps(value: &Json) -> String {
    let mut out = String::new();
    write(&mut out, value, 0);
    out
}

fn write(out: &mut String, value: &Json, depth: usize) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(true) => out.push_str("true"),
        Json::Bool(false) => out.push_str("false"),
        Json::Int(digits) => out.push_str(digits),
        Json::Float(number) => out.push_str(&float_repr(*number)),
        Json::Str(text) => write_string(out, text),
        Json::Array(items) if items.is_empty() => out.push_str("[]"),
        Json::Object(entries) if entries.is_empty() => out.push_str("{}"),
        Json::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                newline(out, i, depth + 1);
                write(out, item, depth + 1);
            }
            close(out, depth, ']');
        }
        Json::Object(entries) => {
            out.push('{');
            for (i, (key, item)) in entries.iter().enumerate() {
                newline(out, i, depth + 1);
                write_string(out, key);
                out.push_str(": ");
                write(out, item, depth + 1);
            }
            close(out, depth, '}');
        }
    }
}

fn newline(out: &mut String, index: usize, depth: usize) {
    if index > 0 {
        out.push(',');
    }
    out.push('\n');
    out.extend(std::iter::repeat_n(' ', 2 * depth));
}

fn close(out: &mut String, depth: usize, bracket: char) {
    out.push('\n');
    out.extend(std::iter::repeat_n(' ', 2 * depth));
    out.push(bracket);
}

fn write_string(out: &mut String, text: &[u16]) {
    out.push('"');
    for &unit in text {
        match unit {
            0x22 => out.push_str("\\\""),
            0x5c => out.push_str("\\\\"),
            0x0a => out.push_str("\\n"),
            0x0d => out.push_str("\\r"),
            0x09 => out.push_str("\\t"),
            0x08 => out.push_str("\\b"),
            0x0c => out.push_str("\\f"),
            0x20..=0x7e => out.push(unit as u8 as char),
            _ => out.push_str(&format!("\\u{unit:04x}")),
        }
    }
    out.push('"');
}

/// Python's `repr(float)`, with JSON's spellings for the non-finite values.
fn float_repr(number: f64) -> String {
    if number.is_nan() {
        return "NaN".into();
    }
    if number.is_infinite() {
        return if number > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    // Shortest round-trip digits, e.g. "-1.25e-7"
    let scientific = format!("{number:e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap();
    let exponent: i32 = exponent.parse().unwrap();
    let sign = if mantissa.starts_with('-') { "-" } else { "" };
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    if !(-4..16).contains(&exponent) {
        let point = if digits.len() > 1 { "." } else { "" };
        let esign = if exponent < 0 { '-' } else { '+' };
        return format!("{sign}{}{point}{}e{esign}{:02}", &digits[..1], &digits[1..], exponent.abs());
    }
    if exponent < 0 {
        return format!("{sign}0.{}{digits}", "0".repeat((-exponent - 1) as usize));
    }
    let whole = exponent as usize + 1;
    if digits.len() > whole {
        format!("{sign}{}.{}", &digits[..whole], &digits[whole..])
    } else {
        format!("{sign}{digits}{}.0", "0".repeat(whole - digits.len()))
    }
}
