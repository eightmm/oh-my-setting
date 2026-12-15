use crate::value::V;
impl V {
    // Links compare the stored JSON types and number spellings. The ledger's
    // scalar equality also accepts booleans and equivalent decimal values.
    pub(super) fn same_id(&self, other: &V) -> bool {
        match (self, other) {
            (V::Num(a), V::Num(b)) => a == b,
            (V::Arr(a), V::Arr(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.same_id(y))
            }
            (V::Obj(a), V::Obj(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(k, v)| b.get(k).is_some_and(|x| v.same_id(x)))
            }
            _ => std::mem::discriminant(self) == std::mem::discriminant(other) && self == other,
        }
    }
    pub(super) fn parse_bundle(bytes: &[u8]) -> Result<Self, String> {
        if bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
            return Err("invalid JSON".into());
        }
        oms_context::parse_session_json(bytes)
            .map(Self::from_json)
            .map_err(|_| "invalid JSON".into())
    }
    pub(super) fn default_json(&self, ascii: bool) -> Result<String, String> {
        let raw = String::from_utf8(self.json(false).map_err(|_| "cannot encode bundle")?)
            .map_err(|_| "cannot encode bundle")?;
        let mut out = String::new();
        let mut quoted = false;
        let mut escaped = false;
        for c in raw.chars() {
            if quoted {
                if ascii && !c.is_ascii() {
                    for n in c.encode_utf16(&mut [0; 2]) {
                        out.push_str(&format!("\\u{n:04x}"));
                    }
                } else {
                    out.push(c);
                }
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    quoted = false;
                }
            } else {
                out.push(c);
                if c == '"' {
                    quoted = true;
                } else if matches!(c, ',' | ':') {
                    out.push(' ');
                }
            }
        }
        Ok(out)
    }
    pub(super) fn short(&self, limit: usize) -> V {
        match self {
            V::Str(s) => {
                let end = s
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| **b & 0xc0 != 0x80)
                    .nth(limit)
                    .map_or(s.len(), |(i, _)| i);
                V::Str(s[..end].to_vec())
            }
            V::Arr(a) => V::Arr(a.iter().take(16).map(|v| v.short(80)).collect()),
            V::Obj(_) => V::Null,
            _ => self.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::add;
    #[test]
    fn truncation_and_python_scalar_rendering() {
        for n in [0, 80, 200] {
            let value = V::from("한".repeat(n + 1));
            assert_eq!(value.short(n), V::from("한".repeat(n)));
        }
        assert_eq!(
            V::parse_bundle(br#"[true, null, {"a": "x"}]"#)
                .unwrap()
                .py(),
            "[True, None, {'a': 'x'}]"
        );
        assert_eq!(add(&"9".repeat(100), "1"), format!("1{}", "0".repeat(100)));
    }
}
