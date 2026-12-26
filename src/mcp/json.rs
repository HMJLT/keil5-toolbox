//! Strict JSON shared by configuration files, stdio and HTTP. Cap both recursion
//! and the number of nodes, including on tiny but deeply nested inputs.
use super::J;
use std::collections::HashSet;
use std::str::Chars;

pub fn parse_json(input: &str) -> Option<J> {
    let mut p = Parser {
        chars: input.chars(),
        remaining: 65_536,
    };
    let value = p.value(0)?;
    p.ws();
    p.chars.as_str().is_empty().then_some(value)
}

struct Parser<'a> {
    chars: Chars<'a>,
    remaining: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.chars.clone().next()
    }

    fn consume(&mut self, c: char) -> bool {
        if self.peek() != Some(c) {
            return false;
        }
        self.chars.next();
        true
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(' ' | '\r' | '\n' | '\t')) {
            self.chars.next();
        }
    }

    fn value(&mut self, depth: usize) -> Option<J> {
        if depth > 64 {
            return None;
        }
        self.remaining = self.remaining.checked_sub(1)?;
        self.ws();
        match self.peek()? {
            '{' => {
                self.chars.next();
                let mut pairs = Vec::new();
                let mut keys = HashSet::new();
                self.ws();
                if !self.consume('}') {
                    loop {
                        self.ws();
                        let key = self.string()?;
                        if !keys.insert(key.clone()) {
                            return None;
                        }
                        self.ws();
                        if !self.consume(':') {
                            return None;
                        }
                        pairs.push((key, self.value(depth + 1)?));
                        self.ws();
                        if self.consume('}') {
                            break;
                        }
                        if !self.consume(',') {
                            return None;
                        }
                    }
                }
                Some(J::Obj(pairs))
            }
            '[' => {
                self.chars.next();
                let mut entries = Vec::new();
                self.ws();
                if !self.consume(']') {
                    loop {
                        entries.push(self.value(depth + 1)?);
                        self.ws();
                        if self.consume(']') {
                            break;
                        }
                        if !self.consume(',') {
                            return None;
                        }
                    }
                }
                Some(J::Arr(entries))
            }
            '"' => self.string().map(J::Str),
            't' => self.literal("true", J::Bool(true)),
            'f' => self.literal("false", J::Bool(false)),
            'n' => self.literal("null", J::Null),
            '-' | '0'..='9' => self.number(),
            _ => None,
        }
    }

    fn literal(&mut self, word: &str, value: J) -> Option<J> {
        word.chars().all(|c| self.consume(c)).then_some(value)
    }

    fn digits(&mut self) -> Option<()> {
        let start = self.chars.as_str().len();
        while matches!(self.peek(), Some('0'..='9')) {
            self.chars.next();
        }
        (start > self.chars.as_str().len()).then_some(())
    }

    fn number(&mut self) -> Option<J> {
        let start = self.chars.as_str();
        self.consume('-');
        if !self.consume('0') {
            self.digits()?;
        }
        if self.consume('.') {
            self.digits()?;
        }
        if self.consume('e') || self.consume('E') {
            if !self.consume('+') {
                self.consume('-');
            }
            self.digits()?;
        }
        let v: f64 = start[..start.len() - self.chars.as_str().len()]
            .parse()
            .ok()?;
        v.is_finite().then_some(J::Num(v))
    }

    fn hex4(&mut self) -> Option<u32> {
        let mut n = 0;
        for _ in 0..4 {
            n = 16 * n + self.chars.next()?.to_digit(16)?;
        }
        Some(n)
    }

    fn unicode_escape(&mut self) -> Option<char> {
        let n = self.hex4()?;
        if !(0xd800..=0xdbff).contains(&n) {
            return char::from_u32(n);
        }
        if !self.consume('\\') || !self.consume('u') {
            return None;
        }
        let lo = self.hex4()?;
        if !(0xdc00..=0xdfff).contains(&lo) {
            return None;
        }
        char::from_u32(0x10000 + ((n - 0xd800) << 10) + (lo - 0xdc00))
    }

    fn string(&mut self) -> Option<String> {
        if !self.consume('"') {
            return None;
        }
        let mut result = String::new();
        loop {
            result.push(match self.chars.next()? {
                '"' => return Some(result),
                '\\' => match self.chars.next()? {
                    c @ ('"' | '/' | '\\') => c,
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'u' => self.unicode_escape()?,
                    _ => return None,
                },
                c if c < ' ' => return None,
                c => c,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_one_complete_json_value() {
        for input in [
            "",
            "[",
            "[1",
            "[1,]",
            "[1 2]",
            "{",
            "{\"x\" 2}",
            "{\"x\":1",
            "{\"x\":1,}",
            "{\"x\":1,\"x\":2}",
            "\"x",
            "\"x\n\"",
            "01",
            "-.1",
            "1.",
            "1e",
            "1e500",
            "true false",
            r#""\x""#,
            r#""\uD800""#,
            r#""\uDC00""#,
            r#""\uD800\u0000""#,
            r#""\uQQQQ""#,
        ] {
            assert!(parse_json(input).is_none(), "{input}");
        }
        assert!(parse_json(&format!("{}0{}", "[".repeat(65), "]".repeat(65))).is_none());
    }

    #[test]
    fn supports_unicode_and_exponents() {
        let v = parse_json(
            r#" {"label":"中文\ud83d\udcbe","value":-1.25e+2,"list":[true,false,null]} "#,
        )
        .unwrap();
        assert_eq!(v.get("label").unwrap().as_str(), "中文💾");
        assert_eq!(v.get("value").unwrap().as_i64(), -125);
        assert_eq!(parse_json(&v.to_json()).unwrap().to_json(), v.to_json());
    }
}
