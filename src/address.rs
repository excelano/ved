// ed-style address parsing and resolution.
//
// Every ed command can be prefixed by an address or an address
// range. This module turns the front of a command string into a
// `Spec` (the parsed-but-unresolved form), and resolves a `Spec`
// against a `Buffer` to produce a concrete `Range` of 1-indexed
// line numbers.
//
// Address forms recognized:
//   5         absolute line number
//   .         current line
//   $         last line
//   +3        current + 3
//   -1        current - 1
//   ,         shorthand for 1,$  (whole buffer)
//   ;         shorthand for .,$  (current to end)
//   2,4       a range from line 2 to line 4
//   .,+5      from current to current+5
//   /foo/     next line matching foo, searching forward with wraparound
//   ?foo?     next line matching foo, searching backward with wraparound
//   // or ??  the same searches with the last pattern used
//
// Any address can be followed by offsets, which add up: $-5, 5-3, /foo/+1,
// 1+2-1. A bare + or - is one line, and a number with no sign is added,
// so `/foo/ 2` is two lines past the match.
//
// Author: David M. Anderson
// Built with AI assistance (Claude, Anthropic)

use crate::bre;
use crate::buffer::Buffer;
use std::str::FromStr;

#[derive(Clone)]
pub struct Address {
    base: Base,
    offset: isize,
}

#[derive(Clone)]
enum Base {
    Number(usize),
    /// The first line, or 0 in an empty buffer: what `,` starts from.
    First,
    Current,
    Last,
    Search {
        pattern: Vec<u8>,
        forward: bool,
    },
}

impl From<Base> for Address {
    fn from(base: Base) -> Self {
        Address { base, offset: 0 }
    }
}

pub struct Spec {
    pub start: Option<Address>,
    pub end: Option<Address>,
}

pub struct Range {
    pub start: usize, // 1-indexed, inclusive
    pub end: usize,   // 1-indexed, inclusive
}

impl Spec {
    /// Parse an address spec from the front of `input`. Returns the
    /// spec and the remaining string (command letter + args).
    ///
    /// This does NOT validate that the addresses are in range —
    /// that's `resolve`'s job. It just tokenizes.
    pub fn parse(input: &str) -> Result<(Spec, &str), String> {
        // Handle the two shorthand forms first since they're a
        // single character standing in for a full range.
        let bytes = input.as_bytes();
        if let Some(&first) = bytes.first() {
            if first == b',' {
                return Ok((
                    Spec {
                        start: Some(Base::First.into()),
                        end: Some(Base::Last.into()),
                    },
                    &input[1..],
                ));
            }
            if first == b';' {
                return Ok((
                    Spec {
                        start: Some(Base::Current.into()),
                        end: Some(Base::Last.into()),
                    },
                    &input[1..],
                ));
            }
        }

        // Otherwise: parse one address, then optionally a `,` and
        // a second address.
        let (start, rest) = parse_address(input)?;
        if let Some(rest) = rest.strip_prefix(',') {
            let (end, rest) = parse_address(rest)?;
            // ed allows a comma with no second address, meaning
            // "end at the last line". e.g. `5,p` = `5,$p`. Most
            // people don't use this but it's part of the language.
            let end = end.or(Some(Base::Last.into()));
            return Ok((Spec { start, end }, rest));
        }
        Ok((Spec { start, end: None }, rest))
    }

    /// True if no address was given at all. Used by commands like
    /// `w` to detect the "no spec, no buffer either" case where
    /// resolving would error but the command should still succeed
    /// (writing a 0-byte file from an empty buffer).
    pub fn is_empty(&self) -> bool {
        self.start.is_none() && self.end.is_none()
    }

    /// Resolve with current-line as the default for an omitted
    /// spec. Used by `p`, `n`, and most other commands.
    pub fn resolve(&self, buf: &mut Buffer) -> Result<Range, String> {
        self.resolve_with(buf, (Base::Current.into(), Base::Current.into()))
    }

    /// The line `a` appends after and `i` inserts before: the last
    /// address given, or the current line. 0 is allowed, meaning before
    /// the first line, and so is an empty buffer, whose current line is 0.
    pub fn resolve_target(&self, buf: &mut Buffer) -> Result<usize, String> {
        self.resolve_line(buf, Base::Current)
    }

    /// The line `=` reports: like `resolve_target`, but the last line
    /// when no address is given.
    pub fn resolve_target_or_last(&self, buf: &mut Buffer) -> Result<usize, String> {
        self.resolve_line(buf, Base::Last)
    }

    fn resolve_line(&self, buf: &mut Buffer, default: Base) -> Result<usize, String> {
        let default = default.into();
        let first = self.start.as_ref().unwrap_or(&default);
        let last = self.end.as_ref().unwrap_or(first);
        let (first, last) = (resolve_one(first, buf)?, resolve_one(last, buf)?);
        if first > buf.len() || last > buf.len() {
            return Err("invalid address".to_string());
        }
        Ok(last)
    }

    /// Resolve with the whole buffer (`1,$`) as the default for an
    /// omitted spec. Used by `w` — typing `w foo.txt` with no
    /// address writes the entire buffer, not just the current line.
    pub fn resolve_or_whole(&self, buf: &mut Buffer) -> Result<Range, String> {
        self.resolve_with(buf, (Base::Number(1).into(), Base::Last.into()))
    }

    /// Resolve with `.,.+1` as the default for an omitted spec.
    /// Used by `j` (join) — bare `j` joins the current line with
    /// the next one, matching ed.
    pub fn resolve_or_pair_with_next(&self, buf: &mut Buffer) -> Result<Range, String> {
        let next = Address {
            base: Base::Current,
            offset: 1,
        };
        self.resolve_with(buf, (Base::Current.into(), next))
    }

    fn resolve_with(&self, buf: &mut Buffer, default: (Address, Address)) -> Result<Range, String> {
        if buf.is_empty() {
            return Err("invalid address".to_string());
        }

        let (start_addr, end_addr) = match (&self.start, &self.end) {
            (None, None) => default,
            (Some(s), None) => (s.clone(), s.clone()),
            (Some(s), Some(e)) => (s.clone(), e.clone()),
            (None, Some(_)) => unreachable!("parser never produces (None, Some)"),
        };

        let start = resolve_one(&start_addr, buf)?;
        let end = resolve_one(&end_addr, buf)?;

        if start == 0 || end == 0 || start > buf.len() || end > buf.len() {
            return Err("invalid address".to_string());
        }
        if start > end {
            return Err("invalid address".to_string());
        }
        Ok(Range { start, end })
    }
}

/// Parse and resolve a single address used as the destination of a
/// move (`m`) or transfer (`t`) command. Allows 0 ("before line 1")
/// because `m`/`t` write *after* the destination — dest 0 means
/// "place at the top of the buffer". Returns the resolved line
/// number and the remaining input after the address.
pub fn parse_dest<'a>(input: &'a str, buf: &mut Buffer) -> Result<(usize, &'a str), String> {
    let input = input.trim_start();
    let (spec, rest) = Spec::parse(input)?;
    if spec.end.is_some() {
        return Err("destination must be a single address".to_string());
    }
    let addr = spec.start.ok_or_else(|| "no destination".to_string())?;
    let n = resolve_one(&addr, buf)?;
    if n > buf.len() {
        return Err("invalid address".to_string());
    }
    Ok((n, rest))
}

/// Parse one address and the offsets after it, along with any blanks
/// around them. `Ok((None, rest))` means "no address here, the rest is
/// the command letter". An offset with no address before it is relative
/// to the current line.
fn parse_address(input: &str) -> Result<(Option<Address>, &str), String> {
    let (base, mut rest) = parse_base(skip_blanks(input))?;
    let mut offset: Option<isize> = None;
    loop {
        rest = skip_blanks(rest);
        let (sign, unsigned) = match rest.as_bytes().first() {
            Some(b'+') => (1, &rest[1..]),
            Some(b'-') => (-1, &rest[1..]),
            Some(b'0'..=b'9') => (1, rest),
            _ => break,
        };
        let (digits, after) = take_digits(unsigned);
        let lines = if digits.is_empty() {
            1
        } else {
            parse_number::<isize>(digits)?
        };
        let total = offset.unwrap_or(0).checked_add(sign * lines);
        offset = Some(total.ok_or("invalid address")?);
        rest = after;
    }
    let address = match (base, offset) {
        (None, None) => None,
        (base, offset) => Some(Address {
            base: base.unwrap_or(Base::Current),
            offset: offset.unwrap_or(0),
        }),
    };
    Ok((address, rest))
}

fn parse_base(input: &str) -> Result<(Option<Base>, &str), String> {
    let Some(&first) = input.as_bytes().first() else {
        return Ok((None, input));
    };
    match first {
        b'.' => Ok((Some(Base::Current), &input[1..])),
        b'$' => Ok((Some(Base::Last), &input[1..])),
        b'0'..=b'9' => {
            let (digits, rest) = take_digits(input);
            Ok((Some(Base::Number(parse_number(digits)?)), rest))
        }
        b'/' | b'?' => {
            let forward = first == b'/';
            let (pattern, rest) = scan_search_pattern(&input[1..], first);
            Ok((Some(Base::Search { pattern, forward }), rest))
        }
        _ => Ok((None, input)),
    }
}

fn skip_blanks(s: &str) -> &str {
    s.trim_start_matches([' ', '\t'])
}

fn parse_number<T: FromStr>(digits: &str) -> Result<T, String> {
    digits.parse().map_err(|_| "invalid address".to_string())
}

/// Scan a `delim`-terminated search pattern starting right after the
/// opening delimiter. An escaped delimiter becomes a literal
/// delimiter, which is safe because the only search delimiters, `/`
/// and `?`, mean nothing to a BRE; other escapes pass through
/// unchanged for the regex engine to interpret.
///
/// The closing delimiter may be omitted if the pattern runs to the
/// end of the line (`/foo` with no trailing `/`), matching ed: the
/// whole remainder becomes the pattern and there is no command
/// letter left to parse, so the caller falls back to its bare-address
/// "print" default.
fn scan_search_pattern(input: &str, delim: u8) -> (Vec<u8>, &str) {
    let bytes = input.as_bytes();
    let mut result = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == delim {
            return (result, &input[i + 1..]);
        }
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            if bytes[i + 1] == delim {
                result.push(delim);
            } else {
                result.push(bytes[i]);
                result.push(bytes[i + 1]);
            }
            i += 2;
        } else {
            result.push(bytes[i]);
            i += 1;
        }
    }
    (result, "")
}

/// Pull a run of ASCII digits off the front of `s`. Returns the
/// digit slice and the remainder.
fn take_digits(s: &str) -> (&str, &str) {
    let end = s
        .as_bytes()
        .iter()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(s.len());
    s.split_at(end)
}

fn resolve_one(addr: &Address, buf: &mut Buffer) -> Result<usize, String> {
    let base = match &addr.base {
        Base::Number(n) => *n,
        Base::First => 1.min(buf.len()),
        Base::Current => buf.current(),
        Base::Last => buf.len(),
        Base::Search { pattern, forward } => search(pattern, *forward, buf)?,
    };
    base.checked_add_signed(addr.offset)
        .ok_or_else(|| "invalid address".to_string())
}

/// Scan for the next line matching `pattern`, starting just past the
/// current line and wrapping at the buffer ends. Matches ed: on an
/// empty buffer, or if no line (including the current one, checked
/// last on wraparound) matches, this errors.
fn search(pattern: &[u8], forward: bool, buf: &mut Buffer) -> Result<usize, String> {
    if buf.is_empty() {
        return Err("invalid address".to_string());
    }
    let re = bre::Regex::compile(&buf.recall_pattern(pattern)?);
    let len = buf.len();
    let mut n = buf.current();
    for _ in 0..len {
        n = if forward {
            if n >= len { 1 } else { n + 1 }
        } else if n <= 1 {
            len
        } else {
            n - 1
        };
        if let Some(line) = buf.line(n)
            && re.find(line.as_bytes()).is_some()
        {
            return Ok(n);
        }
    }
    Err("no match".to_string())
}
