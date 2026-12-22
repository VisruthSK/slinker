//! The value an R string literal denotes.

use std::iter::Peekable;
use std::str::Chars;

use aether_syntax::RStringValue;

/// The string `literal` evaluates to. `None` when R would reject the literal,
/// or when its value depends on the encoding of the session, as `"\xe9"` does.
pub fn string_value(literal: &RStringValue) -> Option<String> {
    let content = literal.inner_string_text().ok()?;
    let is_raw = literal
        .value()
        .ok()?
        .text_trimmed()
        .starts_with(['r', 'R']);
    if is_raw {
        return Some(content.to_string());
    }
    decode(&content.to_string(), true)
}

/// The name a backtick-quoted identifier with this content denotes. R allows the
/// escapes of a string here, except for the unicode ones.
pub(crate) fn decode_name(content: &str) -> Option<String> {
    decode(content, false)
}

fn decode(content: &str, allows_unicode_escapes: bool) -> Option<String> {
    let mut characters = content.chars().peekable();
    let mut decoded = String::with_capacity(content.len());
    let mut has_byte_escape = false;
    let mut has_unicode_escape = false;

    while let Some(character) = characters.next() {
        if character != '\\' {
            decoded.push(character);
            continue;
        }
        let value = match characters.next()? {
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'b' => '\u{0008}',
            'f' => '\u{000c}',
            'a' => '\u{0007}',
            'v' => '\u{000b}',
            same @ ('\\' | '\'' | '"' | '`' | ' ' | '\n') => same,
            'x' => {
                has_byte_escape = true;
                ascii(digits(&mut characters, 16, 2)?.0)?
            },
            first @ '0'..='7' => {
                has_byte_escape = true;
                let rest = digits(&mut characters, 8, 2);
                let first = first.to_digit(8)?;
                ascii(rest.map_or(first, |(value, count)| first * 8u32.pow(count) + value))?
            },
            'u' if allows_unicode_escapes => {
                has_unicode_escape = true;
                unicode(&mut characters, 4)?
            },
            'U' if allows_unicode_escapes => {
                has_unicode_escape = true;
                unicode(&mut characters, 8)?
            },
            _ => return None,
        };
        // R rejects an embedded nul.
        if value == '\0' {
            return None;
        }
        decoded.push(value);
    }

    // R rejects a literal that mixes the two kinds.
    (!(has_byte_escape && has_unicode_escape)).then_some(decoded)
}

/// A code point given by up to `max` hex digits, optionally in braces.
fn unicode(characters: &mut Peekable<Chars>, max: u32) -> Option<char> {
    let in_braces = characters.next_if_eq(&'{').is_some();
    let (value, _) = digits(characters, 16, max)?;
    if in_braces {
        characters.next_if_eq(&'}')?;
    }
    char::from_u32(value)
}

/// The value and count of up to `max` digits. `None` when there are none.
fn digits(characters: &mut Peekable<Chars>, radix: u32, max: u32) -> Option<(u32, u32)> {
    let mut value = 0;
    let mut count = 0;
    while count < max {
        let Some(digit) = characters.peek().and_then(|next| next.to_digit(radix)) else {
            break;
        };
        characters.next();
        value = value * radix + digit;
        count += 1;
    }
    (count > 0).then_some((value, count))
}

/// Larger byte values are characters only in some encodings.
fn ascii(value: u32) -> Option<char> {
    char::from_u32(value).filter(char::is_ascii)
}
