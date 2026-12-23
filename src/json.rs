use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<Value>),
    Obj(BTreeMap<String, Value>),
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Obj(m) => m.get(key),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Parser<'a> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }
    fn value(&mut self) -> Result<Value, String> {
        self.ws();
        match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => Ok(Value::Str(self.string()?)),
            Some(b't') => self.literal("true", Value::Bool(true)),
            Some(b'f') => self.literal("false", Value::Bool(false)),
            Some(b'n') => self.literal("null", Value::Null),
            Some(c) if c == b'-' || c.is_ascii_digit() => self.number(),
            other => Err(format!("unexpected byte {other:?} at offset {}", self.i)),
        }
    }
    fn literal(&mut self, word: &str, v: Value) -> Result<Value, String> {
        if self.b[self.i..].starts_with(word.as_bytes()) {
            self.i += word.len();
            Ok(v)
        } else {
            Err(format!("bad literal at {}", self.i))
        }
    }
    fn number(&mut self) -> Result<Value, String> {
        let start = self.i;
        while matches!(self.peek(), Some(b) if b.is_ascii_digit() || matches!(b, b'-' | b'+' | b'.' | b'e' | b'E')) {
            self.i += 1;
        }
        Ok(Value::Num(String::from_utf8_lossy(&self.b[start..self.i]).into_owned()))
    }
    fn string(&mut self) -> Result<String, String> {
        // assumes opening quote
        self.i += 1;
        let mut out = String::new();
        while let Some(c) = self.peek() {
            self.i += 1;
            match c {
                b'"' => return Ok(out),
                b'\\' => match self.peek() {
                    Some(b'"') => { self.i += 1; out.push('"'); }
                    Some(b'\\') => { self.i += 1; out.push('\\'); }
                    Some(b'/') => { self.i += 1; out.push('/'); }
                    Some(b'n') => { self.i += 1; out.push('\n'); }
                    Some(b't') => { self.i += 1; out.push('\t'); }
                    Some(b'r') => { self.i += 1; out.push('\r'); }
                    Some(b'u') => {
                        self.i += 1;
                        let hex: String = self.b[self.i..self.i.saturating_add(4)].iter().take(4).map(|&x| x as char).collect();
                        self.i += 4;
                        let cp = u32::from_str_radix(&hex, 16).map_err(|e| e.to_string())?;
                        out.push(char::from_u32(cp).unwrap_or('\u{fffd}'));
                    }
                    other => return Err(format!("bad escape {other:?}")),
                },
                _ => {
                    // consume utf8 sequence
                    let start = self.i - 1;
                    let len = if c >= 0xF0 { 4 } else if c >= 0xE0 { 3 } else if c >= 0xC0 { 2 } else { 1 };
                    self.i = start + len;
                    out.push_str(std::str::from_utf8(&self.b[start..self.i]).unwrap_or(""));
                }
            }
        }
        Err("unterminated string".into())
    }
    fn array(&mut self) -> Result<Value, String> {
        self.i += 1;
        let mut v = Vec::new();
        self.ws();
        if self.peek() == Some(b']') { self.i += 1; return Ok(Value::Arr(v)); }
        loop {
            v.push(self.value()?);
            self.ws();
            match self.peek() {
                Some(b',') => { self.i += 1; }
                Some(b']') => { self.i += 1; return Ok(Value::Arr(v)); }
                other => return Err(format!("expected , or ] got {other:?}")),
            }
        }
    }
    fn object(&mut self) -> Result<Value, String> {
        self.i += 1;
        let mut m = BTreeMap::new();
        self.ws();
        if self.peek() == Some(b'}') { self.i += 1; return Ok(Value::Obj(m)); }
        loop {
            self.ws();
            if self.peek() != Some(b'"') { return Err("expected object key".into()); }
            let k = self.string()?;
            self.ws();
            if self.peek() != Some(b':') { return Err("expected :".into()); }
            self.i += 1;
            let v = self.value()?;
            m.insert(k, v);
            self.ws();
            match self.peek() {
                Some(b',') => { self.i += 1; }
                Some(b'}') => { self.i += 1; return Ok(Value::Obj(m)); }
                other => return Err(format!("expected , or }} got {other:?}")),
            }
        }
    }
}

pub fn parse_json(text: &str) -> Result<Value, String> {
    let mut p = Parser { b: text.as_bytes(), i: 0 };
    let v = p.value()?;
    p.ws();
    if p.i != p.b.len() { return Err("trailing data after JSON".into()); }
    Ok(v)
}

/// Locked revisions by root input name, resolved only through nodes.root.inputs.
pub fn locked_revisions(lock_text: &str) -> Result<BTreeMap<String, String>, String> {
    let root = parse_json(lock_text)?;
    let nodes = root.get("nodes").ok_or("flake.lock: no nodes")?;
    let root_node = nodes.get("root").ok_or("flake.lock: no root node")?;
    let inputs = root_node.get("inputs").ok_or("flake.lock: root has no inputs")?;
    let mut out = BTreeMap::new();
    if let Value::Obj(map) = inputs {
        for (name, node_key) in map {
            if let Some(key) = node_key.as_str() {
                if let Some(node) = nodes.get(key) {
                    if let Some(rev) = node.get("locked").and_then(|l| l.get("rev")).and_then(Value::as_str) {
                        out.insert(name.clone(), rev.to_string());
                    }
                }
            }
        }
    }
    Ok(out)
}

pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lock_root_mapping_is_authoritative() {
        let lock = r#"{"nodes":{"root":{"inputs":{"nixpkgs":"nixpkgs_3"}},"nixpkgs_3":{"locked":{"rev":"2efa67fd26b6df417c33e4603185c701f260dd83"}},"nixpkgs":{"locked":{"rev":"WRONG"}}}}"#;
        let m = locked_revisions(lock).unwrap();
        assert_eq!(m.get("nixpkgs").unwrap(), "2efa67fd26b6df417c33e4603185c701f260dd83");
    }
    #[test]
    fn json_roundtrip_shapes() {
        let v = parse_json(r#"{"a":[1,"x",{"b":null}],"c":true}"#).unwrap();
        assert_eq!(v.get("a").unwrap().as_str(), None);
        assert_eq!(v.get("c").unwrap(), &Value::Bool(true));
    }
}
