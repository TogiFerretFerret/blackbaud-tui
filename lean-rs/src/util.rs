use crate::error::{Error, Result};
use std::borrow::Cow;

/// Lookup table for valid key characters: [A-Za-z0-9_-]
static KEY_CHAR_TABLE: [bool; 256] = {
    let mut table = [false; 256];
    let mut i = 0;
    while i < 256 {
        let b = i as u8;
        table[i] = b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
        i += 1;
    }
    table
};

#[inline(always)]
pub fn is_valid_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes[0] == b'-' {
        return false;
    }
    bytes.iter().all(|&b| KEY_CHAR_TABLE[b as usize])
}

#[inline(always)]
pub fn is_valid_key_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.is_empty() || bytes[0] == b'-' || bytes[0] == b'.' {
        return false;
    }
    bytes
        .iter()
        .all(|&b| KEY_CHAR_TABLE[b as usize] || b == b'.')
}

#[inline(always)]
pub fn validate_key(key: &str) -> Result<()> {
    if !is_valid_key(key) {
        return Err(Error::custom_msg(format!(
            "Unsupported key \"{}\". Keys must match /^[\\w][\\w-]*$/.",
            key
        )));
    }
    Ok(())
}

#[inline]
pub fn is_number_str(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = if bytes[0] == b'-' { 1 } else { 0 };
    if i >= bytes.len() {
        return false;
    }

    let mut has_digits = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        has_digits = true;
        i += 1;
    }

    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            has_digits = true;
            i += 1;
        }
    }

    if !has_digits {
        return false;
    }

    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        i += 1;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return false;
        }
    }

    i == bytes.len()
}

#[inline]
pub fn needs_quoting(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() {
        return true;
    }
    if bytes.len() == 1 && matches!(bytes[0], b'T' | b'F' | b'_') {
        return true;
    }
    if bytes[0].is_ascii_whitespace() || bytes[bytes.len() - 1].is_ascii_whitespace() {
        return true;
    }
    if bytes
        .iter()
        .any(|&b| matches!(b, b'\t' | b'\n' | b'\r' | b'\\' | b'"'))
    {
        return true;
    }
    is_number_str(value)
}

#[inline]
pub fn write_escaped_scalar(out: &mut String, value: &str) {
    out.push('"');
    let mut start = 0;
    for (i, b) in value.bytes().enumerate() {
        let esc = match b {
            b'\\' => "\\\\",
            b'\n' => "\\n",
            b'"' => "\\\"",
            _ => continue,
        };
        out.push_str(&value[start..i]);
        out.push_str(esc);
        start = i + 1;
    }
    out.push_str(&value[start..]);
    out.push('"');
}

#[inline]
pub fn write_escaped_cell(out: &mut String, value: &str) {
    out.push('"');
    let mut start = 0;
    for (i, b) in value.bytes().enumerate() {
        let esc = match b {
            b'\\' => "\\\\",
            b'\n' => "\\n",
            b'"' => "\"\"",
            _ => continue,
        };
        out.push_str(&value[start..i]);
        out.push_str(esc);
        start = i + 1;
    }
    out.push_str(&value[start..]);
    out.push('"');
}

/// Zero-copy unescape for scalar strings (`\"`, `\n`, `\\`).
#[inline]
pub fn unescape_scalar<'a>(s: &'a str) -> Cow<'a, str> {
    if !s.as_bytes().contains(&b'\\') {
        return Cow::Borrowed(s);
    }
    let mut result = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => result.push('\n'),
                Some('\\') => result.push('\\'),
                Some('"') => result.push('"'),
                Some(other) => {
                    result.push('\\');
                    result.push(other);
                }
                None => result.push('\\'),
            }
        } else {
            result.push(ch);
        }
    }
    Cow::Owned(result)
}

/// Zero-copy unescape for tabular cells (`""`, `\n`, `\\`).
#[inline]
pub fn unescape_cell<'a>(s: &'a str) -> Cow<'a, str> {
    if !s.as_bytes().iter().any(|&b| b == b'\\' || b == b'"') {
        return Cow::Borrowed(s);
    }
    let mut result = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '"' && chars.peek() == Some(&'"') {
            chars.next();
            result.push('"');
        } else if ch == '\\' {
            match chars.next() {
                Some('n') => result.push('\n'),
                Some('\\') => result.push('\\'),
                Some(other) => {
                    result.push('\\');
                    result.push(other);
                }
                None => result.push('\\'),
            }
        } else {
            result.push(ch);
        }
    }
    Cow::Owned(result)
}
