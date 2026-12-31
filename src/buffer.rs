// The text buffer that ved edits.
//
// Lines are 1-indexed externally, matching ed's address syntax: line
// 1 is the first line, $ is the last, and 0 is a sentinel meaning
// "before the first line" (which is what `a` on an empty buffer
// effectively writes against).
//
// The `current` field tracks ed's "current line" concept — the line
// that most commands default to when no address is given. After most
// operations current points at the last line touched.
//
// `modified` flips to true on any mutation and clears on a successful
// whole-buffer write. It's what `q` consults to decide whether to
// warn about unsaved changes.
//
// Each line carries a mark for `g` and `v`, which mark the lines that
// match and then visit them. A mark is attached to its line, not its
// number, so it moves when lines are inserted, deleted or moved above it
// and disappears when its line is deleted, moved or changed.
//
// `k` marks a line with a letter by the line's id. An edit gives a changed
// line a new id, so its mark is lost, and undo brings both back.
//
// `filename` remembers the last filename used by `w`, so a bare `w`
// after `w foo.txt` writes back to foo.txt. Slice 11 will also set
// this when ved is invoked with a filename argument.
//
// Author: David M. Anderson
// Built with AI assistance (Claude, Anthropic)

use crate::bre::Regex;
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone)]
pub struct Substitution {
    pub pattern: Rc<Regex>,
    pub replacement: Vec<u8>,
    pub nth: usize,
    pub global: bool,
}

#[derive(Clone)]
struct Line {
    text: String,
    /// What a `k` mark refers to.
    id: u64,
    marked: bool,
}

/// A change to the lines: `inserted` lines now at the 0-indexed position
/// `at` took the place of `removed`.
struct Edit {
    at: usize,
    inserted: usize,
    removed: Vec<Line>,
}

/// What one command did to the buffer, with the current line and the
/// modified flag as they were before it.
struct Change {
    edits: Vec<Edit>,
    current: usize,
    modified: bool,
}

pub struct Buffer {
    lines: Vec<Line>,
    // No line before this 0-indexed position is marked, so take_mark
    // can start its search here instead of at the top.
    first_mark: usize,
    next_id: u64,
    // The id of the line `k` marked with each letter.
    letters: HashMap<char, u64>,
    current: usize, // 0 means empty buffer / before-first-line
    modified: bool,
    filename: Option<String>,
    // Last substitute's parsed pattern, replacement, and global
    // flag. Bare `s` reuses these. None until the first s/.../.../.
    last_subst: Option<Substitution>,
    // The last pattern an address, `s`, `g` or `v` used, which an empty
    // pattern stands for.
    last_pattern: Option<Rc<Regex>>,
    // What `!!` runs again.
    last_shell_command: Option<String>,
    // The current line when the running command began, until it makes
    // its first edit.
    unchanged_since: Option<usize>,
    last_change: Option<Change>,
}

impl Buffer {
    pub fn new() -> Self {
        Self {
            lines: Vec::new(),
            first_mark: 0,
            next_id: 0,
            letters: HashMap::new(),
            current: 0,
            modified: false,
            filename: None,
            last_subst: None,
            last_pattern: None,
            last_shell_command: None,
            unchanged_since: None,
            last_change: None,
        }
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn current(&self) -> usize {
        self.current
    }

    /// Set the current line. Used by commands like `p` and `n` to
    /// match ed's behavior of leaving the current line at the end
    /// of whatever range they touched.
    pub fn set_current(&mut self, n: usize) {
        self.current = n;
    }

    /// Note that a command is about to run, so that everything it does,
    /// including the text it reads, is undone as one change.
    pub fn begin_command(&mut self) {
        self.unchanged_since = Some(self.current);
    }

    /// Put `new` in place of the `count` lines at the 0-indexed position
    /// `at`, and record the edit for undo. Every change goes through here.
    fn splice(&mut self, at: usize, count: usize, new: Vec<Line>) {
        if let Some(current) = self.unchanged_since.take() {
            self.last_change = Some(Change {
                edits: Vec::new(),
                current,
                modified: self.modified,
            });
        }
        let inserted = new.len();
        let removed: Vec<Line> = self.lines.splice(at..at + count, new).collect();
        self.modified = true;
        let Some(change) = &mut self.last_change else {
            return;
        };
        match change.edits.last_mut() {
            // Lines added one after another are one edit.
            Some(last) if count == 0 && at == last.at + last.inserted => last.inserted += inserted,
            _ => change.edits.push(Edit {
                at,
                inserted,
                removed,
            }),
        }
    }

    /// Reverse the last change, which makes the reversal the last change,
    /// so that a second undo redoes it. Returns false if there is no
    /// change to undo.
    pub fn undo(&mut self) -> bool {
        let Some(change) = self.last_change.take() else {
            return false;
        };
        self.unchanged_since = Some(self.current);
        for edit in change.edits.into_iter().rev() {
            self.splice(edit.at, edit.inserted, edit.removed);
        }
        self.current = change.current;
        self.modified = change.modified;
        self.clear_marks();
        true
    }

    pub fn forget_undo(&mut self) {
        self.last_change = None;
    }

    /// Insert `line` after 1-indexed position `after`. `after = 0`
    /// means insert at the very start of the buffer (the case when
    /// you run `a` on an empty buffer). Updates current to the
    /// newly inserted line.
    pub fn append_after(&mut self, after: usize, line: String) {
        let line = self.new_line(line);
        self.splice(after, 0, vec![line]);
        self.current = after + 1;
    }

    fn new_line(&mut self, text: String) -> Line {
        self.next_id += 1;
        Line {
            text,
            id: self.next_id,
            marked: false,
        }
    }

    /// Mark line `n` with `letter`, which takes it off any other line.
    pub fn set_letter(&mut self, letter: char, n: usize) {
        self.letters.insert(letter, self.lines[n - 1].id);
    }

    /// The line `k` marked with `letter`, if it is still in the buffer.
    pub fn line_with_letter(&self, letter: char) -> Option<usize> {
        let id = self.letters.get(&letter)?;
        self.lines.iter().position(|l| l.id == *id).map(|i| i + 1)
    }

    /// Fetch a line by 1-indexed position. Returns None if the
    /// address is out of range.
    pub fn line(&self, n: usize) -> Option<&str> {
        if n == 0 || n > self.lines.len() {
            None
        } else {
            Some(&self.lines[n - 1].text)
        }
    }

    pub fn is_modified(&self) -> bool {
        self.modified
    }

    /// Called by `w` after a successful whole-buffer write. A
    /// partial-range write does NOT clear modified, since the
    /// buffer still differs from any single file on disk.
    pub fn mark_saved(&mut self) {
        self.modified = false;
        if let Some(change) = &mut self.last_change {
            change.modified = true;
        }
    }

    pub fn filename(&self) -> Option<&str> {
        self.filename.as_deref()
    }

    pub fn set_filename(&mut self, name: String) {
        self.filename = Some(name);
    }

    /// Replace the content of 1-indexed line `n`, which clears its
    /// mark. Sets the buffer as modified. Panics if `n` is out of range.
    pub fn replace_line(&mut self, n: usize, content: String) {
        let line = self.new_line(content);
        self.splice(n - 1, 1, vec![line]);
    }

    /// The last `s/re/new/` parsed, which a bare `s` repeats.
    pub fn last_subst(&self) -> Option<&Substitution> {
        self.last_subst.as_ref()
    }

    pub fn set_last_subst(&mut self, subst: Substitution) {
        self.last_subst = Some(subst);
    }

    pub fn set_last_pattern(&mut self, pattern: Rc<Regex>) {
        self.last_pattern = Some(pattern);
    }

    /// The pattern to match with: `pattern` itself, which becomes the
    /// last one used if it compiles, or the last one used if `pattern`
    /// is empty.
    pub fn recall_pattern(&mut self, pattern: &[u8]) -> Result<Rc<Regex>, String> {
        if !pattern.is_empty() {
            self.last_pattern = Some(Rc::new(Regex::compile(pattern)?));
        }
        self.last_pattern
            .clone()
            .ok_or_else(|| "no previous pattern".to_string())
    }

    pub fn last_shell_command(&self) -> Option<&str> {
        self.last_shell_command.as_deref()
    }

    pub fn set_last_shell_command(&mut self, command: String) {
        self.last_shell_command = Some(command);
    }

    /// Take the lines and filename of a newly loaded buffer. The last
    /// pattern, substitute and shell command belong to the session and stay.
    pub fn replace_contents(&mut self, loaded: Buffer) {
        *self = Buffer {
            last_subst: self.last_subst.take(),
            last_pattern: self.last_pattern.take(),
            last_shell_command: self.last_shell_command.take(),
            ..loaded
        };
    }

    /// Delete lines from `start` to `end` (1-indexed, inclusive).
    /// Updates current to the line after the deleted range, or the
    /// new last line, or 0 if the buffer is now empty.
    pub fn delete_range(&mut self, start: usize, end: usize) {
        self.splice(start - 1, end + 1 - start, Vec::new());
        self.first_mark = self.first_mark.min(start - 1);
        if self.lines.is_empty() {
            self.current = 0;
        } else if start <= self.lines.len() {
            self.current = start;
        } else {
            self.current = self.lines.len();
        }
    }

    /// Move lines `start..=end` to after line `after`, which must lie
    /// outside the range. The moved lines lose their marks. Returns the
    /// new 1-indexed position of the first moved line.
    pub fn move_range(&mut self, start: usize, end: usize, after: usize) -> usize {
        let mut block = self.lines[start - 1..end].to_vec();
        for line in &mut block {
            line.marked = false;
        }
        let count = block.len();
        if after == start - 1 {
            // The lines are there already, which leaves nothing to undo.
            self.lines[start - 1..end].clone_from_slice(&block);
            self.modified = true;
            return start;
        }
        self.splice(start - 1, count, Vec::new());
        let at = if after > end { after - count } else { after };
        if after > end {
            // Lines below the block moved up into its place.
            self.first_mark = self.first_mark.min(start - 1);
        }
        self.splice(at, 0, block);
        at + 1
    }

    /// Mark line `n`, and clear its mark if `marked` is false.
    pub fn set_mark(&mut self, n: usize, marked: bool) {
        self.lines[n - 1].marked = marked;
        if marked {
            self.first_mark = self.first_mark.min(n - 1);
        }
    }

    /// Clear the first marked line's mark and return its 1-indexed
    /// number, or None when no line is marked.
    pub fn take_mark(&mut self) -> Option<usize> {
        let found = self.lines[self.first_mark..].iter().position(|l| l.marked);
        match found {
            Some(offset) => {
                let i = self.first_mark + offset;
                self.lines[i].marked = false;
                self.first_mark = i + 1;
                Some(i + 1)
            }
            None => {
                self.first_mark = self.lines.len();
                None
            }
        }
    }

    pub fn clear_marks(&mut self) {
        for line in &mut self.lines {
            line.marked = false;
        }
        self.first_mark = self.lines.len();
    }
}
