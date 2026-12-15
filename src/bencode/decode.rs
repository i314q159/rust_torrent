use std::collections::{BTreeMap, BTreeSet};

use super::{BencodeError, MAX_DEPTH, Value};

/// 解码一个完整的 bencode 值；输入末尾有多余数据时报错。
pub fn decode(input: &[u8]) -> Result<Value, BencodeError> {
    let mut parser = Parser { input, pos: 0 };
    let value = parser.value(0)?;
    if parser.pos != input.len() {
        return Err(BencodeError::TrailingData(parser.pos));
    }
    Ok(value)
}

/// 解码输入前缀中的一个 bencode 值，返回该值与消耗的字节数（允许尾部剩余数据）。
pub fn decode_prefix(input: &[u8]) -> Result<(Value, usize), BencodeError> {
    let mut parser = Parser { input, pos: 0 };
    let value = parser.value(0)?;
    Ok((value, parser.pos))
}

struct Parser<'a> {
    input: &'a [u8],
    pos: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.input.get(self.pos).copied()
    }

    fn value(&mut self, depth: usize) -> Result<Value, BencodeError> {
        if depth > MAX_DEPTH {
            return Err(BencodeError::DepthLimit {
                offset: self.pos,
                limit: MAX_DEPTH,
            });
        }
        match self.peek() {
            None => Err(BencodeError::UnexpectedEof(self.pos)),
            Some(b'i') => self.integer(),
            Some(b'l') => self.list(depth),
            Some(b'd') => self.dict(depth),
            Some(b'0'..=b'9') => self.byte_string().map(Value::Bytes),
            Some(_) => Err(BencodeError::Invalid(self.pos, "unexpected token")),
        }
    }

    fn integer(&mut self) -> Result<Value, BencodeError> {
        let start = self.pos;
        self.pos += 1; // 'i'
        let body_start = self.pos;
        loop {
            match self.peek() {
                None => return Err(BencodeError::UnexpectedEof(self.pos)),
                Some(b'e') => break,
                Some(_) => self.pos += 1,
            }
        }
        let body = &self.input[body_start..self.pos];
        self.pos += 1; // 'e'
        parse_int_body(body)
            .map(Value::Int)
            .ok_or(BencodeError::Invalid(start, "invalid integer"))
    }

    fn byte_string(&mut self) -> Result<Vec<u8>, BencodeError> {
        let start = self.pos;
        let mut len: usize = 0;
        let mut saw_digit = false;
        loop {
            match self.peek() {
                None => return Err(BencodeError::UnexpectedEof(self.pos)),
                Some(b':') => break,
                Some(b @ b'0'..=b'9') => {
                    saw_digit = true;
                    len = len
                        .checked_mul(10)
                        .and_then(|v| v.checked_add(usize::from(b - b'0')))
                        .ok_or(BencodeError::Invalid(start, "string length overflow"))?;
                    self.pos += 1;
                }
                Some(_) => return Err(BencodeError::Invalid(start, "invalid string length")),
            }
        }
        if !saw_digit {
            return Err(BencodeError::Invalid(start, "missing string length"));
        }
        let digits = &self.input[start..self.pos];
        if digits.len() > 1 && digits[0] == b'0' {
            return Err(BencodeError::Invalid(
                start,
                "leading zero in string length",
            ));
        }
        self.pos += 1; // ':'
        let end = self
            .pos
            .checked_add(len)
            .ok_or(BencodeError::Invalid(start, "string length overflow"))?;
        if end > self.input.len() {
            return Err(BencodeError::UnexpectedEof(self.input.len()));
        }
        let bytes = self.input[self.pos..end].to_vec();
        self.pos = end;
        Ok(bytes)
    }

    fn list(&mut self, depth: usize) -> Result<Value, BencodeError> {
        self.pos += 1; // 'l'
        let mut items = Vec::new();
        loop {
            match self.peek() {
                None => return Err(BencodeError::UnexpectedEof(self.pos)),
                Some(b'e') => {
                    self.pos += 1;
                    return Ok(Value::List(items));
                }
                Some(_) => items.push(self.value(depth + 1)?),
            }
        }
    }

    fn dict(&mut self, depth: usize) -> Result<Value, BencodeError> {
        self.pos += 1; // 'd'
        let mut map = BTreeMap::new();
        loop {
            match self.peek() {
                None => return Err(BencodeError::UnexpectedEof(self.pos)),
                Some(b'e') => {
                    self.pos += 1;
                    return Ok(Value::Dict(map));
                }
                Some(b'0'..=b'9') => {
                    let key_start = self.pos;
                    let key = self.byte_string()?;
                    if map.contains_key(&key) {
                        return Err(BencodeError::DuplicateKey(key_start));
                    }
                    let value = self.value(depth + 1)?;
                    map.insert(key, value);
                }
                Some(_) => return Err(BencodeError::Invalid(self.pos, "invalid dictionary key")),
            }
        }
    }
}

fn parse_int_body(body: &[u8]) -> Option<i64> {
    let digits = if body.first() == Some(&b'-') {
        &body[1..]
    } else {
        body
    };
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    if digits.len() > 1 && digits[0] == b'0' {
        return None;
    }
    if body.first() == Some(&b'-') && digits == b"0" {
        return None;
    }
    std::str::from_utf8(body).ok()?.parse::<i64>().ok()
}

/// 返回顶层字典中 `key` 对应值的原始字节切片（用于计算 info hash）。
/// 同时完整校验顶层字典的结构、重复键与尾部数据。
pub fn raw_dict_value<'a>(
    input: &'a [u8],
    key: &[u8],
) -> Result<Option<&'a [u8]>, BencodeError> {
    let mut parser = Parser { input, pos: 0 };
    if parser.peek() != Some(b'd') {
        return Err(BencodeError::Invalid(0, "top-level value is not a dictionary"));
    }
    parser.pos += 1; // 'd'
    let mut found: Option<(usize, usize)> = None;
    let mut seen: BTreeSet<Vec<u8>> = BTreeSet::new();
    loop {
        match parser.peek() {
            None => return Err(BencodeError::UnexpectedEof(parser.pos)),
            Some(b'e') => {
                parser.pos += 1;
                break;
            }
            Some(b'0'..=b'9') => {
                let key_start = parser.pos;
                let entry_key = parser.byte_string()?;
                let is_target = entry_key == key;
                if !seen.insert(entry_key) {
                    return Err(BencodeError::DuplicateKey(key_start));
                }
                let value_start = parser.pos;
                let _ = parser.value(1)?;
                let value_end = parser.pos;
                if is_target {
                    found = Some((value_start, value_end));
                }
            }
            Some(_) => return Err(BencodeError::Invalid(parser.pos, "invalid dictionary key")),
        }
    }
    if parser.pos != input.len() {
        return Err(BencodeError::TrailingData(parser.pos));
    }
    Ok(found.map(|(start, end)| &input[start..end]))
}
