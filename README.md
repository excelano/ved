# ved: the verbose ed

A verbose clone of [ed](https://www.gnu.org/software/ed/), the original Unix line editor, written in pure-stdlib Rust. ved adds friendly error messages, command confirmations, long-form command aliases, and a built-in help reference while preserving close compatibility so most scripts written for real ed run against ved unchanged.

**Full tutorial:** [https://excelano.com/ved/tutorial/](https://excelano.com/ved/tutorial/)

## Why

ed's one-character error messages and silent operations make it notoriously hard to learn. ved keeps ed's interface and behavior but tells you what happened: `deleted 3 lines (2-4)` instead of silence, `? no match` instead of `?`, and `help` prints a command reference without leaving the editor. If you already know ed, ved will be immediately familiar. If you're learning, ved explains what's going on.

## Install

### Debian and Ubuntu

Add the [Excelano apt repository](https://excelano.com/apt/) once (one-time setup):

```sh
curl -fsSL https://excelano.com/apt/setup.sh | sudo sh
```

Then install it, so `apt upgrade` keeps it current:

```sh
sudo apt install ved
```

Both amd64 and arm64 packages ship with every release.

### Windows

With [WinGet](https://learn.microsoft.com/windows/package-manager/), so `winget upgrade` keeps it current:

```powershell
winget install Excelano.ved
```

### Cargo

On macOS, or anywhere with a Rust toolchain, install the latest release from [crates.io](https://crates.io/crates/ved), and run the same command again to upgrade:

```sh
cargo install ved
```

There is no Homebrew formula and no macOS download. If you installed ved from the `excelano/tap` Homebrew tap, it will not be upgraded; remove it with `brew uninstall ved` and `brew untap excelano/tap`, then install with Cargo.

### Build from source

ved requires only a Rust toolchain at least as new as the `rust-version` in `Cargo.toml`. No external crates, no added C dependencies, no runtime.

```sh
cd ved
cargo build --release
```

The binary is at `target/release/ved`. To install system-wide:

```sh
make build                        # build as your user (needs cargo)
sudo make install                 # copy binary to /usr/local/bin
sudo make install PREFIX=/usr     # or specify a different prefix
make install DESTDIR=stage        # or stage the files for a package
```

To run without installing:

```sh
cargo run -- -p '* '
```

The `--` separates cargo's flags from ved's. `-p '* '` sets the command prompt (ed has no prompt by default). `P` turns the prompt on and off during a session, and shows `*` if there was no `-p`.

## Quick start

A session with the prompt set to `* `, on a two-line file:

```
$ ved -p '* ' myfile.txt
32
* ,p
Hello world
This is a test file
* 1s/Hello/Goodbye/
Goodbye world
* g/test/n
2	This is a test file
* w
wrote 34 bytes to myfile.txt
* q
```

ved prints the file's size when it opens it, confirms each change, and says how many bytes it wrote. With `-s`, it prints only what the commands ask for, as `ed -s` does.

## Commands

| Command | Long form | Description |
|---|---|---|
| `[.]a` | `append` | Append text after the addressed line (end with `.`) |
| `[.]i` | `insert` | Insert text before the addressed line (end with `.`) |
| `[.,.]c` | `change` | Replace the addressed lines with new text (end with `.`) |
| `[.,.]d` | `delete` | Delete the addressed lines |
| `[.,.]p` | `print` | Print the addressed lines |
| `[.,.]n` | `number` | Print with line numbers |
| `[.,.]l` | `list` | Print with `\t`-style escapes and other non-printing bytes as `\NNN` octal, ending `$`, folding long lines |
| `[.,.+1]j` | `join` | Join the addressed lines into one (default: `.` and next) |
| `[.]kx` | | Mark the addressed line with the letter `x` (`a` to `z`), for the address `'x` |
| `[.,.]m DEST` | | Move the addressed lines to after DEST (0 = top) |
| `[.,.]t DEST` | | Copy the addressed lines to after DEST (0 = top) |
| `[.,.]s/re/new/[g]` | | Substitute: replace regex matches in addressed lines |
| `[.,.]s` | | Repeat the last substitute (pattern, replacement, flags) |
| `[1,$]g/re/cmds` | | Global: run commands on every line matching a regex |
| `[1,$]v/re/cmds` | | Inverse global: run commands on lines NOT matching |
| `[1,$]G/re/` | | Interactive global: print each line matching a regex and read a command to run there |
| `[1,$]V/re/` | | The same for lines NOT matching |
| `[1,$]w [file]` | `write` | Write the addressed lines to a file |
| `[1,$]wq [file]` | | Write, then quit |
| `e [file]` | `edit` | Edit: replace the buffer with a file's contents (warns on unsaved changes; repeat to force) |
| `E [file]` | | Edit, discarding unsaved changes |
| `[$]r [file]` | `read` | Read: append a file's contents after the addressed line |
| `f [name]` | | Print the remembered filename, or change it to `name`, which need not exist |
| `q` | `quit` | Quit (warns on unsaved changes; repeat to force) |
| `Q` | | Quit unconditionally |
| `u` | `undo` | Undo the last command that changed the buffer; a second `u` redoes it |
| `[$]=` | | Print the addressed line number |
| `!command` | | Run a shell command (`!!` repeats the last one) |
| `h` | | Explain the last error |
| `H` | | Turn error explanations off or on; off prints a bare `?`, as ed does |
| `P` | | Turn the command prompt on or off |
| | `help` | Print the command reference |

`g` and `v` can run several commands on each line. End every line but the last with a backslash, including the text that `a`, `i` and `c` enter:

```
g/TODO/s//DONE/\
a\
checked by hand
```

The list cannot include `g`, `G`, `v`, `V`, `u` or a command that quits or edits another file. ved checks the whole list before it changes anything.

`G` and `V` ask for a different command on each line. An empty line skips it, and `&` repeats the last command given. A command that fails ends the `G`. `a`, `i`, `c` and the global commands cannot be used there.

A backslash at the end of a line also puts a newline in the replacement of `s`, which splits the line.

`e`, `r` and `w` take a `!command` in place of a file: `r !date` reads what the command prints, and `w !sort` sends it the lines, which does not count as saving them. In a shell command `%` stands for the current filename and `\%` for a percent sign. Commands run with `sh`, or with `cmd` on Windows, and ved says so when one fails. A script can run them too, so read a ved script from someone else before you run it.

Any command except `e`, `E`, `f`, `q`, `Q`, `r`, `w` and `!` can end in `p`, `n` or `l`, which prints the current line afterwards: `2dp` deletes line 2 and prints the line that took its place. The long names take no suffix.

## Addresses

Addresses specify which lines a command operates on. Most commands default to the current line (`.`).

| Address | Meaning |
|---|---|
| `5` | Line 5 |
| `.` | Current line |
| `$` | Last line |
| `+3` / `-1` | Relative to current line |
| `$-5`, `/re/+1` | An offset from any other address; offsets add up, so `5-3+1` is line 3 |
| `,` | All lines (shorthand for `1,$`) |
| `;` | Current line to end (shorthand for `.,$`) |
| `2,7` | Lines 2 through 7 |
| `2,` / `,7` / `;7` | Short for `2,2`, `1,7` and `.,7` |
| `/re/;+3` | Like a comma, but line `/re/` becomes the current line first, so `+3` counts from it |
| `1,2,3` | Only the last two addresses count: `2,3` |
| `'x` | The line marked with `kx` |
| `/re/` | Next line matching `re`, searching forward (wraps at the end) |
| `?re?` | Next line matching `re`, searching backward (wraps at the start) |

The closing delimiter of a search address, or of `g` and `v`, can be omitted if the pattern runs to the end of the line: `/re` alone (no command letter after it) searches and prints, the same as `5` alone jumps to line 5 and prints it.

## Regular expressions

ved implements POSIX Basic Regular Expressions (BRE) with its own engine. No external regex library.

| Syntax | Meaning |
|---|---|
| `.` | Any single character |
| `*` | Zero or more of the preceding character, class, group or backreference |
| `\{2\}` / `\{2,\}` / `\{2,5\}` | Exactly 2, at least 2, or 2 to 5 of it (counts go up to 255) |
| `^` / `$` | Start / end of line anchors |
| `[abc]` | Character class: matches a, b, or c |
| `[^abc]` | Negated class: matches anything except a, b, c |
| `[a-z]` | Range: any character from a to z |
| `[[:alpha:]]` | Named class: `alpha`, `digit`, `alnum`, `upper`, `lower`, `space`, `blank`, `punct`, `cntrl`, `graph`, `print` or `xdigit` |
| `\(...\)` | Capturing group |
| `\1` ... `\9` | Backreference to captured group |
| `\0NN` | Octal byte literal (3-digit, leading zero, range `\000`-`\077`) |

A named class can sit beside other members, as in `[[:alpha:]_-]`, and includes accented and non-Latin letters; `digit` and `xdigit` are ASCII only.

Of the matches that start earliest in the line, the longest wins. A group that repeats keeps what it matched last.

A pattern ved cannot use, such as one with an unclosed bracket, is an error that says what is wrong. So are GNU's word boundaries `\<` and `\>`, which are not in POSIX.

An empty pattern stands for the last one used in an address, `s`, `g` or `v`: after `/foo/`, `s//bar/` replaces `foo`.

In replacement strings: `&` expands to the whole match, `\1`-`\9` expand to captured groups, `\&` is a literal ampersand, `\0NN` inserts the corresponding byte. The leading-zero requirement keeps `\1`-`\9` reserved for backreferences; `\037` is the ASCII unit separator, `\011` is tab, `\033` is escape.

## As your default editor

ed was the original Unix `$EDITOR`, and because ved follows ed's interface it
serves the same role: it takes the file as an argument, writes your changes back
when you `w`, and exits zero on `q`. That is the contract `git`,
`crontab -e`, and `sudoedit` expect, so ved slots straight in:

```sh
export EDITOR=ved
```

`EDITOR` names the line-editor slot, which is where ved belongs: tools reach for
it as the fallback when no full-screen editor is set. As with ed, ved opens to a
silent prompt rather than printing the file, so `,p` is the first thing to type
when git hands you a commit-message template: it prints the buffer, you edit it
with the usual ed commands, then `w` and `q`. Quitting without writing leaves the
file untouched, and git declines the empty commit.

For the `VISUAL` slot (the interactive, cursor-driven editor), [nved](https://github.com/excelano/nved)
is the companion: a descendant of ved that edits the printed block in place
without taking over the screen or disturbing your scrollback.

## Implementation

Pure-stdlib Rust, one module per concern. Zero dependencies, no external crates, no C of its own: catching a signal calls the C library that Rust already links.

### Limitations

These limitations are inherited from ed and intentional, since changing them would make ved not-an-ed-clone:

- **Newline-only record model.** Lines are delimited by `\n`. A `\r` before the `\n` is the last character of the line, as in ed, so a file with CRLF endings is written back with them, and `l` shows it as `\r`. The ASCII information separators (RS, GS, FS, US) used in some text formats as record separators do *not* create addressable lines: a file using RS to separate records but no newlines loads as a single ved line. Use `l` to make embedded separators visible within a line.
- **UTF-8 only.** Files are read via `std::fs::read_to_string`, which rejects invalid UTF-8. ved is a text editor, not a binary editor. UTF-8 text with multi-byte characters works; arbitrary binary does not. If a file carries a UTF-16 BOM or looks like UTF-7 (the `+ACI-` escape from Scoutbook exports), ved prints a warning with the `iconv` command needed to convert it. A UTF-16 file does not load. A file with the UTF-7 marker is valid UTF-8 and loads and saves as it is, because ved cannot tell a UTF-7 export from UTF-8 text that happens to contain `+ACI-`.

## License

MIT. See [LICENSE](LICENSE).
