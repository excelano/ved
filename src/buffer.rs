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
// `filename` remembers the last filename used by `w`, so a bare `w`
// after `w foo.txt` writes back to foo.txt. Slice 11 will also set
// this when ved is invoked with a filename argument.
//
// Author: David M. Anderson
// Built with AI assistance (Claude, Anthropic)

use crate::bre::Regex;
use std::rc::Rc;

#[derive(Clone)]
pub struct Substitution {
    pub pattern: Rc<Regex>,
    pub replacement: Vec<u8>,
    pub nth: usize,
    pub global: bool,
}

struct Line {
    text: String,
    marked: bool,
}

pub struct Buffer {
    lines: Vec<Line>,
    // No line before this 0-indexed position is marked, so take_mark
    // can start its search here instead of at the top.
    first_mark: usize,
    current: usize, // 0 means empty buffer / before-first-line
    modified: bool,
    filename: Option<String>,
    // Last substitute's parsed pattern, replacement, and global
    // flag. Bare `s` reuses these. None until the first s/.../.../.
    last_subst: Option<Substitution>,
    // The last pattern an address, `s`, `g` or `v` used, which an empty
    // pattern stands for.
    last_pattern: Option<Rc<Regex>>,
}

impl Buffer {
    pub fn new() -> Self {
        Self {
            lines: Vec::new(),
            first_mark: 0,
            current: 0,
            modified: false,
            filename: None,
            last_subst: None,
            last_pattern: None,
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

    /// Insert `line` after 1-indexed position `after`. `after = 0`
    /// means insert at the very start of the buffer (the case when
    /// you run `a` on an empty buffer). Updates current to the
    /// newly inserted line.
    pub fn append_after(&mut self, after: usize, line: String) {
        self.lines.insert(
            after,
            Line {
                text: line,
                marked: false,
            },
        );
        self.current = after + 1;
        self.modified = true;
    }

    /// Fetch a line by 1-indexed position. Returns None if the
    /// address is out of range.
    pub fn line(&self, n: usize) -> Option<&str> {
        if n == 0 || n > self.lines.len() {
            None
        } else {
            Some(self.lines[n - 1].text.as_str())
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
        self.lines[n - 1] = Line {
            text: content,
            marked: false,
        };
        self.modified = true;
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

    /// Take the lines and filename of a newly loaded buffer. The last
    /// pattern and substitute belong to the session and stay.
    pub fn replace_contents(&mut self, loaded: Buffer) {
        *self = Buffer {
            last_subst: self.last_subst.take(),
            last_pattern: self.last_pattern.take(),
            ..loaded
        };
    }

    /// Delete lines from `start` to `end` (1-indexed, inclusive).
    /// Updates current to the line after the deleted range, or the
    /// new last line, or 0 if the buffer is now empty.
    pub fn delete_range(&mut self, start: usize, end: usize) {
        self.lines.drain((start - 1)..end);
        self.first_mark = self.first_mark.min(start - 1);
        self.modified = true;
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
        let mut block: Vec<Line> = self.lines.drain((start - 1)..end).collect();
        for line in &mut block {
            line.marked = false;
        }
        let count = block.len();
        let at = if after > end { after - count } else { after };
        if after > end {
            // Lines below the block moved up into its place.
            self.first_mark = self.first_mark.min(start - 1);
        }
        self.lines.splice(at..at, block);
        self.modified = true;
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
