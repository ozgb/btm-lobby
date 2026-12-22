//! A strict JSON reader for the mod manifest (RFC 8259): objects keep their key order, and a key held twice is an error.
//! From btm's core/src/mods/json.rs at dc86f11, so that the lobby reads exactly what btm does.

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    /// A number as its text, so that a fraction or an exponent can be told from an integer.
    Num(String),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

/// Why a text is not one JSON value: the duplicate key, when that is the cause.
#[derive(Debug, PartialEq)]
pub enum JsonError {
    Syntax,
    Duplicate(String),
}

impl Json {
    /// The integer a number is, when it has no fraction and no exponent and fits an i64.
    pub fn int(&self) -> Option<i64> {
        match self {
            Json::Num(t) if !t.contains(['.', 'e', 'E']) => t.parse().ok(),
            _ => None,
        }
    }
}

pub fn parse(bytes: &[u8]) -> Result<Json, JsonError> {
    if bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
        return Err(JsonError::Syntax);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| JsonError::Syntax)?;
    let mut p = Parser {
        b: text.as_bytes(),
        i: 0,
        depth: 0,
    };
    p.ws();
    let v = p.value()?;
    p.ws();
    if p.i != p.b.len() {
        return Err(JsonError::Syntax);
    }
    Ok(v)
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
    depth: u32,
}

const MAX_DEPTH: u32 = 64;

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn eat(&mut self, c: u8) -> Result<(), JsonError> {
        if self.peek() == Some(c) {
            self.i += 1;
            Ok(())
        } else {
            Err(JsonError::Syntax)
        }
    }

    fn lit(&mut self, word: &[u8], v: Json) -> Result<Json, JsonError> {
        if self.b.get(self.i..self.i + word.len()) == Some(word) {
            self.i += word.len();
            Ok(v)
        } else {
            Err(JsonError::Syntax)
        }
    }

    fn value(&mut self) -> Result<Json, JsonError> {
        match self.peek().ok_or(JsonError::Syntax)? {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => Ok(Json::Str(self.string()?)),
            b't' => self.lit(b"true", Json::Bool(true)),
            b'f' => self.lit(b"false", Json::Bool(false)),
            b'n' => self.lit(b"null", Json::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err(JsonError::Syntax),
        }
    }

    fn nest(&mut self) -> Result<(), JsonError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(JsonError::Syntax);
        }
        Ok(())
    }

    fn object(&mut self) -> Result<Json, JsonError> {
        self.nest()?;
        self.eat(b'{')?;
        let mut out: Vec<(String, Json)> = Vec::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.i += 1;
            self.depth -= 1;
            return Ok(Json::Obj(out));
        }
        loop {
            self.ws();
            let k = self.string()?;
            self.ws();
            self.eat(b':')?;
            self.ws();
            let v = self.value()?;
            if out.iter().any(|(e, _)| *e == k) {
                return Err(JsonError::Duplicate(k));
            }
            out.push((k, v));
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    self.depth -= 1;
                    return Ok(Json::Obj(out));
                }
                _ => return Err(JsonError::Syntax),
            }
        }
    }

    fn array(&mut self) -> Result<Json, JsonError> {
        self.nest()?;
        self.eat(b'[')?;
        let mut out = Vec::new();
        self.ws();
        if self.peek() == Some(b']') {
            self.i += 1;
            self.depth -= 1;
            return Ok(Json::Arr(out));
        }
        loop {
            self.ws();
            out.push(self.value()?);
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    self.depth -= 1;
                    return Ok(Json::Arr(out));
                }
                _ => return Err(JsonError::Syntax),
            }
        }
    }

    fn number(&mut self) -> Result<Json, JsonError> {
        let start = self.i;
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        match self.peek() {
            Some(b'0') => self.i += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.i += 1;
                }
            }
            _ => return Err(JsonError::Syntax),
        }
        if self.peek() == Some(b'.') {
            self.i += 1;
            self.digits()?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            self.digits()?;
        }
        let t = std::str::from_utf8(&self.b[start..self.i]).map_err(|_| JsonError::Syntax)?;
        Ok(Json::Num(t.to_string()))
    }

    fn digits(&mut self) -> Result<(), JsonError> {
        let s = self.i;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.i += 1;
        }
        if self.i == s {
            Err(JsonError::Syntax)
        } else {
            Ok(())
        }
    }

    fn hex4(&mut self) -> Result<u32, JsonError> {
        let s = self.b.get(self.i..self.i + 4).ok_or(JsonError::Syntax)?;
        if !s.iter().all(|c| c.is_ascii_hexdigit()) {
            return Err(JsonError::Syntax);
        }
        self.i += 4;
        let t = std::str::from_utf8(s).map_err(|_| JsonError::Syntax)?;
        u32::from_str_radix(t, 16).map_err(|_| JsonError::Syntax)
    }

    fn string(&mut self) -> Result<String, JsonError> {
        self.eat(b'"')?;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let c = self.peek().ok_or(JsonError::Syntax)?;
            self.i += 1;
            match c {
                b'"' => return String::from_utf8(out).map_err(|_| JsonError::Syntax),
                b'\\' => {
                    let e = self.peek().ok_or(JsonError::Syntax)?;
                    self.i += 1;
                    let ch = match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => char::from(8),
                        b'f' => char::from(12),
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let hi = self.hex4()?;
                            let cp = if (0xd800..0xdc00).contains(&hi) {
                                if self.b.get(self.i) != Some(&b'\\')
                                    || self.b.get(self.i + 1) != Some(&b'u')
                                {
                                    return Err(JsonError::Syntax);
                                }
                                self.i += 2;
                                let lo = self.hex4()?;
                                if !(0xdc00..0xe000).contains(&lo) {
                                    return Err(JsonError::Syntax);
                                }
                                0x10000 + ((hi - 0xd800) << 10) + (lo - 0xdc00)
                            } else if (0xdc00..0xe000).contains(&hi) {
                                return Err(JsonError::Syntax);
                            } else {
                                hi
                            };
                            char::from_u32(cp).ok_or(JsonError::Syntax)?
                        }
                        _ => return Err(JsonError::Syntax),
                    };
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                0..=0x1f => return Err(JsonError::Syntax),
                _ => out.push(c),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn objects_keep_their_order_and_refuse_a_key_twice() {
        let v = parse(br#"{"b": 1, "a": [true, null, "x\u00e9"]}"#).unwrap();
        let Json::Obj(o) = v else { panic!() };
        assert_eq!(o[0].0, "b");
        assert_eq!(
            o[1].1,
            Json::Arr(vec![
                Json::Bool(true),
                Json::Null,
                Json::Str("x\u{e9}".into())
            ])
        );
        assert_eq!(
            parse(br#"{"a": 1, "a": 2}"#),
            Err(JsonError::Duplicate("a".into()))
        );
        assert_eq!(
            parse(br#"{"o": {"k": 1, "k": 1}}"#),
            Err(JsonError::Duplicate("k".into()))
        );
    }

    #[test]
    fn numbers_keep_their_text() {
        assert_eq!(parse(b"12").unwrap().int(), Some(12));
        assert_eq!(parse(b"-0").unwrap().int(), Some(0));
        assert_eq!(parse(b"1.0").unwrap().int(), None);
        assert_eq!(parse(b"1e2").unwrap().int(), None);
        assert!(parse(b"01").is_err());
        assert!(parse(b"+1").is_err());
    }

    #[test]
    fn what_is_not_json_is_refused() {
        let surrogate = br#""\ud800""#;
        for t in [
            &b"\xef\xbb\xbf{}"[..],
            b"{",
            b"{} x",
            b"{'a': 1}",
            b"[1,]",
            b"\"\x01\"",
            &surrogate[..],
            b"\xff",
        ] {
            assert_eq!(
                parse(t),
                Err(JsonError::Syntax),
                "{:?}",
                String::from_utf8_lossy(t)
            );
        }
    }
}
