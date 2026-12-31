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
//   2,        the same address twice: 2,2
//   ,4        from line 1: 1,4
//   ;4        from the current line: .,4
//   .,+5      from current to current+5
//   2;+1      as with a comma, but line 2 becomes the current line before
//             the second address is worked out
//   1,2,3     only the last two addresses count: 2,3
//   'x        the line that `kx` marked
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

struct Address {
    base: Base,
    offset: isize,
}

enum Base {
    Number(isize),
    Current,
    Last,
    Mark(char),
    Search { pattern: Vec<u8>, forward: bool },
}

/// The addresses in front of a command, as typed.
pub struct Spec {
    first: Option<Address>,
    rest: Vec<(Separator, Option<Address>)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Separator {
    Comma,
    /// Makes the address before it the current line.
    Semicolon,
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
        let (first, mut input) = parse_address(input)?;
        let mut rest = Vec::new();
        loop {
            let separator = match input.as_bytes().first() {
                Some(b',') => Separator::Comma,
                Some(b';') => Separator::Semicolon,
                _ => return Ok((Spec { first, rest }, input)),
            };
            let (address, after) = parse_address(&input[1..])?;
            rest.push((separator, address));
            input = after;
        }
    }

    /// True if no address was given at all. Used by commands like
    /// `w` to detect the "no spec, no buffer either" case where
    /// resolving would error but the command should still succeed
    /// (writing a 0-byte file from an empty buffer).
    pub fn is_empty(&self) -> bool {
        self.first.is_none() && self.rest.is_empty()
    }

    /// Resolve with current-line as the default for an omitted
    /// spec. Used by `p`, `n`, and most other commands.
    pub fn resolve(&self, buf: &mut Buffer) -> Result<Range, String> {
        self.resolve_with(buf, (buf.current(), buf.current()))
    }

    /// The line `a` appends after and `i` inserts before: the last
    /// address given, or the current line. 0 is allowed, meaning before
    /// the first line, and so is an empty buffer, whose current line is 0.
    pub fn resolve_target(&self, buf: &mut Buffer) -> Result<usize, String> {
        self.resolve_line(buf, buf.current())
    }

    /// The line `=` reports: like `resolve_target`, but the last line
    /// when no address is given.
    pub fn resolve_target_or_last(&self, buf: &mut Buffer) -> Result<usize, String> {
        self.resolve_line(buf, buf.len())
    }

    fn resolve_line(&self, buf: &mut Buffer, default: usize) -> Result<usize, String> {
        match self.evaluate(buf)? {
            Some((_, last)) => line_number(last, buf),
            None => Ok(default),
        }
    }

    /// Resolve with the whole buffer (`1,$`) as the default for an
    /// omitted spec. Used by `w` — typing `w foo.txt` with no
    /// address writes the entire buffer, not just the current line.
    pub fn resolve_or_whole(&self, buf: &mut Buffer) -> Result<Range, String> {
        self.resolve_with(buf, (1, buf.len()))
    }

    /// Resolve with `.,.+1` as the default for an omitted spec.
    /// Used by `j` (join) — bare `j` joins the current line with
    /// the next one, matching ed.
    pub fn resolve_or_pair_with_next(&self, buf: &mut Buffer) -> Result<Range, String> {
        self.resolve_with(buf, (buf.current(), buf.current() + 1))
    }

    fn resolve_with(&self, buf: &mut Buffer, default: (usize, usize)) -> Result<Range, String> {
        if buf.is_empty() {
            return Err("invalid address".to_string());
        }
        let (start, end) = match self.evaluate(buf)? {
            Some((start, end)) => (line_number(start, buf)?, line_number(end, buf)?),
            None => default,
        };
        if start == 0 || start > end || end > buf.len() {
            return Err("invalid address".to_string());
        }
        Ok(Range { start, end })
    }

    /// Work out the addresses from left to right and return the last two,
    /// or the same one twice if there is only one. An earlier address may
    /// be out of range, so the caller checks the ones it uses.
    fn evaluate(&self, buf: &mut Buffer) -> Result<Option<(isize, isize)>, String> {
        if self.is_empty() {
            return Ok(None);
        }
        let mut current = buf.current() as isize;
        let mut last = match (&self.first, self.rest.first()) {
            (Some(address), _) => resolve_one(address, current, buf)?,
            (None, Some((Separator::Comma, _))) => 1.min(buf.len()) as isize,
            (None, _) => current,
        };
        let mut previous = last;
        for (i, (separator, address)) in self.rest.iter().enumerate() {
            if *separator == Separator::Semicolon {
                current = last;
                if let Ok(n) = line_number(current, buf) {
                    buf.set_current(n);
                }
            }
            previous = last;
            last = match address {
                Some(address) => resolve_one(address, current, buf)?,
                // `,` and `;` alone run to the last line.
                None if i == 0 && self.first.is_none() => buf.len() as isize,
                None => last,
            };
        }
        Ok(Some((previous, last)))
    }
}

/// Check that an address is a line of the buffer, or 0.
fn line_number(address: isize, buf: &Buffer) -> Result<usize, String> {
    usize::try_from(address)
        .ok()
        .filter(|&n| n <= buf.len())
        .ok_or_else(|| "invalid address".to_string())
}

/// Parse and resolve a single address used as the destination of a
/// move (`m`) or transfer (`t`) command. Allows 0 ("before line 1")
/// because `m`/`t` write *after* the destination — dest 0 means
/// "place at the top of the buffer". Returns the resolved line
/// number and the remaining input after the address.
pub fn parse_dest<'a>(input: &'a str, buf: &mut Buffer) -> Result<(usize, &'a str), String> {
    let input = input.trim_start();
    let (spec, rest) = Spec::parse(input)?;
    if !spec.rest.is_empty() {
        return Err("destination must be a single address".to_string());
    }
    let address = spec.first.ok_or_else(|| "no destination".to_string())?;
    let n = resolve_one(&address, buf.current() as isize, buf)?;
    Ok((line_number(n, buf)?, rest))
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
        b'\'' => {
            let mut chars = input[1..].chars();
            let letter = chars.next().filter(char::is_ascii_lowercase);
            let letter = letter.ok_or("' needs a mark, a letter from a to z")?;
            Ok((Some(Base::Mark(letter)), chars.as_str()))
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

/// Scan a search pattern starting right after the opening delimiter.
///
/// The closing delimiter may be omitted if the pattern runs to the
/// end of the line (`/foo` with no trailing `/`), matching ed: the
/// whole remainder becomes the pattern and there is no command
/// letter left to parse, so the caller falls back to its bare-address
/// "print" default.
fn scan_search_pattern(input: &str, delim: u8) -> (Vec<u8>, &str) {
    match bre::scan_pattern(input.as_bytes(), delim) {
        Some((pattern, rest)) => (pattern, &input[input.len() - rest.len()..]),
        None => (input.as_bytes().to_vec(), ""),
    }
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

fn resolve_one(address: &Address, current: isize, buf: &mut Buffer) -> Result<isize, String> {
    let base = match &address.base {
        Base::Number(n) => *n,
        Base::Current => current,
        Base::Last => buf.len() as isize,
        Base::Mark(letter) => {
            buf.line_with_letter(*letter)
                .ok_or_else(|| format!("no line is marked {letter}"))? as isize
        }
        Base::Search { pattern, forward } => search(pattern, *forward, current, buf)? as isize,
    };
    base.checked_add(address.offset)
        .ok_or_else(|| "invalid address".to_string())
}

/// Scan for the next line matching `pattern`, starting just past the
/// current line and wrapping at the buffer ends. Matches ed: on an
/// empty buffer, or if no line (including the current one, checked
/// last on wraparound) matches, this errors.
fn search(
    pattern: &[u8],
    forward: bool,
    current: isize,
    buf: &mut Buffer,
) -> Result<usize, String> {
    if buf.is_empty() {
        return Err("invalid address".to_string());
    }
    let re = buf.recall_pattern(pattern)?;
    let len = buf.len();
    let mut n = current.clamp(0, len as isize) as usize;
    for _ in 0..len {
        n = if forward {
            if n >= len { 1 } else { n + 1 }
        } else if n <= 1 {
            len
        } else {
            n - 1
        };
        if let Some(line) = buf.line(n)
            && re.find(line.as_bytes())?.is_some()
        {
            return Ok(n);
        }
    }
    Err("no match".to_string())
}
