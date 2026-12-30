// ved's BRE engine: compiles a pattern to a small program and runs it
// with backtracking, with capturing groups and backreferences.
//
// The matcher remembers the states in which it has had a choice, a state
// being a place in the program and a place in the text, and never tries
// one twice. Every loop goes through a choice, so it cannot run forever. That
// bounds the work by the size of the pattern times the length of the
// line, however repeats are nested. With a backreference the outcome also
// depends on what the groups hold, so the groups are part of the state;
// the number of states can then explode, and the matcher gives up at a
// limit.
//
// Author: David M. Anderson
// Built with AI assistance (Claude, Anthropic)

use std::cell::RefCell;
use std::collections::HashSet;

/// One matchable thing: a literal character, any-character wildcard,
/// or a bracket character class. Each consumes one whole character,
/// however many bytes its UTF-8 form has.
#[derive(Debug, Clone)]
enum Atom {
    Literal(Vec<u8>),
    Dot,
    Class { negated: bool, members: Vec<Member> },
}

/// What a bracket expression lists: characters from one to another, or a
/// named class such as `[:alpha:]`.
#[derive(Debug, Clone)]
enum Member {
    Range(char, char),
    Named(fn(char) -> bool),
}

impl Member {
    fn contains(&self, c: char) -> bool {
        match self {
            Member::Range(lo, hi) => (*lo..=*hi).contains(&c),
            Member::Named(is_member) => is_member(c),
        }
    }
}

/// The number of bytes in the UTF-8 sequence led by `byte`. Falls
/// back to 1 for a continuation byte or any other value that isn't a
/// valid lead byte. Text from a buffer line is always valid UTF-8
/// and every caller here only ever asks this of a byte that's
/// already at a character boundary, so the fallback is defensive
/// rather than a case that's expected to fire.
fn utf8_len(byte: u8) -> usize {
    match byte {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => 1,
    }
}

/// The byte-width of the character at the front of `text`, or 0 if
/// `text` is empty. Exposed for callers outside this module that
/// need to step over one whole character in text they already know
/// is valid UTF-8 — `run_substitute`'s global substitute has to
/// advance this way over a zero-width match (from a pattern like
/// `x*` or `.*` that can match nothing), and stepping a raw byte
/// there would reopen the same character-splitting bug this module
/// closes internally.
pub fn char_width(text: &[u8]) -> usize {
    if text.is_empty() {
        0
    } else {
        utf8_len(text[0]).min(text.len())
    }
}

/// The character at the front of `text`, which must not be empty.
fn char_at(text: &[u8]) -> char {
    str::from_utf8(&text[..char_width(text)])
        .ok()
        .and_then(|s| s.chars().next())
        .unwrap_or(char::REPLACEMENT_CHARACTER)
}

/// The number of capturing groups a BRE can address, as \1-\9.
const NGROUPS: usize = 9;

/// POSIX's RE_DUP_MAX: the highest count `\{n\}` accepts.
const MAX_REPEAT: usize = 255;

/// Limits that keep a pattern from exhausting memory or the stack.
const MAX_PROGRAM: usize = 50_000;
const MAX_NESTING: usize = 50;

/// Limits on one search with backreferences: the states it remembers, to
/// save trying them again, and the choices it makes before giving up.
const MAX_STATES: usize = 200_000;
const MAX_CHOICES: usize = if cfg!(test) { 5_000_000 } else { 100_000_000 };

/// A parsed piece of a pattern.
#[derive(Debug)]
enum Node {
    Atom(Atom),
    LineEnd,
    BackRef(usize),
    Group {
        n: usize,
        /// The highest-numbered group inside this one, or `n`.
        last_inside: usize,
        nodes: Vec<Node>,
    },
    Repeat {
        node: Box<Node>,
        min: usize,
        max: Option<usize>,
    },
}

/// One step of a compiled pattern. Targets are indexes into the program.
#[derive(Debug)]
enum Step {
    Atom(Atom),
    LineEnd,
    BackRef(usize),
    GroupStart {
        n: usize,
        last_inside: usize,
    },
    GroupEnd(usize),
    /// Go on only if the group just closed is not empty.
    NotEmpty(usize),
    /// Try `first`, then `second`.
    Split {
        first: usize,
        second: usize,
    },
    Jump(usize),
    Matched,
}

/// The byte ranges the groups have captured, and where the open ones
/// began.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
struct Captures {
    starts: [usize; NGROUPS],
    ranges: [Option<(usize, usize)>; NGROUPS],
}

/// A compiled BRE pattern, ready for matching.
#[derive(Debug)]
pub struct Regex {
    program: Vec<Step>,
    /// `^` begins the pattern.
    anchored: bool,
    groups: usize,
    /// The groups that backreferences name.
    referenced: Vec<usize>,
    tried: RefCell<BitSet>,
}

/// The result of a successful match: byte offsets into the text,
/// plus any captured groups.
#[derive(Debug)]
pub struct Match {
    pub start: usize,
    pub end: usize,
    /// How many groups the pattern has.
    groups: usize,
    captures: Captures,
}

impl Match {
    /// Get the byte range of capturing group `n` (1-9).
    /// Returns None if the group wasn't part of the pattern or
    /// didn't participate in the match.
    pub fn group(&self, n: usize) -> Option<(usize, usize)> {
        *self.captures.ranges.get(n.checked_sub(1)?)?
    }
}

/// Split `input` at the `delim` that ends the pattern at its front, or
/// return None if there is none. A delimiter that is escaped or inside a
/// bracket expression belongs to the pattern. An escaped one is a literal
/// character, so its backslash goes, unless the delimiter means something
/// to a BRE when it stands alone.
pub fn scan_pattern(input: &[u8], delim: u8) -> Option<(Vec<u8>, &[u8])> {
    let mut pattern = Vec::new();
    let mut i = 0;
    while i < input.len() {
        let next = match input[i] {
            c if c == delim => return Some((pattern, &input[i + 1..])),
            b'\\' if input.get(i + 1) == Some(&delim) && !b".*[]^$".contains(&delim) => {
                i += 1;
                i + 1
            }
            b'\\' => (i + 2).min(input.len()),
            b'[' => bracket_end(input, i).unwrap_or(i + 1),
            _ => i + 1,
        };
        pattern.extend_from_slice(&input[i..next]);
        i = next;
    }
    None
}

/// The index just past the bracket expression that opens at `start`, or
/// None if it is not closed.
fn bracket_end(pattern: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    if pattern.get(i) == Some(&b'^') {
        i += 1;
    }
    let first = i;
    while i == first || *pattern.get(i)? != b']' {
        i = match named_member_kind(pattern.get(i..)?, 0) {
            Some(kind) => named_member_end(pattern, i, kind)?,
            None => i + 1,
        };
    }
    Some(i + 1)
}

// ── Parser ───────────────────────────────────────────────────

/// Parse the pattern after any leading `^`. Returns its pieces and the
/// number of groups.
fn parse(pattern: &[u8]) -> Result<(Vec<Node>, usize), String> {
    let mut nodes = Vec::new();
    // The groups still open: each one's number and the nodes before it.
    let mut open: Vec<(usize, Vec<Node>)> = Vec::new();
    let mut groups = 0;
    let mut i = 0;

    while i < pattern.len() {
        match &pattern[i..] {
            // $ only anchors at the very end of the pattern.
            b"$" => {
                nodes.push(Node::LineEnd);
                i += 1;
            }
            // At the start of the pattern or of a group, * is literal.
            [b'*', ..] if !nodes.is_empty() => {
                repeat_last(&mut nodes, 0, None)?;
                i += 1;
            }
            [b'\\', b'{', ..] => {
                let (min, max, next) = parse_interval(pattern, i)?;
                repeat_last(&mut nodes, min, max)?;
                i = next;
            }
            [b'\\', b'(', ..] => {
                if open.len() == MAX_NESTING {
                    return Err("groups nested too deeply".to_string());
                }
                groups += 1;
                open.push((groups, std::mem::take(&mut nodes)));
                i += 2;
            }
            [b'\\', b')', ..] => {
                let (n, before) = open.pop().ok_or("unmatched \\)")?;
                let inside = std::mem::replace(&mut nodes, before);
                nodes.push(Node::Group {
                    n,
                    last_inside: groups,
                    nodes: inside,
                });
                i += 2;
            }
            [b'\\', c @ b'1'..=b'9', ..] => {
                let n = (c - b'0') as usize;
                if n > groups || open.iter().any(|(open, _)| *open == n) {
                    return Err(format!("invalid back reference: \\{n}"));
                }
                nodes.push(Node::BackRef(n));
                i += 2;
            }
            // \0NN is an octal byte. The leading 0 keeps \1-\9 for
            // backreferences and the range to 0-077.
            [b'\\', b'0', high @ b'0'..=b'7', low @ b'0'..=b'7', ..] => {
                let byte = (high - b'0') * 8 + (low - b'0');
                nodes.push(Node::Atom(Atom::Literal(vec![byte])));
                i += 4;
            }
            [b'\\', c @ (b'<' | b'>'), ..] => {
                return Err(format!("\\{} is not supported", *c as char));
            }
            b"\\" => return Err("trailing backslash".to_string()),
            // Any other escaped character is that character.
            [b'\\', rest @ ..] => {
                nodes.push(Node::Atom(literal(rest)));
                i += 1 + char_width(rest);
            }
            [b'.', ..] => {
                nodes.push(Node::Atom(Atom::Dot));
                i += 1;
            }
            [b'[', ..] => {
                let (atom, next) = parse_bracket(pattern, i)?;
                nodes.push(Node::Atom(atom));
                i = next;
            }
            rest => {
                nodes.push(Node::Atom(literal(rest)));
                i += char_width(rest);
            }
        }
    }

    if !open.is_empty() {
        return Err("unmatched \\(".to_string());
    }
    Ok((nodes, groups))
}

/// The first character of `text` as a literal.
fn literal(text: &[u8]) -> Atom {
    Atom::Literal(text[..char_width(text)].to_vec())
}

/// Make the last node repeat. `**` means the same as `*`; POSIX leaves
/// one repeat straight after another undefined, and ved refuses the rest.
fn repeat_last(nodes: &mut Vec<Node>, min: usize, max: Option<usize>) -> Result<(), String> {
    let star = (min, max) == (0, None);
    match nodes.pop() {
        None => Err("nothing to repeat before \\{".to_string()),
        Some(Node::Repeat {
            min: 0,
            max: None,
            node,
        }) if star => {
            nodes.push(Node::Repeat { node, min, max });
            Ok(())
        }
        Some(Node::Repeat { .. }) => Err("a repeat cannot follow a repeat".to_string()),
        Some(node) => {
            nodes.push(Node::Repeat {
                node: Box::new(node),
                min,
                max,
            });
            Ok(())
        }
    }
}

/// Parse the `\{n\}`, `\{n,\}` or `\{n,m\}` at position `start`. Returns
/// the least and greatest count and the index just past it.
fn parse_interval(pattern: &[u8], start: usize) -> Result<(usize, Option<usize>, usize), String> {
    let inside = &pattern[start + 2..];
    let len = inside
        .windows(2)
        .position(|w| w == b"\\}")
        .ok_or("unmatched \\{")?;
    let counts = String::from_utf8_lossy(&inside[..len]);
    let invalid = || format!("invalid repeat count: \\{{{counts}\\}}");
    let parse_count = |digits: &str| {
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid());
        }
        match digits.parse() {
            Ok(n) if n <= MAX_REPEAT => Ok(n),
            _ => Err(format!("repeat count over {MAX_REPEAT}: {digits}")),
        }
    };
    let (min, max) = match counts.split_once(',') {
        None => {
            let n = parse_count(&counts)?;
            (n, Some(n))
        }
        Some((min, "")) => (parse_count(min)?, None),
        Some((min, max)) => (parse_count(min)?, Some(parse_count(max)?)),
    };
    if max.is_some_and(|max| min > max) {
        return Err(invalid());
    }
    Ok((min, max, start + 2 + len + 2))
}

/// Parse a bracket expression starting at the `[` at position
/// `start`. Returns a Class atom and the index just past the closing `]`.
///
/// Follows POSIX BRE bracket rules:
///   - `]` as the first character (after optional `^`) is literal
///   - `-` at the start or end is literal, not a range
///   - `a-z` in the middle is a range, by code point
///   - `[:alpha:]` is a named class, and `[.x.]` and `[=x=]` are `x`
///   - `[^...]` negates the class
fn parse_bracket(pattern: &[u8], start: usize) -> Result<(Atom, usize), String> {
    let mut i = start + 1;
    let negated = pattern.get(i) == Some(&b'^');
    if negated {
        i += 1;
    }

    let first = i;
    let mut members = Vec::new();
    loop {
        match pattern.get(i) {
            None => return Err("unmatched [".to_string()),
            Some(b']') if i > first => break,
            Some(_) => {}
        }
        let (member, next) = parse_member(pattern, i)?;
        i = next;
        let is_range =
            pattern.get(i) == Some(&b'-') && pattern.get(i + 1).is_some_and(|&c| c != b']');
        if !is_range {
            members.push(member);
            continue;
        }
        let (last, next) = parse_member(pattern, i + 1)?;
        i = next;
        members.push(match (member, last) {
            (Member::Range(lo, _), Member::Range(hi, _)) if lo <= hi => Member::Range(lo, hi),
            (Member::Range(lo, _), Member::Range(hi, _)) => {
                return Err(format!("invalid range: {lo}-{hi}"));
            }
            _ => return Err("a character class cannot be the end of a range".to_string()),
        });
    }
    Ok((Atom::Class { negated, members }, i + 1))
}

/// Parse one character or `[:name:]`, `[.x.]` or `[=x=]` inside brackets.
/// A single character is a range from itself to itself.
fn parse_member(pattern: &[u8], i: usize) -> Result<(Member, usize), String> {
    let Some(kind) = named_member_kind(pattern, i) else {
        let c = char_at(&pattern[i..]);
        return Ok((Member::Range(c, c), i + c.len_utf8()));
    };
    let end =
        named_member_end(pattern, i, kind).ok_or_else(|| format!("unmatched [{}", kind as char))?;
    let name = String::from_utf8_lossy(&pattern[i + 2..end - 2]);
    let mut chars = name.chars();
    let member = match (kind, chars.next(), chars.next()) {
        (b':', ..) => Member::Named(
            named_class(&name).ok_or_else(|| format!("unknown character class: [:{name}:]"))?,
        ),
        (_, Some(c), None) => Member::Range(c, c),
        _ => return Err(format!("unknown collating element: {name}")),
    };
    Ok((member, end))
}

/// The `:`, `.` or `=` of a `[:name:]`, `[.x.]` or `[=x=]` at `i`.
fn named_member_kind(pattern: &[u8], i: usize) -> Option<u8> {
    match pattern[i..] {
        [b'[', kind @ (b':' | b'.' | b'='), ..] => Some(kind),
        _ => None,
    }
}

/// The index just past the named member of this `kind` that opens at `i`.
fn named_member_end(pattern: &[u8], i: usize, kind: u8) -> Option<usize> {
    let name = i + 2;
    let len = pattern[name..].windows(2).position(|w| w == [kind, b']'])?;
    Some(name + len + 2)
}

/// The POSIX character classes, extended to Unicode except for the digits.
fn named_class(name: &str) -> Option<fn(char) -> bool> {
    Some(match name {
        "alpha" => char::is_alphabetic,
        "digit" => |c| c.is_ascii_digit(),
        "alnum" => is_alnum,
        "upper" => char::is_uppercase,
        "lower" => char::is_lowercase,
        "space" => char::is_whitespace,
        "blank" => |c| matches!(c, ' ' | '\t'),
        "punct" => |c| is_graph(c) && !is_alnum(c),
        "cntrl" => char::is_control,
        "graph" => is_graph,
        "print" => |c| !c.is_control(),
        "xdigit" => |c| c.is_ascii_hexdigit(),
        _ => return None,
    })
}

fn is_alnum(c: char) -> bool {
    c.is_alphabetic() || c.is_ascii_digit()
}

fn is_graph(c: char) -> bool {
    !c.is_control() && !c.is_whitespace()
}

// ── Compiler ─────────────────────────────────────────────────

/// Append the steps that match `nodes` in order.
fn emit_all(nodes: &[Node], program: &mut Vec<Step>) -> Result<(), String> {
    nodes.iter().try_for_each(|node| emit(node, program))
}

fn emit(node: &Node, program: &mut Vec<Step>) -> Result<(), String> {
    if program.len() > MAX_PROGRAM {
        return Err("pattern too large".to_string());
    }
    match node {
        Node::Atom(atom) => program.push(Step::Atom(atom.clone())),
        Node::LineEnd => program.push(Step::LineEnd),
        Node::BackRef(n) => program.push(Step::BackRef(*n)),
        // Only \1-\9 are addressable. A later group still delimits, it
        // just isn't recorded.
        Node::Group { n, nodes, .. } if *n > NGROUPS => emit_all(nodes, program)?,
        Node::Group {
            n,
            last_inside,
            nodes,
        } => {
            program.push(Step::GroupStart {
                n: *n,
                last_inside: (*last_inside).min(NGROUPS),
            });
            emit_all(nodes, program)?;
            program.push(Step::GroupEnd(*n));
        }
        Node::Repeat { node, min, max } => {
            for _ in 0..*min {
                emit(node, program)?;
            }
            let mut splits = Vec::new();
            for done in *min..max.unwrap_or(*min + 2) {
                splits.push(program.len());
                program.push(Step::Jump(0));
                emit(node, program)?;
                if done > 0 {
                    forbid_empty(node, program);
                }
            }
            if let (None, Some(&last)) = (max, splits.last()) {
                program.push(Step::Jump(last));
            }
            let end = program.len();
            for split in splits {
                program[split] = Step::Split {
                    first: split + 1,
                    second: end,
                };
            }
        }
    }
    Ok(())
}

/// Reject the repetition just emitted if it is empty. POSIX lets a
/// repeat match nothing only when nothing is all it matches; otherwise the
/// empty string would replace what its group captured last.
fn forbid_empty(node: &Node, program: &mut Vec<Step>) {
    if let Node::Group {
        n: n @ 1..=NGROUPS, ..
    } = node
    {
        program.push(Step::NotEmpty(*n));
    }
}

fn collect_references(nodes: &[Node], referenced: &mut Vec<usize>) {
    for node in nodes {
        match node {
            Node::BackRef(n) => referenced.push(*n),
            Node::Group { nodes, .. } => collect_references(nodes, referenced),
            Node::Repeat { node, .. } => {
                collect_references(std::slice::from_ref(node), referenced);
            }
            Node::Atom(_) | Node::LineEnd => {}
        }
    }
}

impl Regex {
    /// Compile a BRE pattern from raw bytes, or say what is wrong with it.
    pub fn compile(pattern: &[u8]) -> Result<Regex, String> {
        // ^ only anchors at the very start of the pattern.
        let (anchored, rest) = match pattern {
            [b'^', rest @ ..] => (true, rest),
            _ => (false, pattern),
        };
        let (nodes, groups) = parse(rest)?;
        let mut program = Vec::new();
        emit_all(&nodes, &mut program)?;
        program.push(Step::Matched);
        let mut referenced = Vec::new();
        collect_references(&nodes, &mut referenced);
        Ok(Regex {
            program,
            anchored,
            groups,
            referenced,
            tried: RefCell::default(),
        })
    }

    // ── Matcher ──────────────────────────────────────────────

    /// Search for this pattern anywhere in `text`. Returns the
    /// position of the first match, or None.
    pub fn find(&self, text: &[u8]) -> Result<Option<Match>, String> {
        self.find_at(text, 0)
    }

    /// Find the leftmost match in `text` that starts at or after
    /// `start`, which must be a character boundary, and the longest one
    /// that starts there. The whole line is the context, so `^` matches
    /// only at offset 0 and offsets in the result are offsets into `text`.
    pub fn find_at(&self, text: &[u8], start: usize) -> Result<Option<Match>, String> {
        if self.anchored && start > 0 {
            return Ok(None);
        }
        let mut tried = self.tried.borrow_mut();
        let mut states = if self.referenced.is_empty() {
            tried.clear();
            Tried::Places(&mut tried, self.program.len())
        } else {
            Tried::WithCaptures {
                states: HashSet::new(),
                remembered: 0,
                choices: 0,
                referenced: &self.referenced,
            }
        };

        let mut offset = start;
        loop {
            // A place that led nowhere from an earlier offset leads
            // nowhere from this one, so only captures need a fresh start.
            if let Tried::WithCaptures { states, .. } = &mut states {
                *states = HashSet::new();
            }
            let found = self.match_at(text, offset, &mut states)?;
            if found.is_some() || self.anchored || offset >= text.len() {
                return Ok(found);
            }
            offset += char_width(&text[offset..]);
        }
    }

    /// The longest match that starts at `start`. Paths are tried in order
    /// of preference, each repeat taking as much as it can, so the first
    /// path to reach the longest end has the captures POSIX asks for.
    fn match_at(
        &self,
        text: &[u8],
        start: usize,
        tried: &mut Tried,
    ) -> Result<Option<Match>, String> {
        let mut longest: Option<Match> = None;
        let mut captures = Captures::default();
        let mut saved = Vec::new();
        let mut pending = vec![Pending::Try { step: 0, at: start }];

        while let Some(next) = pending.pop() {
            let (mut step, mut at) = match next {
                Pending::Try { step, at } => (step, at),
                Pending::RestoreCaptures => {
                    captures = saved.pop().unwrap_or_default();
                    continue;
                }
            };
            loop {
                step = match &self.program[step] {
                    Step::Atom(atom) => match atom_width(atom, &text[at..]) {
                        Some(width) => {
                            at += width;
                            step + 1
                        }
                        None => break,
                    },
                    Step::LineEnd if at == text.len() => step + 1,
                    Step::LineEnd => break,
                    Step::BackRef(n) => match captures.ranges[n - 1] {
                        Some((from, to)) if text[at..].starts_with(&text[from..to]) => {
                            at += to - from;
                            step + 1
                        }
                        _ => break,
                    },
                    Step::GroupStart { n, last_inside } => {
                        pending.push(Pending::RestoreCaptures);
                        saved.push(captures);
                        captures.starts[n - 1] = at;
                        // What the groups inside captured last time round
                        // is not part of this repetition.
                        captures.ranges[*n..*last_inside].fill(None);
                        step + 1
                    }
                    Step::GroupEnd(n) => {
                        pending.push(Pending::RestoreCaptures);
                        saved.push(captures);
                        captures.ranges[n - 1] = Some((captures.starts[n - 1], at));
                        step + 1
                    }
                    Step::NotEmpty(n) => match captures.ranges[n - 1] {
                        Some((from, to)) if from < to => step + 1,
                        _ => break,
                    },
                    Step::Split { first, second } => {
                        if !tried.is_new(step, at, &captures)? {
                            break;
                        }
                        pending.push(Pending::Try { step: *second, at });
                        *first
                    }
                    Step::Jump(target) => *target,
                    Step::Matched => {
                        if longest.as_ref().is_none_or(|m| at > m.end) {
                            longest = Some(Match {
                                start,
                                end: at,
                                groups: self.groups,
                                captures,
                            });
                        }
                        if at == text.len() {
                            return Ok(longest);
                        }
                        break;
                    }
                };
            }
        }
        Ok(longest)
    }
}

/// What the matcher has left to do, most recent first.
enum Pending {
    Try {
        step: usize,
        at: usize,
    },
    /// Go back to the captures saved last.
    RestoreCaptures,
}

/// The states in which a search has had a choice.
enum Tried<'a> {
    /// Places in the program and the text, for a program of this length.
    Places(&'a mut BitSet, usize),
    WithCaptures {
        states: HashSet<(usize, usize, Captures)>,
        remembered: usize,
        choices: usize,
        referenced: &'a [usize],
    },
}

impl Tried<'_> {
    /// Return whether a state is worth trying: false if it is known to have
    /// been tried. Fails if the search has gone on too long.
    fn is_new(&mut self, step: usize, at: usize, captures: &Captures) -> Result<bool, String> {
        match self {
            Tried::Places(places, steps) => Ok(places.insert(at * *steps + step)),
            Tried::WithCaptures {
                states,
                remembered,
                choices,
                referenced,
            } => {
                *choices += 1;
                if *choices > MAX_CHOICES {
                    return Err("pattern too complex for this line".to_string());
                }
                if *remembered == MAX_STATES {
                    return Ok(true);
                }
                *remembered += 1;
                let mut relevant = Captures::default();
                for &n in *referenced {
                    relevant.starts[n - 1] = captures.starts[n - 1];
                    relevant.ranges[n - 1] = captures.ranges[n - 1];
                }
                Ok(states.insert((step, at, relevant)))
            }
        }
    }
}

/// A set of small numbers that costs what was put in it to clear, not
/// its size: `s/x/y/g` searches a long line many times.
#[derive(Debug, Default)]
struct BitSet {
    words: Vec<u64>,
    used: Vec<usize>,
}

impl BitSet {
    /// Add `n` and return whether it was absent.
    fn insert(&mut self, n: usize) -> bool {
        let (word, bit) = (n / 64, 1 << (n % 64));
        if word >= self.words.len() {
            self.words.resize(word + 1, 0);
        }
        if self.words[word] == 0 {
            self.used.push(word);
        }
        let absent = self.words[word] & bit == 0;
        self.words[word] |= bit;
        absent
    }

    fn clear(&mut self) {
        for word in self.used.drain(..) {
            self.words[word] = 0;
        }
    }
}

/// Does `atom` match at the front of `text`? Returns the number of
/// bytes consumed on a match, or `None`.
fn atom_width(atom: &Atom, text: &[u8]) -> Option<usize> {
    if text.is_empty() {
        return None;
    }
    match atom {
        Atom::Literal(c) => text.starts_with(c).then_some(c.len()),
        Atom::Dot => Some(char_width(text)),
        Atom::Class { negated, members } => {
            let c = char_at(text);
            let listed = members.iter().any(|m| m.contains(c));
            (listed != *negated).then(|| char_width(text))
        }
    }
}

// ── Replacement expansion ────────────────────────────────────

/// Expand a replacement string using match results.
///
/// Handles ed's replacement conventions:
///   - `&` is replaced with the entire matched text
///   - `\1`-`\9` are replaced with captured group contents, or are the
///     digit if the pattern has no such group
///   - `\&` is a literal ampersand
///   - `\\` is a literal backslash
///   - `\` before any other character is that character
///   - Everything else is literal
pub fn expand_replacement(replacement: &[u8], m: &Match, text: &[u8]) -> Vec<u8> {
    let mut result = Vec::new();
    let mut i = 0;

    while i < replacement.len() {
        match replacement[i] {
            b'&' => {
                result.extend_from_slice(&text[m.start..m.end]);
                i += 1;
            }
            b'\\' if i + 1 < replacement.len() => {
                // \0NN — 3-digit octal byte literal. Same shape as
                // the pattern compiler: leading 0 only, two more
                // octal digits, range 0-077.
                if replacement[i + 1] == b'0'
                    && i + 4 <= replacement.len()
                    && (b'0'..=b'7').contains(&replacement[i + 2])
                    && (b'0'..=b'7').contains(&replacement[i + 3])
                {
                    let byte = (replacement[i + 2] - b'0') * 8 + (replacement[i + 3] - b'0');
                    result.push(byte);
                    i += 4;
                    continue;
                }
                match replacement[i + 1] {
                    b'&' => {
                        result.push(b'&');
                        i += 2;
                    }
                    b'\\' => {
                        result.push(b'\\');
                        i += 2;
                    }
                    c @ b'1'..=b'9' => {
                        let n = (c - b'0') as usize;
                        if n > m.groups {
                            result.push(c);
                        } else if let Some((s, e)) = m.group(n) {
                            result.extend_from_slice(&text[s..e]);
                        }
                        i += 2;
                    }
                    // Any other escaped character is that character,
                    // as in ed: `\/` is a slash, `\n` is an n.
                    c => {
                        result.push(c);
                        i += 2;
                    }
                }
            }
            c => {
                result.push(c);
                i += 1;
            }
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile(pattern: &[u8]) -> Regex {
        Regex::compile(pattern).unwrap()
    }

    // Helper: compile and check for any match.
    fn has_match(pattern: &[u8], text: &[u8]) -> bool {
        compile(pattern).find(text).unwrap().is_some()
    }

    // ── Step 1 tests ─────────────────────────────────────────

    // Literal matching

    #[test]
    fn literal_exact_match() {
        assert!(has_match(b"abc", b"abc"));
    }

    #[test]
    fn literal_match_in_middle() {
        assert!(has_match(b"abc", b"xabcy"));
    }

    #[test]
    fn literal_no_match() {
        assert!(!has_match(b"abc", b"xyz"));
    }

    #[test]
    fn literal_pattern_longer_than_text() {
        assert!(!has_match(b"abc", b"ab"));
    }

    #[test]
    fn empty_pattern_always_matches() {
        assert!(has_match(b"", b"hello"));
    }

    // Dot wildcard

    #[test]
    fn dot_matches_letter() {
        assert!(has_match(b"a.c", b"abc"));
    }

    #[test]
    fn dot_matches_underscore() {
        assert!(has_match(b"a.c", b"a_c"));
    }

    #[test]
    fn dot_requires_a_character() {
        assert!(!has_match(b"a.c", b"ac"));
    }

    #[test]
    fn star_repeats_a_whole_multi_byte_character() {
        let m = compile("é*".as_bytes()).find("ééa".as_bytes()).unwrap();
        assert_eq!(m.map(|m| (m.start, m.end)), Some((0, 4)));
        // è shares its first byte with é.
        let m = compile("é*".as_bytes()).find("è".as_bytes()).unwrap();
        assert_eq!(m.map(|m| (m.start, m.end)), Some((0, 0)));
        assert!(has_match("^xé*y$".as_bytes(), b"xy"));
    }

    // Dot over multi-byte UTF-8 characters (issue #13)

    #[test]
    fn dot_matches_whole_multibyte_character() {
        // "café" is c,a,f,é — the pattern has four atoms, one per
        // character, so it needs "." to consume all of é's two
        // bytes as a single unit, not just the first.
        assert!(has_match(b"caf.", b"caf\xc3\xa9")); // café
        let m = compile(b"caf.").find(b"caf\xc3\xa9").unwrap().unwrap();
        assert_eq!(m.end - m.start, 5); // 3 ASCII bytes + 2-byte é
    }

    #[test]
    fn four_dots_span_cafe_but_five_do_not() {
        // "café" (c,a,f,é) is 4 characters / 5 bytes. Four "."
        // atoms should span it exactly; a byte-oriented engine
        // would also accept five, since it has 5 bytes — this is
        // the compatibility gap issue #13 closes.
        assert!(has_match(b"^....$", b"caf\xc3\xa9"));
        assert!(!has_match(b"^.....$", b"caf\xc3\xa9"));
    }

    #[test]
    fn dot_global_style_repetition_over_cafe_yields_four_matches() {
        // Reproduces the ed compatibility check from issue #10: "."
        // must find four matches in café (four characters), not five
        // (its byte count).
        let re = compile(b".");
        let text = "café".as_bytes();
        let mut pos = 0;
        let mut count = 0;
        while let Some(m) = re.find(&text[pos..]).unwrap() {
            count += 1;
            pos += m.end.max(1);
        }
        assert_eq!(count, 4);
    }

    // find()'s search offset stays on character boundaries
    // (issue #13: a failed match attempt at a real boundary must not
    // fall through to trying the bytes *inside* that character as
    // their own starting offsets — Dot's byte-width fallback would
    // then accept one, reopening the same character-splitting bug
    // one level up, in the search loop rather than in a single atom.)

    #[test]
    fn failed_match_at_a_character_does_not_search_inside_it() {
        // "€" is 3 bytes (\xe2\x82\xac). "(..)y" can't match starting
        // at "€" (dot,dot lands on 'y' itself, leaving nothing for
        // the literal 'y' to match) — and it must not then be
        // offered the two bytes inside "€" as fallback starting
        // points either.
        let text = "\u{20ac}yq"; // "€yq"
        assert!(!has_match(b"\\(..\\)y", text.as_bytes()));
    }

    #[test]
    fn search_skips_a_whole_failed_character_in_one_hop() {
        // Same shape as above, but with a real match further along:
        // the search has to jump clean over "€" to the next
        // character boundary, not step through its bytes one at a
        // time on the way there.
        let text = "\u{20ac}zzy"; // "€zzy"
        let m = compile(b"..y").find(text.as_bytes()).unwrap().unwrap();
        assert_eq!((m.start, m.end), (3, 6)); // "zzy", after the 3-byte €
    }

    // Star repetition

    #[test]
    fn star_zero_matches() {
        assert!(has_match(b"a*b", b"b"));
    }

    #[test]
    fn star_many_matches() {
        assert!(has_match(b"a*b", b"aaab"));
    }

    #[test]
    fn star_combined_with_slide() {
        assert!(has_match(b"a*b", b"xb"));
    }

    #[test]
    fn dot_star_matches_anything() {
        assert!(has_match(b".*", b"anything"));
    }

    // Anchors

    #[test]
    fn caret_anchors_at_start() {
        assert!(has_match(b"^abc", b"abc"));
    }

    #[test]
    fn caret_refuses_to_slide() {
        assert!(!has_match(b"^abc", b"xabc"));
    }

    #[test]
    fn dollar_anchors_at_end() {
        assert!(has_match(b"abc$", b"abc"));
    }

    #[test]
    fn dollar_refuses_tail() {
        assert!(!has_match(b"abc$", b"abcx"));
    }

    #[test]
    fn both_anchors() {
        assert!(has_match(b"^abc$", b"abc"));
    }

    #[test]
    fn empty_anchored_matches_empty() {
        assert!(has_match(b"^$", b""));
    }

    #[test]
    fn empty_anchored_rejects_nonempty() {
        assert!(!has_match(b"^$", b"x"));
    }

    // Tricky edge cases

    #[test]
    fn dollar_alone_finds_end() {
        assert!(has_match(b"$", b"anything"));
    }

    #[test]
    fn anchored_star_on_empty() {
        assert!(has_match(b"^a*$", b""));
    }

    #[test]
    fn anchored_star_many() {
        assert!(has_match(b"^a*$", b"aaa"));
    }

    #[test]
    fn anchored_star_rejects_wrong_char() {
        assert!(!has_match(b"^a*$", b"aab"));
    }

    // ── Step 2 tests: bracket expressions ────────────────────

    // Basic membership

    #[test]
    fn class_matches_member() {
        assert!(has_match(b"[abc]", b"b"));
    }

    #[test]
    fn named_classes_match_their_characters() {
        for (name, members, others) in [
            ("alpha", "aZé", "1_ "),
            ("digit", "09", "a٣ "),
            ("alnum", "aZé5", "_ "),
            ("upper", "AÉ", "aé1"),
            ("lower", "aé", "AÉ1"),
            ("space", " \t\r", "a_"),
            ("blank", " \t", "a\r"),
            ("punct", "!_~", "a1 "),
            ("cntrl", "\t\u{1}", "a "),
            ("graph", "a1!é", " \t"),
            ("print", "a1! é", "\t"),
            ("xdigit", "09afAF", "gé"),
        ] {
            let re = compile(format!("^[[:{name}:]]$").as_bytes());
            let not = compile(format!("^[^[:{name}:]]$").as_bytes());
            for (chars, expected) in [(members, true), (others, false)] {
                for c in chars.chars() {
                    let text = c.to_string();
                    assert_eq!(
                        re.find(text.as_bytes()).unwrap().is_some(),
                        expected,
                        "{name} {c:?}"
                    );
                    assert_eq!(
                        not.find(text.as_bytes()).unwrap().is_some(),
                        !expected,
                        "^{name} {c:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_named_class_can_share_brackets() {
        let m = compile(b"[_[:digit:]x-z-]*")
            .find(b"_1y-9a")
            .unwrap()
            .unwrap();
        assert_eq!((m.start, m.end), (0, 5));
        // Outside a second pair of brackets, [:digit:] is a set of characters.
        assert!(has_match(b"^[:digit:]*$", b"dig:it"));
    }

    #[test]
    fn a_collating_element_or_equivalence_class_is_one_character() {
        assert!(has_match(b"^[[.-.][=a=][.].]]*$", b"a-]"));
        for bad in [
            "[[:word:]]",
            "[[.ab.]]",
            "[[==]]",
            "[[:alpha:]-z]",
            "[a-[:digit:]]",
        ] {
            assert!(Regex::compile(bad.as_bytes()).is_err(), "{bad}");
        }
        assert_eq!(
            Regex::compile(b"[[:word:]]").unwrap_err(),
            "unknown character class: [:word:]"
        );
        assert_eq!(Regex::compile(b"[[:alpha]").unwrap_err(), "unmatched [:");
    }

    #[test]
    fn a_group_or_backreference_can_repeat() {
        for (pattern, text, end, group) in [
            ("\\(ab\\)*", "ababa", 4, Some((2, 4))),
            ("x\\(ab\\)*y", "xy", 2, None),
            ("\\(a*b\\)*", "aabbab", 6, Some((4, 6))),
            ("\\(a\\)\\1*b", "aaab", 4, Some((0, 1))),
            ("\\(a\\(b\\)*\\)*", "aba", 3, Some((2, 3))),
        ] {
            let m = compile(pattern.as_bytes())
                .find(text.as_bytes())
                .unwrap()
                .unwrap();
            assert_eq!((m.start, m.end, m.group(1)), (0, end, group), "{pattern}");
        }
        // A repetition can be empty only if it is the first.
        let m = compile(b"\\(c*\\)\\{1,2\\}").find(b"ccb").unwrap().unwrap();
        assert_eq!(m.group(1), Some((0, 2)));
        let m = compile(b"\\(c*\\)*\\1").find(b"ccb").unwrap().unwrap();
        assert_eq!((m.end, m.group(1)), (2, Some((0, 1))));
        assert!(has_match(b"^\\(c*\\)*\\1$", b""));
        // The second time round, the inner group took no part.
        let m = compile(b"\\(a\\(b\\)*\\)*").find(b"aba").unwrap().unwrap();
        assert_eq!(m.group(2), None);
    }

    #[test]
    fn intervals_bound_a_repeat() {
        for (pattern, text, expected) in [
            ("a\\{2\\}", "aaaa", Some(2)),
            ("a\\{2,\\}", "aaaa", Some(4)),
            ("a\\{1,3\\}", "aaaa", Some(3)),
            ("a\\{0\\}b", "b", Some(1)),
            ("^a\\{0,1\\}b", "aab", None),
            ("^a\\{3\\}", "aa", None),
            ("^\\(ab\\)\\{2\\}", "ababab", Some(4)),
            ("^\\(a\\)\\1\\{2\\}$", "aaa", Some(3)),
            ("^[[:digit:]]\\{3\\}-é\\{2\\}", "123-éé", Some(8)),
        ] {
            let m = compile(pattern.as_bytes()).find(text.as_bytes()).unwrap();
            assert_eq!(m.map(|m| m.end), expected, "{pattern}");
        }
    }

    #[test]
    fn the_longest_match_wins_over_the_greediest_start() {
        let m = compile(b"a*\\(ab\\)*").find(b"aab").unwrap().unwrap();
        assert_eq!((m.end, m.group(1)), (3, Some((1, 3))));
        let m = compile(b"a\\{0,1\\}\\(ab\\)\\{0,1\\}")
            .find(b"ab")
            .unwrap()
            .unwrap();
        assert_eq!(m.end, 2);
    }

    #[test]
    fn a_star_with_nothing_before_it_is_literal() {
        assert!(has_match(b"^*a$", b"*a"));
        assert!(has_match(b"^\\(*a\\)$", b"*a"));
        assert!(has_match(b"^a**$", b"aaa"));
    }

    #[test]
    fn a_bad_repeat_says_what_is_wrong() {
        for (pattern, reason) in [
            ("a\\{2", "unmatched \\{"),
            ("a\\{3,1\\}", "invalid repeat count: \\{3,1\\}"),
            ("a\\{x\\}", "invalid repeat count: \\{x\\}"),
            ("a\\{\\}", "invalid repeat count: \\{\\}"),
            ("a\\{256\\}", "repeat count over 255: 256"),
            ("\\{2\\}", "nothing to repeat before \\{"),
            ("a*\\{2\\}", "a repeat cannot follow a repeat"),
            (
                "\\(\\(a\\{255\\}\\)\\{255\\}\\)\\{255\\}",
                "pattern too large",
            ),
        ] {
            assert_eq!(
                Regex::compile(pattern.as_bytes()).unwrap_err(),
                reason,
                "{pattern}"
            );
        }
        assert!(Regex::compile("\\(".repeat(10_000).as_bytes()).is_err());
    }

    #[test]
    fn nested_repeats_finish() {
        let text = "a".repeat(5_000);
        for pattern in ["\\(a*\\)*b", "\\(\\(a*\\)*\\)*b", "\\(a*a*\\)\\{2,\\}b"] {
            assert!(!has_match(pattern.as_bytes(), text.as_bytes()), "{pattern}");
        }
        assert!(has_match(b"^\\(a*\\)*$", text.as_bytes()));
    }

    #[test]
    fn a_backreference_that_explodes_is_an_error() {
        let re = compile(b"\\(a*\\)\\(a*\\)\\(a*\\)\\(a*\\)\\1\\2\\3\\4b");
        let text = "a".repeat(200);
        assert!(re.find(text.as_bytes()).is_err());
    }

    #[test]
    fn class_rejects_nonmember() {
        assert!(!has_match(b"[abc]", b"d"));
    }

    #[test]
    fn class_in_context() {
        assert!(has_match(b"x[abc]y", b"xby"));
    }

    // Ranges

    #[test]
    fn range_matches_inside() {
        assert!(has_match(b"[a-z]", b"m"));
    }

    #[test]
    fn range_rejects_outside() {
        assert!(!has_match(b"[a-z]", b"M"));
    }

    #[test]
    fn multiple_ranges() {
        assert!(has_match(b"[a-zA-Z]", b"M"));
    }

    // Negation

    #[test]
    fn negated_class_matches_nonmember() {
        assert!(has_match(b"[^abc]", b"d"));
    }

    #[test]
    fn negated_class_rejects_member() {
        assert!(!has_match(b"^[^abc]$", b"a"));
    }

    #[test]
    fn negated_range_matches_outside() {
        assert!(has_match(b"[^0-9]", b"x"));
    }

    #[test]
    fn negated_range_rejects_inside() {
        assert!(!has_match(b"^[^0-9]$", b"5"));
    }

    // Edge cases: literal ] and -

    #[test]
    fn literal_close_bracket_first() {
        assert!(has_match(b"[]abc]", b"]"));
    }

    #[test]
    fn literal_dash_at_end() {
        assert!(has_match(b"[abc-]", b"-"));
    }

    #[test]
    fn literal_dash_at_start() {
        assert!(has_match(b"[-abc]", b"-"));
    }

    // Multi-byte UTF-8 members in a bracket expression (issue #13)

    #[test]
    fn class_matches_multibyte_member() {
        assert!(has_match("[é]".as_bytes(), "café".as_bytes()));
    }

    #[test]
    fn class_member_match_is_whole_sequence_not_shared_lead_byte() {
        // é (\xc3\xa9) and È (\xc3\x88) share a lead byte but are
        // different characters; a member match has to compare the
        // full sequence, not just that shared first byte.
        assert!(!has_match("[é]".as_bytes(), "È".as_bytes()));
    }

    #[test]
    fn negated_class_over_multibyte_text_consumes_whole_character() {
        // [^x] on café's é must reject by skipping the *whole*
        // 2-byte character, not the "not x" single byte \xc3 with
        // \xa9 left dangling for the next atom to trip over.
        let m = compile(b"[^x]").find("é".as_bytes()).unwrap().unwrap();
        assert_eq!((m.start, m.end), (0, 2));
    }

    #[test]
    fn a_range_can_run_between_multi_byte_characters() {
        assert!(has_match("^[а-я]*$".as_bytes(), "привет".as_bytes()));
        assert!(!has_match("[à-ÿ]".as_bytes(), b"-"));
        assert!(Regex::compile("[é-z]".as_bytes()).is_err());
    }

    // Bracket + star

    #[test]
    fn class_star_zero() {
        assert!(has_match(b"^[a-z]*$", b""));
    }

    #[test]
    fn class_star_many() {
        assert!(has_match(b"^[a-z]*$", b"hello"));
    }

    #[test]
    fn class_star_rejects() {
        assert!(!has_match(b"^[a-z]*$", b"hello!"));
    }

    #[test]
    fn one_or_more_digits() {
        assert!(has_match(b"[0-9][0-9]*", b"abc123def"));
    }

    // ── Step 3 tests: match positions ────────────────────────

    #[test]
    fn position_at_start() {
        let m = compile(b"abc").find(b"abcdef").unwrap().unwrap();
        assert_eq!(m.start, 0);
        assert_eq!(m.end, 3);
    }

    #[test]
    fn position_in_middle() {
        let m = compile(b"abc").find(b"xabcy").unwrap().unwrap();
        assert_eq!(m.start, 1);
        assert_eq!(m.end, 4);
    }

    #[test]
    fn position_dot_star() {
        let m = compile(b".*").find(b"hello").unwrap().unwrap();
        assert_eq!(m.start, 0);
        assert_eq!(m.end, 5);
    }

    #[test]
    fn position_anchored_dot_star() {
        let m = compile(b"^.*$").find(b"hello").unwrap().unwrap();
        assert_eq!(m.start, 0);
        assert_eq!(m.end, 5);
    }

    #[test]
    fn position_digits() {
        let m = compile(b"[0-9][0-9]*").find(b"abc123def").unwrap().unwrap();
        assert_eq!(m.start, 3);
        assert_eq!(m.end, 6);
    }

    // ── Greedy star (leftmost-longest) ───────────────────────

    #[test]
    fn star_is_greedy_unanchored() {
        let m = compile(b"a*").find(b"aaa").unwrap().unwrap();
        assert_eq!(m.start, 0);
        assert_eq!(m.end, 3);
    }

    #[test]
    fn star_backs_off_for_trailing_atom() {
        // .* must back off so the trailing 'c' can match
        let m = compile(b".*c").find(b"abcabc").unwrap().unwrap();
        assert_eq!(m.start, 0);
        assert_eq!(m.end, 6);
    }

    #[test]
    fn star_greedy_with_class() {
        let m = compile(b"[0-9]*").find(b"123abc").unwrap().unwrap();
        assert_eq!(m.start, 0);
        assert_eq!(m.end, 3);
    }

    #[test]
    fn star_followed_by_literal_backs_off() {
        // a*ab needs star to give up one 'a' so the literal 'a' can match
        let m = compile(b"a*ab").find(b"aaab").unwrap().unwrap();
        assert_eq!(m.start, 0);
        assert_eq!(m.end, 4);
    }

    #[test]
    fn position_no_match() {
        assert!(compile(b"xyz").find(b"hello").unwrap().is_none());
    }

    #[test]
    fn position_empty_match() {
        let m = compile(b"").find(b"hello").unwrap().unwrap();
        assert_eq!(m.start, 0);
        assert_eq!(m.end, 0);
    }

    #[test]
    fn position_dollar() {
        let m = compile(b"abc$").find(b"xabc").unwrap().unwrap();
        assert_eq!(m.start, 1);
        assert_eq!(m.end, 4);
    }

    // ── Step 4 tests: capturing groups ───────────────────────

    #[test]
    fn group_simple() {
        let m = compile(b"^\\(abc\\)$").find(b"abc").unwrap().unwrap();
        assert_eq!(m.start, 0);
        assert_eq!(m.end, 3);
        assert_eq!(m.group(1), Some((0, 3)));
    }

    #[test]
    fn group_in_context() {
        let m = compile(b"^x\\(abc\\)y$").find(b"xabcy").unwrap().unwrap();
        assert_eq!(m.group(1), Some((1, 4)));
    }

    #[test]
    fn group_two_groups() {
        let m = compile(b"^\\(ab\\)\\(cd\\)$")
            .find(b"abcd")
            .unwrap()
            .unwrap();
        assert_eq!(m.group(1), Some((0, 2)));
        assert_eq!(m.group(2), Some((2, 4)));
    }

    #[test]
    fn group_nested() {
        let m = compile(b"^\\(\\(ab\\)cd\\)$")
            .find(b"abcd")
            .unwrap()
            .unwrap();
        assert_eq!(m.group(1), Some((0, 4)));
        assert_eq!(m.group(2), Some((0, 2)));
    }

    #[test]
    fn group_with_dot() {
        let m = compile(b"^\\(.\\)$").find(b"x").unwrap().unwrap();
        assert_eq!(m.group(1), Some((0, 1)));
    }

    #[test]
    fn group_with_class() {
        let m = compile(b"^\\([a-z][a-z]*\\)$")
            .find(b"hello")
            .unwrap()
            .unwrap();
        assert_eq!(m.group(1), Some((0, 5)));
    }

    #[test]
    fn group_no_match_returns_none() {
        assert!(compile(b"\\(abc\\)").find(b"xyz").unwrap().is_none());
    }

    #[test]
    fn group_uncaptured_returns_none() {
        let m = compile(b"^\\(abc\\)$").find(b"abc").unwrap().unwrap();
        assert_eq!(m.group(2), None);
    }

    #[test]
    fn group_zero_returns_none() {
        let m = compile(b"^\\(abc\\)$").find(b"abc").unwrap().unwrap();
        assert_eq!(m.group(0), None);
    }

    #[test]
    fn group_ten_returns_none() {
        let m = compile(b"^\\(abc\\)$").find(b"abc").unwrap().unwrap();
        assert_eq!(m.group(10), None);
    }

    // Backslash escaping

    #[test]
    fn escaped_dot_is_literal() {
        assert!(has_match(b"a\\.c", b"a.c"));
        assert!(!has_match(b"a\\.c", b"abc"));
    }

    #[test]
    fn escaped_star_is_literal() {
        assert!(has_match(b"a\\*", b"a*"));
        assert!(!has_match(b"a\\*", b"aaa"));
    }

    #[test]
    fn escaped_backslash_is_literal() {
        assert!(has_match(b"a\\\\b", b"a\\b"));
    }

    // ── Step 5 tests: backreferences ─────────────────────────

    #[test]
    fn backref_simple() {
        // \(abc\)\1 matches "abcabc"
        assert!(has_match(b"^\\(abc\\)\\1$", b"abcabc"));
    }

    #[test]
    fn backref_rejects_mismatch() {
        assert!(!has_match(b"^\\(abc\\)\\1$", b"abcdef"));
    }

    #[test]
    fn backref_with_dot() {
        // \(.\)\1 matches any repeated character
        assert!(has_match(b"^\\(.\\)\\1$", b"aa"));
        assert!(!has_match(b"^\\(.\\)\\1$", b"ab"));
    }

    #[test]
    fn backref_two_groups() {
        // \(a\)\(b\)\2\1 matches "abba"
        let m = compile(b"^\\(a\\)\\(b\\)\\2\\1$")
            .find(b"abba")
            .unwrap()
            .unwrap();
        assert_eq!(m.group(1), Some((0, 1)));
        assert_eq!(m.group(2), Some((1, 2)));
    }

    #[test]
    fn backref_to_a_missing_group_is_an_error() {
        assert!(Regex::compile(b"\\1").is_err());
    }

    #[test]
    fn backref_multi_char() {
        // \(hello\).*\1 matches "hello world hello"
        assert!(has_match(b"^\\(hello\\).*\\1$", b"hello world hello"));
    }

    #[test]
    fn backref_multi_char_rejects() {
        assert!(!has_match(b"^\\(hello\\).*\\1$", b"hello world help"));
    }

    #[test]
    fn backref_with_class() {
        // \([a-z]\)\1 finds a repeated lowercase letter
        assert!(has_match(b"\\([a-z]\\)\\1", b"xaabbx"));
        assert!(!has_match(b"^\\([a-z]\\)\\1$", b"ab"));
    }

    // ── Replacement expansion tests ──────────────────────────

    #[test]
    fn replace_literal() {
        let text = b"hello world";
        let m = compile(b"world").find(text).unwrap().unwrap();
        assert_eq!(expand_replacement(b"earth", &m, text), b"earth");
    }

    #[test]
    fn replace_ampersand_whole_match() {
        let text = b"hello world";
        let m = compile(b"world").find(text).unwrap().unwrap();
        assert_eq!(expand_replacement(b"[&]", &m, text), b"[world]");
    }

    #[test]
    fn replace_escaped_ampersand() {
        let text = b"hello";
        let m = compile(b"hello").find(text).unwrap().unwrap();
        assert_eq!(expand_replacement(b"\\&", &m, text), b"&");
    }

    #[test]
    fn replace_backref_group() {
        let text = b"abcd";
        let m = compile(b"^\\(ab\\)\\(cd\\)$").find(text).unwrap().unwrap();
        assert_eq!(expand_replacement(b"\\2-\\1", &m, text), b"cd-ab");
    }

    #[test]
    fn a_replacement_group_that_captured_nothing_vanishes() {
        let text = b"abc";
        let m = compile(b"^\\(abc\\)\\(d\\)*$").find(text).unwrap().unwrap();
        // The pattern has no third group, so \3 is a 3, as in ed.
        assert_eq!(expand_replacement(b"\\1-\\2\\3", &m, text), b"abc-3");
    }

    #[test]
    fn replace_escaped_backslash() {
        let text = b"hello";
        let m = compile(b"hello").find(text).unwrap().unwrap();
        assert_eq!(expand_replacement(b"a\\\\b", &m, text), b"a\\b");
    }

    #[test]
    fn replace_ampersand_with_groups() {
        let text = b"xabcy";
        let m = compile(b"x\\(abc\\)y").find(text).unwrap().unwrap();
        // & is the whole match "xabcy", \1 is just "abc"
        assert_eq!(expand_replacement(b"&-\\1", &m, text), b"xabcy-abc");
    }

    // ── \NNN octal byte escapes ──────────────────────────────

    #[test]
    fn octal_escape_matches_us_separator() {
        // \037 = 0x1F (US, ASCII unit separator)
        assert!(has_match(b"\\037", b"a\x1fb"));
        assert!(!has_match(b"\\037", b"abc"));
    }

    #[test]
    fn octal_escape_matches_tab() {
        // \011 = 0x09 (TAB)
        assert!(has_match(b"a\\011b", b"a\tb"));
    }

    #[test]
    fn octal_escape_with_star() {
        // \040 = space; one or more spaces
        assert!(has_match(b"a\\040*b", b"a   b"));
        assert!(has_match(b"a\\040*b", b"ab"));
    }

    #[test]
    fn octal_escape_zero_byte() {
        // \000 = NUL
        assert!(has_match(b"\\000", b"x\0y"));
    }

    #[test]
    fn octal_escape_malformed_still_literal_zero() {
        // \0 with non-octal trailing falls back to literal '0'.
        assert!(has_match(b"\\0x", b"0x"));
    }

    #[test]
    fn backref_still_works_after_octal_added() {
        // Regression: \1 must remain a backreference, not be
        // re-interpreted as start of an octal.
        assert!(has_match(b"^\\(ab\\)\\1$", b"abab"));
    }

    #[test]
    fn replace_octal_escape_inserts_byte() {
        let text = b"foo bar";
        let m = compile(b" ").find(text).unwrap().unwrap();
        // \037 = 0x1F (US)
        assert_eq!(expand_replacement(b"\\037", &m, text), b"\x1f");
    }

    #[test]
    fn replace_octal_among_other_specials() {
        let text = b"foo bar";
        let m = compile(b"foo \\(bar\\)").find(text).unwrap().unwrap();
        // & captures "foo bar"; \037 inserts US; \1 inserts "bar"
        assert_eq!(
            expand_replacement(b"&\\037\\1", &m, text),
            b"foo bar\x1fbar"
        );
    }

    // ── more groups than there are slots ─────────────────────

    #[test]
    fn tenth_group_delimits_without_being_recorded() {
        // Only \\1-\\9 are addressable. A tenth group must still take
        // part in the match rather than panicking on Caps' ninth slot.
        let text = b"abcdefghij";
        let pat = b"\\(a\\)\\(b\\)\\(c\\)\\(d\\)\\(e\\)\\(f\\)\\(g\\)\\(h\\)\\(i\\)\\(j\\)";
        let m = compile(pat)
            .find(text)
            .unwrap()
            .expect("pattern should match");
        assert_eq!((m.start, m.end), (0, 10));
        assert_eq!(m.group(9), Some((8, 9)));
        assert_eq!(m.group(10), None);
    }

    #[test]
    fn many_groups_do_not_panic() {
        let text = b"aaaaaaaaaaaaaaa";
        let pat = b"\\(a\\)".repeat(15);
        assert!(compile(&pat).find(text).unwrap().is_some());
    }
}
