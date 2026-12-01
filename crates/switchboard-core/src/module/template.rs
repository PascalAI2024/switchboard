//! Pure byte-template parser, renderer, `expect` matcher, and reply parser.
//!
//! Templates consist of whitespace-separated tokens:
//! - Two-digit hex byte literals (e.g. `11`, `0B`, `ff`)
//! - Wildcard bytes `??` (allowed in `expect` and `error` templates only)
//! - Typed placeholders `{name:type}` or `{value:wire:type}`
//!   where `type` is one of `u8`, `u16be`, `u16le`, `u32be`, `u32le`.

use std::collections::BTreeMap;

use super::ModuleError;
use super::checksum::{self, ChecksumSpec};
use super::schema::ValueType;

/// One parsed element in a byte template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    /// Fixed literal byte.
    Byte(u8),
    /// Matches any single byte (`??` in `expect`/`error` templates).
    Wildcard,
    /// Substituted integer value encoded with `value_type`.
    Placeholder {
        name: String,
        wire: bool,
        value_type: ValueType,
    },
}

/// Parsed sequence of template tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    pub tokens: Vec<Token>,
}

impl Template {
    /// Parse a whitespace-separated byte template string.
    ///
    /// When `allow_wildcards` is `false` (for `send` templates), `??` is rejected.
    pub fn parse(raw: &str, allow_wildcards: bool) -> Result<Self, ModuleError> {
        let mut tokens = Vec::new();
        for piece in raw.split_whitespace() {
            if piece == "??" {
                if !allow_wildcards {
                    return Err(ModuleError::Template(
                        "wildcard '??' is only allowed in expect/error templates".to_owned(),
                    ));
                }
                tokens.push(Token::Wildcard);
                continue;
            }

            if let Some(inner) = piece.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                tokens.push(parse_placeholder(inner)?);
                continue;
            }

            if piece.len() == 2
                && let Ok(byte) = u8::from_str_radix(piece, 16)
            {
                tokens.push(Token::Byte(byte));
                continue;
            }

            return Err(ModuleError::Template(format!(
                "invalid template token '{piece}': expected 2-digit hex byte, '??', or '{{name:type}}'"
            )));
        }

        if tokens.is_empty() {
            return Err(ModuleError::Template("template cannot be empty".to_owned()));
        }

        Ok(Self { tokens })
    }

    /// Exact unpadded byte length produced by this template.
    pub fn byte_len(&self) -> usize {
        self.tokens
            .iter()
            .map(|tok| match tok {
                Token::Byte(_) | Token::Wildcard => 1,
                Token::Placeholder { value_type, .. } => value_type.byte_len(),
            })
            .sum()
    }

    /// Iterate over all placeholders declared in this template.
    pub fn placeholders(&self) -> impl Iterator<Item = (&str, bool, ValueType)> {
        self.tokens.iter().filter_map(|tok| match tok {
            Token::Placeholder {
                name,
                wire,
                value_type,
            } => Some((name.as_str(), *wire, *value_type)),
            Token::Byte(_) | Token::Wildcard => None,
        })
    }
}

fn parse_placeholder(inner: &str) -> Result<Token, ModuleError> {
    let parts: Vec<&str> = inner.split(':').collect();
    match parts.as_slice() {
        [name, ty] => {
            validate_var_name(name)?;
            let value_type = ValueType::parse_name(ty).ok_or_else(|| {
                ModuleError::Template(format!(
                    "unknown placeholder type '{ty}' in '{{{inner}}}' (expected u8, u16be, u16le, u32be, u32le)"
                ))
            })?;
            Ok(Token::Placeholder {
                name: (*name).to_owned(),
                wire: false,
                value_type,
            })
        }
        [name, "wire", ty] => {
            if *name != "value" {
                return Err(ModuleError::Template(format!(
                    "':wire:' modifier is only supported on 'value', got '{{{inner}}}'"
                )));
            }
            let value_type = ValueType::parse_name(ty).ok_or_else(|| {
                ModuleError::Template(format!(
                    "unknown placeholder type '{ty}' in '{{{inner}}}' (expected u8, u16be, u16le, u32be, u32le)"
                ))
            })?;
            Ok(Token::Placeholder {
                name: "value".to_owned(),
                wire: true,
                value_type,
            })
        }
        _ => Err(ModuleError::Template(format!(
            "invalid placeholder '{{{inner}}}': expected '{{name:type}}' or '{{value:wire:type}}'"
        ))),
    }
}

fn validate_var_name(name: &str) -> Result<(), ModuleError> {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Err(ModuleError::Template(
            "placeholder name cannot be empty".to_owned(),
        ));
    };
    if !first.is_ascii_lowercase()
        || !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return Err(ModuleError::Template(format!(
            "invalid placeholder name '{name}': must match [a-z][a-z0-9_]*"
        )));
    }
    Ok(())
}

/// Pure template renderer: resolves variables, zero-pads to `report_length`, and
/// optionally writes a checksum.
pub fn render(
    template: &str,
    vars: &BTreeMap<String, i64>,
    report_length: usize,
    checksum_spec: Option<&ChecksumSpec>,
) -> Result<Vec<u8>, ModuleError> {
    render_with_wire(template, vars, None, report_length, checksum_spec)
}

/// Pure template renderer supporting `{value:wire:type}` in addition to regular variables.
pub fn render_with_wire(
    template: &str,
    vars: &BTreeMap<String, i64>,
    wire_value: Option<i64>,
    report_length: usize,
    checksum_spec: Option<&ChecksumSpec>,
) -> Result<Vec<u8>, ModuleError> {
    let parsed = Template::parse(template, false)?;
    let raw_len = parsed.byte_len();
    if raw_len > report_length {
        return Err(ModuleError::Template(format!(
            "rendered template length {raw_len} exceeds report_length {report_length}"
        )));
    }

    let mut out = Vec::with_capacity(report_length);
    for token in &parsed.tokens {
        match token {
            Token::Byte(b) => out.push(*b),
            Token::Wildcard => {
                return Err(ModuleError::Template(
                    "wildcard '??' cannot appear in send template".to_owned(),
                ));
            }
            Token::Placeholder {
                name,
                wire,
                value_type,
            } => {
                let val = resolve_placeholder(name, *wire, vars, wire_value)?;
                value_type.encode(val, &mut out)?;
            }
        }
    }

    out.resize(report_length, 0);

    if let Some(spec) = checksum_spec {
        checksum::apply(&mut out, spec)?;
    }

    Ok(out)
}

/// Render an `expect` or `error` prefix template into a matcher pattern (`None` = `??` wildcard).
pub fn render_expect(
    template: &str,
    vars: &BTreeMap<String, i64>,
    wire_value: Option<i64>,
) -> Result<Vec<Option<u8>>, ModuleError> {
    let parsed = Template::parse(template, true)?;
    let mut pattern = Vec::with_capacity(parsed.byte_len());
    let mut scratch = Vec::with_capacity(4);

    for token in &parsed.tokens {
        match token {
            Token::Byte(b) => pattern.push(Some(*b)),
            Token::Wildcard => pattern.push(None),
            Token::Placeholder {
                name,
                wire,
                value_type,
            } => {
                let val = resolve_placeholder(name, *wire, vars, wire_value)?;
                scratch.clear();
                value_type.encode(val, &mut scratch)?;
                for &b in &scratch {
                    pattern.push(Some(b));
                }
            }
        }
    }

    Ok(pattern)
}

/// Check whether `reply` starts with `pattern`, where `None` matches any byte.
pub fn matches_expect(reply: &[u8], pattern: &[Option<u8>]) -> bool {
    if reply.len() < pattern.len() {
        return false;
    }
    pattern
        .iter()
        .enumerate()
        .all(|(idx, expected)| expected.is_none_or(|b| reply[idx] == b))
}

/// Extract an integer of `value_type` starting at `offset` in `reply`.
pub fn parse_reply_value(
    reply: &[u8],
    offset: usize,
    value_type: ValueType,
) -> Result<i64, ModuleError> {
    let end = offset
        .checked_add(value_type.byte_len())
        .ok_or_else(|| ModuleError::ParseReply(format!("parse offset {offset} overflows usize")))?;
    if end > reply.len() {
        return Err(ModuleError::ParseReply(format!(
            "reply length {} too short for {value_type:?} at offset {offset}",
            reply.len()
        )));
    }
    value_type.decode(&reply[offset..end])
}

fn resolve_placeholder(
    name: &str,
    wire: bool,
    vars: &BTreeMap<String, i64>,
    wire_value: Option<i64>,
) -> Result<i64, ModuleError> {
    if wire {
        wire_value.ok_or_else(|| {
            ModuleError::Template("'{value:wire:...}' used without a wire value".to_owned())
        })
    } else {
        vars.get(name)
            .copied()
            .ok_or_else(|| ModuleError::UnknownVariable(name.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::module::checksum::ChecksumAlgo;

    #[test]
    fn renders_all_integer_types_and_zero_pads() {
        let mut vars = BTreeMap::new();
        vars.insert("a".to_owned(), 0x12);
        vars.insert("b".to_owned(), 0x1234);
        vars.insert("c".to_owned(), 0x5678);
        vars.insert("d".to_owned(), 0x0102_0304);
        vars.insert("e".to_owned(), 0x0506_0708);

        let bytes = render(
            "AA {a:u8} {b:u16be} {c:u16le} {d:u32be} {e:u32le}",
            &vars,
            16,
            None,
        )
        .unwrap();

        assert_eq!(
            bytes,
            vec![
                0xAA, 0x12, 0x12, 0x34, 0x78, 0x56, 0x01, 0x02, 0x03, 0x04, 0x08, 0x07, 0x06, 0x05,
                0x00, 0x00,
            ]
        );
    }

    #[test]
    fn renders_wire_placeholder_and_checksum() {
        let vars = BTreeMap::from([("dev".to_owned(), 1), ("feat".to_owned(), 0x0B)]);
        let cs = ChecksumSpec {
            algo: ChecksumAlgo::Xor8,
            range: [0, 5],
            at: 5,
        };
        let bytes = render_with_wire(
            "11 {dev:u8} {feat:u8} 2B {value:wire:u8}",
            &vars,
            Some(2),
            8,
            Some(&cs),
        )
        .unwrap();
        // 0x11 ^ 0x01 ^ 0x0B ^ 0x2B ^ 0x02 = 0x32
        assert_eq!(bytes, vec![0x11, 0x01, 0x0B, 0x2B, 0x02, 0x32, 0x00, 0x00]);
    }

    #[test]
    fn rejects_wildcards_in_send_and_accepts_in_expect() {
        let vars = BTreeMap::from([("dev".to_owned(), 1)]);
        assert!(render("11 ?? 00", &vars, 20, None).is_err());

        let pat = render_expect("11 {dev:u8} ?? 2B", &vars, None).unwrap();
        assert_eq!(pat, vec![Some(0x11), Some(0x01), None, Some(0x2B)]);
        assert!(matches_expect(&[0x11, 0x01, 0x07, 0x2B, 0x00], &pat));
        assert!(matches_expect(&[0x11, 0x01, 0x99, 0x2B], &pat));
        assert!(!matches_expect(&[0x11, 0x01, 0x07, 0x3B], &pat));
        assert!(!matches_expect(&[0x11, 0x01, 0x07], &pat));
    }

    #[test]
    fn parses_reply_values() {
        let frame = [0x11, 0x01, 0x07, 0x2B, 0x00, 0x06, 0x40, 0x00];
        assert_eq!(
            parse_reply_value(&frame, 5, ValueType::U16be).unwrap(),
            1600
        );
        assert_eq!(parse_reply_value(&frame, 2, ValueType::U8).unwrap(), 7);
        assert!(parse_reply_value(&frame, 7, ValueType::U16be).is_err());
    }
}
