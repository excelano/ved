// ved - the verbose ed
// A verbose clone of ed with friendly errors,
// confirmations, long-form command aliases, and a built-in
// help system. Written in pure-stdlib Rust.
//
// Author: David M. Anderson
// Built with AI assistance (Claude, Anthropic)

mod address;
mod bre;
mod buffer;
mod enc;
mod shell;
mod signals;

use address::Spec;
use buffer::{Buffer, Substitution};
use signals::Input;
use std::env;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();

    let options = match parse_args(&args) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("ved: {e}");
            eprintln!("try 'ved --help' for usage information");
            return ExitCode::from(2);
        }
    };

    run_repl(&options)
}

struct Options {
    prompt: Option<String>,
    filename: Option<String>,
    silent: bool,
}

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut prompt: Option<String> = None;
    let mut filename: Option<String> = None;
    let mut silent = false;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "-p" | "--prompt" => {
                i += 1;
                if i >= args.len() {
                    return Err(format!("{arg} requires a value"));
                }
                prompt = Some(args[i].clone());
            }
            s if s.starts_with("--prompt=") => {
                prompt = Some(s["--prompt=".len()..].to_string());
            }
            "-s" | "--script" => silent = true,
            "-h" | "--help" => {
                print_usage();
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("ved {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            s if s.starts_with('-') => {
                return Err(format!("unknown option: {s}"));
            }
            _ => {
                filename = Some(arg.clone());
            }
        }
        i += 1;
    }
    Ok(Options {
        prompt,
        filename,
        silent,
    })
}

fn print_usage() {
    println!("ved - the verbose ed");
    println!();
    println!("Usage: ved [OPTIONS] [FILE]");
    println!();
    println!("Options:");
    println!("  -p, --prompt <STRING>   Set the command prompt");
    println!(
        "  -s, --script            Print only what commands ask for: no byte counts or confirmations"
    );
    println!("  -h, --help              Show this help message and exit");
    println!("  -V, --version           Show version information and exit");
}

/// The main read-eval-print loop. Reads commands from stdin one line
/// at a time, dispatches them, and prints any output. Exits on EOF
/// or on the q/quit command.
///
/// The loop has three modes. In *command mode* each input line is
/// parsed by `dispatch` and the resulting `Action` is applied. In
/// *input mode* (entered by `a`) every input line goes verbatim
/// into the buffer until the user types a single `.` on a line. In
/// *interactive mode* (entered by `G` and `V`) it goes to each marked
/// line in turn, prints it, and reads one command to run there.
fn run_repl(options: &Options) -> ExitCode {
    let filename = options.filename.as_deref();
    let mut messages = Messages::new(options);
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut reader = stdin.lock();
    let mut line = String::new();
    let mut buffer = Buffer::new();
    // The text that `a`, `i` or `c` is reading, in input mode.
    let mut text_input: Option<TextInput> = None;
    let mut interactive: Option<Interactive> = None;
    // ed's "unsaved changes" guard. The first `q` or `e` on a modified
    // buffer flips this on and prints a warning instead of acting. A
    // second `q` or `e` straight after it goes ahead; any other command
    // but `h` in between resets it.
    let mut modified_warned = false;
    let mut had_error = false;
    let exit = |had_error: bool| {
        if had_error {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        }
    };

    signals::catch();

    // If a filename was given on the command line, load it.
    if let Some(f) = filename {
        match load_file(f, &mut buffer) {
            Ok(LoadOutcome::Loaded(bytes)) => {
                messages.emit(&mut out, Action::Confirm(format!("{bytes}")));
            }
            Ok(LoadOutcome::NewFile) => {
                messages.emit(&mut out, Action::Confirm(format!("{f}: new file")));
            }
            Err(e) => {
                had_error = messages.emit(&mut out, Action::Error(e));
            }
        }
    }

    loop {
        if let Some(global) = &interactive {
            match buffer.take_mark() {
                Some(n) => {
                    buffer.set_current(n);
                    messages.emit(&mut out, print_current(&buffer, global.print));
                }
                None => interactive = None,
            }
        }

        // ed shows the prompt only in command mode, never in input
        // mode — input mode is meant to feel like raw typing.
        if text_input.is_none()
            && interactive.is_none()
            && messages.prompting
            && (write!(out, "{}", messages.prompt).is_err() || out.flush().is_err())
        {
            return ExitCode::FAILURE;
        }

        line.clear();
        match signals::read_line(&mut reader, &mut line) {
            Ok(Input::HungUp) => return save_hangup(&buffer),
            // The lines already entered stay, as in ed; the one being typed
            // goes.
            Ok(Input::Interrupted) => {
                text_input = None;
                interactive = None;
                buffer.clear_marks();
                messages.interrupted(&mut out);
                modified_warned = false;
                had_error = true;
                continue;
            }
            Ok(Input::End) if interactive.is_some() => {
                messages.emit(
                    &mut out,
                    Action::Error("unexpected end of input".to_string()),
                );
                had_error = true;
                interactive = None;
                buffer.clear_marks();
                continue;
            }
            Ok(Input::End) => {
                if let Some(input) = text_input.take() {
                    had_error |= messages.emit(&mut out, input.finish(&mut buffer));
                }
                if buffer.is_modified() && !modified_warned {
                    messages.warn_modified(&mut out);
                    modified_warned = true;
                    had_error = true;
                    continue;
                }
                return exit(had_error);
            }
            Ok(Input::Line) => {}
            Err(e) => {
                eprintln!("ved: read error: {e}");
                return ExitCode::FAILURE;
            }
        }

        // Strip just the line terminator, not all trailing whitespace
        // — a user typing "  hello   " into the buffer should keep
        // their trailing spaces. trim_end() would eat them.
        let trimmed = line.trim_end_matches('\n').trim_end_matches('\r');

        if let Some(input) = &mut text_input {
            if trimmed != "." {
                input.enter(trimmed, &mut buffer);
            } else if let Some(input) = text_input.take() {
                had_error |= messages.emit(&mut out, input.finish(&mut buffer));
            }
            continue;
        }

        let mut command = trimmed.to_string();
        let mut cut_off = false;
        let mut interrupted = false;
        while is_continued(&command) && !cut_off && !interrupted {
            line.clear();
            match signals::read_line(&mut reader, &mut line) {
                Ok(Input::HungUp) => return save_hangup(&buffer),
                Ok(Input::Interrupted) => interrupted = true,
                Ok(Input::End) => cut_off = true,
                Ok(Input::Line) => {
                    command.push('\n');
                    command.push_str(line.trim_end_matches('\n').trim_end_matches('\r'));
                }
                Err(e) => {
                    eprintln!("ved: read error: {e}");
                    return ExitCode::FAILURE;
                }
            }
        }
        if cut_off || interrupted {
            if interrupted {
                messages.interrupted(&mut out);
                modified_warned = false;
            } else {
                messages.emit(
                    &mut out,
                    Action::Error("unexpected end of input".to_string()),
                );
            }
            had_error = true;
            interactive = None;
            buffer.clear_marks();
            continue;
        }

        let mut emit = |action| {
            messages.emit(&mut out, action);
        };
        let action = match &mut interactive {
            Some(global) => global.run(&command, &mut buffer, &mut emit),
            None => dispatch(&command, &mut buffer, &mut emit),
        };
        // A command that fails ends the `G`, and so does the warning about
        // unsaved changes.
        if action.failed() || matches!(action, Action::Quit | Action::EditModified(_)) {
            interactive = None;
            buffer.clear_marks();
        }
        let action = match action {
            Action::EditModified(args) if modified_warned => run_edit(&mut buffer, &args),
            other => other,
        };
        match action {
            Action::EditModified(_) => {
                messages.warn_modified(&mut out);
                modified_warned = true;
                had_error = true;
            }
            Action::Quit => {
                if buffer.is_modified() && !modified_warned {
                    messages.warn_modified(&mut out);
                    modified_warned = true;
                    had_error = true;
                } else {
                    return exit(had_error);
                }
            }
            Action::ForceQuit => {
                return exit(had_error);
            }
            Action::ConfirmAndQuit(msg) => {
                messages.emit(&mut out, Action::Confirm(msg));
                return exit(had_error);
            }
            Action::EnterInputMode(input) => {
                text_input = Some(input);
                modified_warned = false;
            }
            Action::EnterInteractive(global) => {
                interactive = Some(global);
                modified_warned = false;
            }
            Action::Done => {
                modified_warned = false;
            }
            // `h` after a terse warning must not make `q` warn again.
            Action::ExplainLastError => {
                messages.emit(&mut out, Action::ExplainLastError);
            }
            output => {
                had_error |= messages.emit(&mut out, output);
                modified_warned = false;
            }
        }
    }
}

/// Save unsaved changes when the terminal goes away: to `ed.hup` in the current
/// directory, or in the home directory where that cannot be written, as ed does.
fn save_hangup(buffer: &Buffer) -> ExitCode {
    if !buffer.is_modified() || buffer.is_empty() {
        return ExitCode::SUCCESS;
    }
    let mut text = String::new();
    for n in 1..=buffer.len() {
        if let Some(line) = buffer.line(n) {
            text.push_str(line);
            text.push('\n');
        }
    }
    let home = env::var_os("HOME").map(|home| PathBuf::from(home).join("ed.hup"));
    let saved = [Some(PathBuf::from("ed.hup")), home]
        .into_iter()
        .flatten()
        .any(|path| std::fs::write(path, &text).is_ok());
    if saved {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// What the REPL should do after handling one input line.
enum Action {
    Quit,
    ForceQuit,
    ConfirmAndQuit(String),
    /// The results of one command, in order.
    Batch(Vec<Action>),
    /// `e` on a modified buffer, carrying its argument. The loop
    /// warns the first time and runs the edit the second.
    EditModified(String),
    EnterInputMode(TextInput),
    EnterInteractive(Interactive),
    Done,
    /// Output the user asked for, such as the lines `p` prints.
    Print(String),
    /// What ved says about a command it carried out, such as a byte
    /// count. `-s` suppresses these.
    Confirm(String),
    /// How a shell command failed. This is not an error, but `-s` does not
    /// hide it: it goes to stderr then.
    ShellFailure(String),
    Error(String),
    /// `s` matched none of its lines: an error, except inside `g` and
    /// `v`, which go on to the next marked line.
    NothingSubstituted,
    ExplainLastError,
    ToggleErrorExplanations,
    TogglePrompt,
}

/// What ved prints and how: `-s` silences confirmations, `H` turns
/// error explanations off and on, `h` explains the last error, and `P`
/// turns the prompt on and off.
struct Messages {
    silent: bool,
    explain_errors: bool,
    last_error: Option<String>,
    prompt: String,
    prompting: bool,
}

impl Messages {
    fn new(options: &Options) -> Self {
        Self {
            silent: options.silent,
            explain_errors: true,
            last_error: None,
            prompt: options.prompt.clone().unwrap_or_else(|| "*".to_string()),
            prompting: options.prompt.is_some(),
        }
    }

    /// Carry out an output action and return whether it reported an error.
    fn emit(&mut self, out: &mut impl Write, action: Action) -> bool {
        match action {
            Action::Print(msg) => {
                let _ = writeln!(out, "{msg}");
            }
            Action::Confirm(msg) => {
                if !self.silent {
                    let _ = writeln!(out, "{msg}");
                }
            }
            Action::ShellFailure(msg) => {
                let _ = if self.silent {
                    writeln!(io::stderr(), "{msg}")
                } else {
                    writeln!(out, "{msg}")
                };
            }
            Action::Error(msg) => {
                let _ = if self.explain_errors {
                    writeln!(out, "? {msg}")
                } else {
                    writeln!(out, "?")
                };
                self.last_error = Some(msg);
                return true;
            }
            Action::ExplainLastError => self.explain_last_error(out),
            Action::ToggleErrorExplanations => {
                self.explain_errors = !self.explain_errors;
                let state = if self.explain_errors { "on" } else { "off" };
                self.emit(out, Action::Confirm(format!("error explanations {state}")));
                if self.explain_errors {
                    self.explain_last_error(out);
                }
            }
            Action::TogglePrompt => self.prompting = !self.prompting,
            Action::Batch(actions) => {
                return actions
                    .into_iter()
                    .fold(false, |err, a| self.emit(out, a) | err);
            }
            _ => {}
        }
        false
    }

    fn explain_last_error(&self, out: &mut impl Write) {
        if let Some(msg) = &self.last_error {
            let _ = writeln!(out, "{msg}");
        }
    }

    /// Say that Ctrl-C ended what was being typed, on a line below its `^C`.
    fn interrupted(&mut self, out: &mut impl Write) {
        let _ = writeln!(out);
        self.emit(out, Action::Error("interrupted".to_string()));
    }

    fn warn_modified(&mut self, out: &mut impl Write) {
        self.emit(out, Action::Error("warning: buffer modified".to_string()));
    }
}

impl Action {
    fn failed(&self) -> bool {
        match self {
            Action::Error(_) => true,
            Action::Batch(actions) => actions.iter().any(Action::failed),
            _ => false,
        }
    }
}

/// Dispatch a single command line. `g` and `v` hand the output of each
/// step to `emit`; anything else is returned.
///
/// Two-stage parse: first peel any address spec off the front of
/// `cmd`, then decide what to do based on the command letter that
/// follows. Each command knows its own default for an empty spec
/// (most default to the current line).
fn dispatch(cmd: &str, buf: &mut Buffer, emit: &mut dyn FnMut(Action)) -> Action {
    buf.begin_command();
    match run_command(cmd, buf, emit) {
        Action::NothingSubstituted => Action::Error("no match".to_string()),
        action => action,
    }
}

fn run_command(cmd: &str, buf: &mut Buffer, emit: &mut dyn FnMut(Action)) -> Action {
    let cmd = cmd.trim_start();

    // Bare Enter is shorthand for `+1p` — advance to the next line
    // and print it. This is how you walk through a file in ed.
    if cmd.is_empty() {
        if buf.is_empty() {
            return Action::Error("invalid address".to_string());
        }
        let next = buf.current() + 1;
        if next > buf.len() {
            return Action::Error("invalid address".to_string());
        }
        buf.set_current(next);
        return match buf.line(next) {
            Some(s) => Action::Print(s.to_string()),
            None => Action::Error("invalid address".to_string()),
        };
    }

    let (spec, rest) = match Spec::parse(cmd) {
        Ok(parsed) => parsed,
        Err(e) => return Action::Error(e),
    };

    // An address alone goes to that line and prints it. For a range, that
    // is its last line.
    if rest.is_empty() {
        return match spec.resolve_target(buf) {
            Ok(0) => Action::Error("invalid address".to_string()),
            Ok(n) => {
                buf.set_current(n);
                Action::Print(buf.line(n).unwrap_or_default().to_string())
            }
            Err(e) => Action::Error(e),
        };
    }

    let (command, suffix) = split_print_suffix(rest);
    let action = run_addressed(&spec, command, buf, emit);
    print_after(action, suffix, buf)
}

/// Run a command whose addresses and print suffix have been split off.
fn run_addressed(
    spec: &Spec,
    rest: &str,
    buf: &mut Buffer,
    emit: &mut dyn FnMut(Action),
) -> Action {
    if !spec.is_empty()
        && let Some(name) = without_addresses(rest)
    {
        return Action::Error(format!("{name} takes no address"));
    }

    // Stage one: commands that take no arguments after the letter.
    // Exact-match these so we don't have to deal with `q` matching
    // the front of `quit`.
    match rest {
        "q" | "quit" => return Action::Quit,
        "a" | "append" => {
            return match spec.resolve_target(buf) {
                Ok(n) => {
                    buf.set_current(n);
                    Action::EnterInputMode(TextInput::new(n))
                }
                Err(e) => Action::Error(e),
            };
        }
        "i" | "insert" => {
            // Insert before the target is append after the line above
            // it, so the input-mode loop always appends. 0i and 1i
            // both insert at the top, as in ed.
            return match spec.resolve_target(buf) {
                Ok(n) => {
                    buf.set_current(n.saturating_sub(1));
                    Action::EnterInputMode(TextInput::new(n))
                }
                Err(e) => Action::Error(e),
            };
        }
        "c" | "change" => {
            // Change: delete the addressed range, then enter input
            // mode positioned to append where the deleted range
            // started. Equivalent to `d` followed by `i` at the same
            // address, in one command. On an empty buffer, resolve
            // errors out — there's nothing to change.
            let range = match spec.resolve(buf) {
                Ok(r) => r,
                Err(e) => return Action::Error(e),
            };
            let start = range.start;
            buf.delete_range(range.start, range.end);
            let no_text = buf.current();
            buf.set_current(start.saturating_sub(1));
            return Action::EnterInputMode(TextInput::new(no_text));
        }
        "d" | "delete" => return run_delete(spec, buf),
        "j" | "join" => return run_join(spec, buf),
        "=" => {
            return match spec.resolve_target_or_last(buf) {
                Ok(n) => Action::Print(n.to_string()),
                Err(e) => Action::Error(e),
            };
        }
        "h" => return Action::ExplainLastError,
        "H" => return Action::ToggleErrorExplanations,
        "P" => return Action::TogglePrompt,
        "help" => return run_help(),
        "u" | "undo" => {
            return if buf.undo() {
                Action::Confirm("undid the last change".to_string())
            } else {
                Action::Error("nothing to undo".to_string())
            };
        }
        "Q" => return Action::ForceQuit,
        _ => {}
    }

    // `p`, `n` and `l` combine, as in `pn`.
    let print = match rest {
        "print" => "p",
        "number" => "n",
        "list" => "l",
        letters => letters,
    };
    if let Some(mode) = PrintMode::parse_command(print) {
        return run_print(spec, buf, mode);
    }

    // Stage two: commands with arguments. Take the command letter as
    // a character and pass the rest as the argument string. Splitting
    // with the iterator rather than a byte offset keeps a multi-byte
    // first character from slicing `rest` off a char boundary.
    let (first, args) = match split_command(rest) {
        Some(parts) => parts,
        None => return Action::Error(format!("unknown command: {rest}")),
    };
    match first {
        'e' if buf.is_modified() => Action::EditModified(args.to_string()),
        'e' | 'E' => run_edit(buf, args),
        'f' => run_filename(buf, args),
        'r' => run_read(spec, buf, args),
        'g' => run_global(spec, buf, args, false, emit),
        'v' => run_global(spec, buf, args, true, emit),
        'G' => run_interactive_global(spec, buf, args, false),
        'V' => run_interactive_global(spec, buf, args, true),
        's' => run_substitute(spec, buf, args),
        '!' => run_shell(buf, args),
        'w' => match args.strip_prefix('q') {
            Some(file) if file.trim_start().starts_with('!') => {
                Action::Error("wq needs a file; use w !command, then q".to_string())
            }
            Some(file) if file.is_empty() || file.starts_with(char::is_whitespace) => {
                match run_write(spec, buf, file) {
                    Action::Confirm(msg) => Action::ConfirmAndQuit(msg),
                    other => other,
                }
            }
            _ => run_write(spec, buf, args),
        },
        'k' => run_mark(spec, buf, args),
        'm' => run_move(spec, buf, args),
        't' => run_transfer(spec, buf, args),
        _ => Action::Error(format!("unknown command: {rest}")),
    }
}

/// The name of the command, if it is one that takes no address.
fn without_addresses(command: &str) -> Option<&str> {
    if command.starts_with('!') {
        return Some("!");
    }
    let name = command.split_whitespace().next()?;
    matches!(
        name,
        "e" | "edit" | "E" | "f" | "h" | "H" | "help" | "P" | "q" | "quit" | "Q" | "u" | "undo"
    )
    .then_some(name)
}

/// Split the `p`, `n` or `l` suffix off a command that takes no arguments:
/// `dp` is `d`, then `p`.
fn split_print_suffix(command: &str) -> (&str, Option<PrintMode>) {
    if command.starts_with(['a', 'c', 'd', 'h', 'H', 'i', 'j', 'P', 'u', '='])
        && let Some(mode) = PrintMode::parse(&command[1..])
    {
        return (&command[..1], Some(mode));
    }
    (command, None)
}

/// Print the current line after a command that had a print suffix, unless
/// it failed.
fn print_after(action: Action, suffix: Option<PrintMode>, buf: &Buffer) -> Action {
    match (action, suffix) {
        (action, None) => action,
        (action @ Action::Error(_), _) => action,
        (Action::EnterInputMode(input), print) => {
            Action::EnterInputMode(TextInput { print, ..input })
        }
        (action, Some(mode)) => Action::Batch(vec![action, print_current(buf, mode)]),
    }
}

fn print_current(buf: &Buffer, mode: PrintMode) -> Action {
    let n = buf.current();
    match buf.line(n) {
        Some(line) => Action::Print(format_line(n, line, mode)),
        None => Action::Error("invalid address".to_string()),
    }
}

/// Split a stage-two command into its letter and its argument string.
///
/// `e`, `f`, `r` and `w` take a filename, so the letter must be followed by
/// whitespace or the end of the line: `wfoo` is an error, as in ed, and
/// cannot write to a file named `foo`. That rule is what makes the long
/// forms `edit`, `read` and `write` unambiguous. `wq` is the one
/// exception, handled in the `w` arm.
fn split_command(rest: &str) -> Option<(char, &str)> {
    for (long, letter) in [("edit", 'e'), ("read", 'r'), ("write", 'w')] {
        if let Some(args) = rest.strip_prefix(long)
            && (args.is_empty() || args.starts_with(char::is_whitespace))
        {
            return Some((letter, args));
        }
    }
    let mut chars = rest.chars();
    let first = chars.next()?;
    let args = chars.as_str();
    let takes_filename = matches!(first, 'e' | 'E' | 'f' | 'r' | 'w');
    let is_wq = first == 'w'
        && args
            .strip_prefix('q')
            .is_some_and(|f| f.is_empty() || f.starts_with(char::is_whitespace));
    if takes_filename && !is_wq && !(args.is_empty() || args.starts_with(char::is_whitespace)) {
        return None;
    }
    Some((first, args))
}

/// Global command: scan the addressed range for lines matching
/// (or not matching, if `invert` is true) a pattern, then execute
/// a command on each one. Default address: whole buffer (1,$).
///
/// `g/pattern/p` is literally "global regex print" — the ancestor
/// of the grep command.
///
/// Delete is special-cased (reverse iteration to keep line numbers
/// stable). All other commands dispatch through the normal path.
fn run_global(
    spec: &Spec,
    buf: &mut Buffer,
    args: &str,
    invert: bool,
    emit: &mut dyn FnMut(Action),
) -> Action {
    let (pattern, list) = match split_global(args) {
        Ok(parts) => parts,
        Err(e) => return Action::Error(e),
    };
    // Refuse a list that cannot run before moving dot or changing a line.
    let steps = match parse_command_list(list) {
        Ok(steps) => steps,
        Err(e) => return Action::Error(e),
    };

    if let Err(e) = mark_matches(spec, buf, &pattern, invert) {
        return Action::Error(e);
    }

    // A plain `d` deletes only the marked lines, so delete them bottom
    // to top, where each removal is cheap.
    if matches!(steps.as_slice(), [step] if step.command == "d") {
        let marked: Vec<usize> = std::iter::from_fn(|| buf.take_mark()).collect();
        for &n in marked.iter().rev() {
            buf.delete_range(n, n);
        }
        if let Some(&last) = marked.last() {
            let after_last = last + 1 - marked.len();
            buf.set_current(after_last.min(buf.len()));
        }
        return Action::Done;
    }

    // Anything else runs once per marked line, with that line current.
    // The first error stops the loop, as in ed. A substitute that
    // matches nothing is not an error here.
    while let Some(n) = buf.take_mark() {
        buf.set_current(n);
        for step in &steps {
            let action = match run_command(step.command, buf, emit) {
                Action::EnterInputMode(mut input) => {
                    for line in &step.text {
                        input.enter(line, buf);
                    }
                    input.finish(buf)
                }
                action => action,
            };
            if action.failed() {
                buf.clear_marks();
                return action;
            }
            emit(action);
        }
    }
    Action::Done
}

/// Split the arguments of a global command into its pattern and what
/// follows it.
fn split_global(args: &str) -> Result<(Vec<u8>, &str), String> {
    let Some((&delim, after_delim)) = args.as_bytes().split_first() else {
        return Err("no delimiter".to_string());
    };
    if !valid_delimiter(delim) {
        return Err("invalid delimiter".to_string());
    }
    match bre::scan_pattern(after_delim, delim) {
        Some((pattern, rest)) => Ok((pattern, std::str::from_utf8(rest).unwrap_or_default())),
        // The closing delimiter can be left out if nothing follows it.
        None if !after_delim.contains(&b'\n') => Ok((after_delim.to_vec(), "")),
        None => Err("unterminated pattern".to_string()),
    }
}

/// Mark every line that matches, or with `invert` every line that does
/// not, for the caller to visit. A mark belongs to its line, so a command
/// that inserts, deletes or moves other lines leaves it in place. A line
/// that a command moves or changes loses its mark and is not visited, as
/// in ed.
fn mark_matches(spec: &Spec, buf: &mut Buffer, pattern: &[u8], invert: bool) -> Result<(), String> {
    let range = spec.resolve_or_whole(buf)?;
    let re = buf.recall_pattern(pattern)?;
    buf.clear_marks();
    buf.forget_undo();
    for n in range.start..=range.end {
        let line = buf.line(n).unwrap_or_default();
        match re.find(line.as_bytes()) {
            Ok(found) if found.is_some() != invert => buf.set_mark(n, true),
            Ok(_) => {}
            Err(e) => {
                buf.clear_marks();
                return Err(e);
            }
        }
    }
    Ok(())
}

/// `G` and `V`: mark the lines, and leave it to the main loop to visit
/// them, since each one takes a command from the input.
fn run_interactive_global(spec: &Spec, buf: &mut Buffer, args: &str, invert: bool) -> Action {
    let (pattern, suffix) = match split_global(args) {
        Ok(parts) => parts,
        Err(e) => return Action::Error(e),
    };
    let Some(print) = PrintMode::parse(if suffix.is_empty() { "p" } else { suffix }) else {
        return Action::Error(format!("unknown suffix: {suffix}"));
    };
    match mark_matches(spec, buf, &pattern, invert) {
        Ok(()) => Action::EnterInteractive(Interactive { print, last: None }),
        Err(e) => Action::Error(e),
    }
}

/// A `G` or `V` that is visiting its lines.
struct Interactive {
    print: PrintMode,
    /// The last command run, which `&` repeats.
    last: Option<String>,
}

impl Interactive {
    /// Run the command given for one line. Everything the `G` does is
    /// undone at once, so this does not begin a command of its own.
    fn run(&mut self, command: &str, buf: &mut Buffer, emit: &mut dyn FnMut(Action)) -> Action {
        let command = match (command, self.last.take()) {
            ("", last) => {
                self.last = last;
                return Action::Done;
            }
            ("&", Some(last)) => last,
            ("&", None) => return Action::Error("no previous command".to_string()),
            _ => command.to_string(),
        };
        if let Some(name) = refused_in_interactive(&command) {
            return Action::Error(format!("cannot use {name} inside G or V"));
        }
        let action = run_command(&command, buf, emit);
        self.last = Some(command);
        match action {
            Action::NothingSubstituted => Action::Done,
            action => action,
        }
    }
}

/// The text that `a`, `i` or `c` reads. Each line goes after the current one.
struct TextInput {
    /// The current line if no text is entered.
    no_text: Option<usize>,
    print: Option<PrintMode>,
}

impl TextInput {
    fn new(no_text: usize) -> TextInput {
        TextInput {
            no_text: Some(no_text),
            print: None,
        }
    }

    fn enter(&mut self, line: &str, buf: &mut Buffer) {
        self.no_text = None;
        buf.append_after(buf.current(), line.to_string());
    }

    fn finish(self, buf: &mut Buffer) -> Action {
        if let Some(n) = self.no_text {
            buf.set_current(n);
        }
        self.print
            .map_or(Action::Done, |mode| print_current(buf, mode))
    }
}

/// One command of the list `g` and `v` run, with the text it enters if it
/// is `a`, `i` or `c`.
struct Step<'a> {
    command: &'a str,
    text: Vec<&'a str>,
}

/// Split what follows the pattern of `g` or `v` into commands. Every line
/// but the last ends with a backslash. An empty list means `p`.
fn parse_command_list(list: &str) -> Result<Vec<Step<'_>>, String> {
    if list.trim_start().is_empty() {
        return Ok(vec![Step {
            command: "p",
            text: Vec::new(),
        }]);
    }
    let mut steps = Vec::new();
    let mut rest = Some(list);
    while let Some(input) = rest {
        let input = input.trim_start();
        let (_, parsed) = Spec::parse(input)?;
        let start = input.len() - parsed.len();
        let fields = start + substitute_fields(parsed);
        let (tail, mut after) = split_continued(&input[fields..]);
        let line = &input[..fields + tail.len()];
        let (command, _) = split_print_suffix(&line[start..]);
        if let Some(name) = refused_in_global(command) {
            return Err(format!("cannot use {name} inside g or v"));
        }
        let mut text = Vec::new();
        if matches!(command, "a" | "append" | "i" | "insert" | "c" | "change") {
            if after.is_none() {
                return Err(
                    "a, i and c inside g or v need text: end every line but the last with \\"
                        .to_string(),
                );
            }
            while let Some(input) = after {
                let (entered, next) = split_continued(input);
                after = next;
                if entered == "." {
                    break;
                }
                text.push(entered);
            }
        }
        steps.push(Step {
            command: line,
            text,
        });
        rest = after;
    }
    Ok(steps)
}

/// Split `input` at its first line that ends with a backslash, dropping
/// the backslash and the newline.
fn split_continued(input: &str) -> (&str, Option<&str>) {
    let bytes = input.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        match (bytes[i], bytes[i + 1]) {
            (b'\\', b'\n') => return (&input[..i], Some(&input[i + 2..])),
            (b'\\', _) => i += 2,
            _ => i += 1,
        }
    }
    (input, None)
}

/// The length of the `s/re/new/` at the front of `command`, whose
/// replacement can have newlines of its own, or 0 for any other command.
fn substitute_fields(command: &str) -> usize {
    let Some((&delim, fields)) = command
        .strip_prefix('s')
        .and_then(|args| args.as_bytes().split_first())
        .filter(|(delim, _)| valid_delimiter(**delim) && **delim != b'\\')
    else {
        return 0;
    };
    let rest = bre::scan_pattern(fields, delim)
        .and_then(|(_, replacement)| scan_delimited(replacement, delim))
        .map_or(0, |(_, rest)| rest.len());
    command.len() - rest
}

/// The name of a command that makes no sense for each line of a `g`:
/// one that replaces the buffer, ends the session, or is itself global.
fn refused_in_global(command: &str) -> Option<&str> {
    match command {
        "u" | "undo" | "q" | "quit" | "Q" => return Some(command),
        _ => {}
    }
    match split_command(command)? {
        ('g' | 'G' | 'v' | 'V' | 'e' | 'E' | '!', _) => Some(&command[..1]),
        ('w', args) if args.starts_with('q') => Some("wq"),
        _ => None,
    }
}

/// The name of a command that `G` and `V` do not run: one that reads text
/// or is itself global.
fn refused_in_interactive(command: &str) -> Option<&str> {
    let (_, rest) = Spec::parse(command.trim_start()).ok()?;
    let (command, _) = split_print_suffix(rest);
    if matches!(command, "a" | "append" | "i" | "insert" | "c" | "change") {
        return Some(command);
    }
    command
        .starts_with(['g', 'G', 'v', 'V'])
        .then(|| &command[..1])
}

/// True if `line` goes on to the next one: it is a `g`, `v` or `s` that
/// ends with a backslash that is not itself escaped.
fn is_continued(line: &str) -> bool {
    let backslashes = line.bytes().rev().take_while(|&b| b == b'\\').count();
    backslashes % 2 == 1
        && matches!(Spec::parse(line.trim_start()), Ok((_, rest)) if rest.starts_with(['g', 'v', 's']))
}

/// Print a command reference.
fn run_help() -> Action {
    Action::Print(
        "\
ved commands (addresses shown in brackets are optional):

  [.]a, append          Append text after the addressed line. End with '.'
  [.]i, insert          Insert text before the addressed line. End with '.'
  [.,.]c, change        Replace the addressed lines with new text. End with '.'
  [.,.]d, delete        Delete the addressed lines
  [.,.]p, print         Print the addressed lines
  [.,.]n, number        Print with line numbers
  [.,.]l, list          Print with \\t-style escapes and \\NNN octal, ending $
  [.,.+1]j, join        Join the addressed lines into one (default: . and next)
  [.]kx                 Mark the addressed line with the letter x, for 'x
  [.,.]m DEST           Move the addressed lines to after DEST (0 = top)
  [.,.]t DEST           Copy the addressed lines to after DEST (0 = top)
  [.,.]s/re/new/[g]     Substitute: replace regex match in addressed lines
  [.,.]s                Repeat the last substitute (pattern, replacement, flags)
  [1,$]g/re/cmds        Global: run commands on lines matching regex
  [1,$]v/re/cmds        Inverse global: run commands on lines NOT matching regex
                        End every line of cmds but the last with \\.
  [1,$]G/re/            Print each line matching regex and read a command to run there.
                        Enter skips the line, & repeats the last command.
  [1,$]V/re/            The same for lines NOT matching regex
  [1,$]w, write [file]  Write the addressed lines to file
  [1,$]wq [file]        Write, then quit
  [$]r, read [file]     Read file in after the addressed line
  e, edit [file]        Replace the buffer with file (warns if buffer modified)
  E [file]              Replace the buffer with file, discarding changes
  f [name]              Print the remembered filename, or change it to name
  q, quit               Quit (warns if buffer modified, repeat to force)
  Q                     Quit, discarding changes
  u, undo               Undo the last change; again, redo it
  [$]=                  Print the addressed line number
  !command              Run a shell command; !! repeats the last one.
                        e, r and w take !command in place of a file.
                        % in a command is the current filename.
  p, n or l after a command prints the current line when it is done, as in 2dp
  h                     Explain the last error
  H                     Turn error explanations off or on
  P                     Turn the command prompt on or off
  help                  Show this help

Addresses: 1 (line 1), $ (last), . (current), +N/-N (relative), , (all), ; (current to end),
           2,5 (lines 2 to 5), 2;+3 (the same, but counting from line 2)
           'x (the line marked x), /re/ (next matching line),
           ?re? (previous matching line)
           Any address can take offsets: $-5, /re/+1
Regex: an empty one repeats the last one used, as in s//new/
       . (any char), * (zero or more), ^ $ (anchors), [abc] [^abc] [a-z] (classes)
       \\(...\\) (capture group), \\1-\\9 (backreference)
Replacement: & (whole match), \\1-\\9 (group), \\& (literal &)"
            .to_string(),
    )
}

/// Delete the addressed lines. Default address: current line.
/// Updates current to the line after the deleted range, or the
/// new last line.
fn run_delete(spec: &Spec, buf: &mut Buffer) -> Action {
    let range = match spec.resolve(buf) {
        Ok(r) => r,
        Err(e) => return Action::Error(e),
    };
    let count = range.end - range.start + 1;
    buf.delete_range(range.start, range.end);
    if count == 1 {
        Action::Confirm(format!("deleted line {}", range.start))
    } else {
        Action::Confirm(format!(
            "deleted {count} lines ({}-{})",
            range.start, range.end
        ))
    }
}

/// Join the addressed lines into a single line at the start of the
/// range. Default address is `.,.+1` — bare `j` joins the current
/// line with the next, matching ed. A single-line range is a silent
/// no-op that leaves the current line alone. The joined line is the literal
/// concatenation: ed does not insert separators.
fn run_join(spec: &Spec, buf: &mut Buffer) -> Action {
    let range = match spec.resolve_or_pair_with_next(buf) {
        Ok(r) => r,
        Err(e) => return Action::Error(e),
    };
    if range.start == range.end {
        return Action::Done;
    }
    let mut joined = String::new();
    for n in range.start..=range.end {
        if let Some(line) = buf.line(n) {
            joined.push_str(line);
        }
    }
    buf.replace_line(range.start, joined);
    buf.delete_range(range.start + 1, range.end);
    buf.set_current(range.start);
    let count = range.end - range.start + 1;
    Action::Confirm(format!(
        "joined {count} lines ({}-{}) into line {}",
        range.start, range.end, range.start
    ))
}

/// Mark the addressed line with a letter, which `'x` then addresses.
/// The current line stays as it is.
fn run_mark(spec: &Spec, buf: &mut Buffer, args: &str) -> Action {
    let mut chars = args.chars();
    let Some(letter) = chars.next().filter(char::is_ascii_lowercase) else {
        return Action::Error("k needs a letter from a to z".to_string());
    };
    let rest = chars.as_str();
    let suffix = PrintMode::parse(rest);
    if suffix.is_none() && !rest.is_empty() {
        return Action::Error(format!("unknown suffix: {rest}"));
    }
    let range = match spec.resolve(buf) {
        Ok(r) => r,
        Err(e) => return Action::Error(e),
    };
    buf.set_letter(letter, range.end);
    print_after(Action::Done, suffix, buf)
}

/// Parse the destination of `m` or `t` and the print suffix after it.
fn parse_dest(arg: &str, buf: &mut Buffer) -> Result<(usize, Option<PrintMode>), String> {
    let (dest, rest) = address::parse_dest(arg, buf)?;
    let suffix = PrintMode::parse(rest);
    if suffix.is_none() && !rest.is_empty() {
        return Err(format!("unknown suffix: {rest}"));
    }
    Ok((dest, suffix))
}

/// Move the addressed range to after a destination address.
/// `2,4m6` moves lines 2-4 to after line 6. The destination may be
/// 0 ("before line 1") so a range can be moved to the top. ed
/// forbids moving a range into itself, so dest in `[start, end]`
/// is an error.
fn run_move(spec: &Spec, buf: &mut Buffer, dest_arg: &str) -> Action {
    let range = match spec.resolve(buf) {
        Ok(r) => r,
        Err(e) => return Action::Error(e),
    };
    let (dest, suffix) = match parse_dest(dest_arg, buf) {
        Ok(parsed) => parsed,
        Err(e) => return Action::Error(e),
    };
    if dest >= range.start && dest <= range.end {
        return Action::Error("invalid destination".to_string());
    }
    let count = range.end - range.start + 1;
    let first = buf.move_range(range.start, range.end, dest);
    buf.set_current(first + count - 1);
    let done = Action::Confirm(format!(
        "moved {count} lines ({}-{}) to after {dest}",
        range.start, range.end
    ));
    print_after(done, suffix, buf)
}

/// Copy the addressed range to after a destination address. Like
/// `m` but the source lines stay in place. The destination may be
/// 0 ("before line 1"). Unlike `m`, the destination may be inside
/// the source range — you get the original plus a copy.
fn run_transfer(spec: &Spec, buf: &mut Buffer, dest_arg: &str) -> Action {
    let range = match spec.resolve(buf) {
        Ok(r) => r,
        Err(e) => return Action::Error(e),
    };
    let (dest, suffix) = match parse_dest(dest_arg, buf) {
        Ok(parsed) => parsed,
        Err(e) => return Action::Error(e),
    };
    let lines: Vec<String> = (range.start..=range.end)
        .filter_map(|n| buf.line(n).map(str::to_string))
        .collect();
    let count = lines.len();
    for (at, line) in (dest..).zip(lines) {
        buf.append_after(at, line);
    }
    buf.set_current(dest + count);
    let done = Action::Confirm(format!(
        "copied {count} lines ({}-{}) to after {dest}",
        range.start, range.end
    ));
    print_after(done, suffix, buf)
}

/// How to print lines: as they are, or with `n` numbers, `l` escapes, or
/// both.
#[derive(Clone, Copy)]
struct PrintMode {
    numbered: bool,
    escaped: bool,
}

impl PrintMode {
    /// Parse a run of `p`, `n` and `l`, each at most once.
    fn parse(letters: &str) -> Option<PrintMode> {
        let count = |letter| letters.matches(letter).count();
        let (p, n, l) = (count('p'), count('n'), count('l'));
        let valid = !letters.is_empty() && p + n + l == letters.len() && p.max(n).max(l) == 1;
        valid.then_some(PrintMode {
            numbered: n == 1,
            escaped: l == 1,
        })
    }

    /// Parse `p`, `n` or `l` as a command, along with its print suffix.
    fn parse_command(command: &str) -> Option<PrintMode> {
        let (letter, suffix) = command.split_at_checked(1)?;
        let mode = PrintMode::parse(letter)?;
        if suffix.is_empty() {
            return Some(mode);
        }
        let suffix = PrintMode::parse(suffix)?;
        Some(PrintMode {
            numbered: mode.numbered || suffix.numbered,
            escaped: mode.escaped || suffix.escaped,
        })
    }
}

/// Print the addressed lines in `mode` and make the last one current.
fn run_print(spec: &Spec, buf: &mut Buffer, mode: PrintMode) -> Action {
    let range = match spec.resolve(buf) {
        Ok(r) => r,
        Err(e) => return Action::Error(e),
    };

    let mut output = String::new();
    for n in range.start..=range.end {
        if n > range.start {
            output.push('\n');
        }
        if let Some(line) = buf.line(n) {
            output.push_str(&format_line(n, line, mode));
        }
    }

    buf.set_current(range.end);
    Action::Print(output)
}

fn format_line(n: usize, line: &str, mode: PrintMode) -> String {
    let line = if mode.escaped {
        render_list_line(line)
    } else {
        line.to_string()
    };
    if mode.numbered {
        format!("{n}\t{line}")
    } else {
        line
    }
}

/// Render a line for the `l` (list) command, as POSIX describes it: a
/// backslash and the characters with C escapes (`\a \b \t \v \f \r`)
/// are written as escapes, every other byte outside printable ASCII as
/// `\NNN` octal, and `$` marks the end. Non-ASCII bytes are octal too, so
/// a non-breaking space cannot hide among spaces. Long lines fold with a
/// backslash and newline once a line has `LIST_WIDTH` columns, which is
/// where GNU ed folds; POSIX leaves the width to the implementation.
fn render_list_line(line: &str) -> String {
    let mut out = String::new();
    let mut col = 0;
    for b in line.bytes() {
        let unit = match b {
            b'\\' => "\\\\".to_string(),
            0x07 => "\\a".to_string(),
            0x08 => "\\b".to_string(),
            b'\t' => "\\t".to_string(),
            0x0B => "\\v".to_string(),
            0x0C => "\\f".to_string(),
            b'\r' => "\\r".to_string(),
            0x20..=0x7E => (b as char).to_string(),
            _ => format!("\\{b:03o}"),
        };
        if col >= LIST_WIDTH {
            out.push_str("\\\n");
            col = 0;
        }
        col += unit.len();
        out.push_str(&unit);
    }
    out.push('$');
    out
}

const LIST_WIDTH: usize = 76;

/// What `load_file` did. A missing file is not an error: ed remembers
/// the name so a later `w` creates it, so we report it distinctly.
enum LoadOutcome {
    Loaded(usize),
    NewFile,
}

/// Append the lines of a file to the buffer and set its filename.
fn load_file(filename: &str, buf: &mut Buffer) -> Result<LoadOutcome, String> {
    enc::warn_if_non_utf8(filename);
    // Windows reports a directory as not found if its name ends with a
    // backslash.
    if std::path::Path::new(filename).is_dir() {
        return Err(format!("cannot open {filename}: is a directory"));
    }
    let content = match std::fs::read_to_string(filename) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            buf.set_filename(filename.to_string());
            buf.mark_saved();
            return Ok(LoadOutcome::NewFile);
        }
        Err(e) => return Err(format!("cannot open {filename}: {e}")),
    };
    let bytes = content.len();

    for line in split_lines(&content) {
        buf.append_after(buf.len(), line.to_string());
    }
    buf.set_filename(filename.to_string());
    buf.mark_saved();

    Ok(LoadOutcome::Loaded(bytes))
}

/// Split file contents into lines on `\n` alone. A `\r` before the
/// `\n` stays in the line, as it does in ed, so a file with CRLF endings
/// is written back with them.
fn split_lines(content: &str) -> std::str::SplitTerminator<'_, char> {
    content.split_terminator('\n')
}

/// Run a shell command and say when it is done, as ed does with a `!`.
fn run_shell(buf: &mut Buffer, args: &str) -> Action {
    let status = expand_shell_command(buf, args).and_then(|command| shell::run(&command));
    match status {
        Ok(status) => {
            let done = Action::Confirm("!".to_string());
            match shell::failure(status) {
                Some(failure) => Action::Batch(vec![Action::ShellFailure(failure), done]),
                None => done,
            }
        }
        Err(e) => Action::Error(e),
    }
}

/// Expand what follows a `!` into the command to run, and remember it. If
/// a `!` or `%` was replaced, print the command first, as ed does.
fn expand_shell_command(buf: &mut Buffer, input: &str) -> Result<String, String> {
    let (command, replaced) = shell::expand(input, buf.filename(), buf.last_shell_command())?;
    if replaced {
        // The output may be closed, which must not stop a script.
        let _ = writeln!(io::stdout(), "{command}");
    }
    buf.set_last_shell_command(command.clone());
    Ok(command)
}

/// Confirm what `e`, `r` or `w` did with a shell command, and say so if the
/// command failed.
fn confirm_shell(message: String, status: std::process::ExitStatus) -> Action {
    let message = Action::Confirm(message);
    match shell::failure(status) {
        Some(failure) => Action::Batch(vec![message, Action::ShellFailure(failure)]),
        None => message,
    }
}

/// Edit: replace the buffer with the contents of a file. The file is
/// loaded into a new buffer, so a failed load leaves the old one as it
/// was. The unsaved-changes check is the caller's: `e` goes through the
/// loop's warning, `E` does not.
fn run_edit(buf: &mut Buffer, args: &str) -> Action {
    let filename_arg = args.trim_start();
    if let Some(input) = filename_arg.strip_prefix('!') {
        return edit_shell_output(buf, input);
    }

    let filename = if filename_arg.is_empty() {
        match buf.filename() {
            Some(f) => f.to_string(),
            None => return Action::Error("no current filename".to_string()),
        }
    } else {
        filename_arg.to_string()
    };

    let mut fresh = Buffer::new();
    let action = match load_file(&filename, &mut fresh) {
        Ok(LoadOutcome::Loaded(bytes)) => Action::Confirm(format!("{bytes}")),
        Ok(LoadOutcome::NewFile) => Action::Confirm(format!("{filename}: new file")),
        Err(e) => return Action::Error(e),
    };
    buf.replace_contents(fresh);
    action
}

/// `e !command`: the buffer's filename stays, since the command is not one.
fn edit_shell_output(buf: &mut Buffer, input: &str) -> Action {
    let output = expand_shell_command(buf, input).and_then(|command| shell::read(&command));
    let (content, status) = match output {
        Ok(output) => output,
        Err(e) => return Action::Error(e),
    };
    let mut fresh = Buffer::new();
    for line in split_lines(&content) {
        fresh.append_after(fresh.len(), line.to_string());
    }
    fresh.mark_saved();
    if let Some(filename) = buf.filename() {
        fresh.set_filename(filename.to_string());
    }
    buf.replace_contents(fresh);
    confirm_shell(content.len().to_string(), status)
}

/// Print the remembered filename, after changing it if one is given.
fn run_filename(buf: &mut Buffer, args: &str) -> Action {
    let name = args.trim_start();
    if name.starts_with('!') {
        return Action::Error("f needs a filename, not a shell command".to_string());
    }
    if !name.is_empty() {
        buf.set_filename(name.to_string());
    }
    match buf.filename() {
        Some(name) => Action::Print(name.to_string()),
        None => Action::Error("no current filename".to_string()),
    }
}

/// Read: append the contents of a file after the addressed line.
/// Default address: last line ($).
fn run_read(spec: &Spec, buf: &mut Buffer, args: &str) -> Action {
    let filename_arg = args.trim_start();

    let after = match spec.resolve_target_or_last(buf) {
        Ok(n) => n,
        Err(e) => return Action::Error(e),
    };

    if let Some(input) = filename_arg.strip_prefix('!') {
        let output = expand_shell_command(buf, input).and_then(|command| shell::read(&command));
        return match output {
            Ok((content, status)) => {
                insert_lines(buf, after, &content);
                confirm_shell(content.len().to_string(), status)
            }
            Err(e) => Action::Error(e),
        };
    }

    let filename = if filename_arg.is_empty() {
        match buf.filename() {
            Some(f) => f.to_string(),
            None => return Action::Error("no current filename".to_string()),
        }
    } else {
        filename_arg.to_string()
    };

    enc::warn_if_non_utf8(&filename);
    let content = match std::fs::read_to_string(&filename) {
        Ok(c) => c,
        Err(e) => return Action::Error(format!("cannot open {filename}: {e}")),
    };
    insert_lines(buf, after, &content);

    if buf.filename().is_none() {
        buf.set_filename(filename);
    }

    Action::Confirm(content.len().to_string())
}

fn insert_lines(buf: &mut Buffer, after: usize, content: &str) {
    for (insert_at, line) in (after..).zip(split_lines(content)) {
        buf.append_after(insert_at, line.to_string());
    }
}

/// Substitute: apply a regex replacement to the addressed lines.
/// The `args` string is everything after the `s` letter, e.g.
/// `/old/new/g`. The first character is the delimiter. A bare `s`
/// with no arguments repeats the last substitute (pattern,
/// replacement, and global flag), erroring if none has run yet.
fn run_substitute(spec: &Spec, buf: &mut Buffer, args: &str) -> Action {
    let args = args.as_bytes();
    let range = match spec.resolve(buf) {
        Ok(r) => r,
        Err(e) => return Action::Error(e),
    };

    let (subst, mode) = if args.is_empty() {
        match buf.last_subst() {
            Some(last) => {
                let last = last.clone();
                buf.set_last_pattern(last.pattern.clone());
                (last, None)
            }
            None => return Action::Error("no previous substitute".to_string()),
        }
    } else {
        let delim = args[0];
        if !valid_delimiter(delim) {
            return Action::Error("invalid delimiter".to_string());
        }
        let rest = &args[1..];

        let (pattern, rest) = match bre::scan_pattern(rest, delim) {
            Some(r) => r,
            None => return Action::Error("unterminated pattern".to_string()),
        };

        // Leaving out the closing delimiter prints the line, as `p` does.
        let (replacement, rest) = scan_delimited(rest, delim).unwrap_or((rest, b"p"));

        let replacement = if replacement == b"%" {
            match buf.last_subst() {
                Some(last) => last.replacement.clone(),
                None => return Action::Error("no previous substitute".to_string()),
            }
        } else {
            replacement.to_vec()
        };
        let (nth, global, mode) = match parse_suffix(rest) {
            Ok(s) => s,
            Err(e) => return Action::Error(e),
        };
        let pattern = match buf.recall_pattern(&pattern) {
            Ok(re) => re,
            Err(e) => return Action::Error(e),
        };
        let subst = Substitution {
            pattern,
            replacement,
            nth,
            global,
        };
        buf.set_last_subst(subst.clone());
        (subst, mode)
    };

    let mut last_modified_line = None;
    // A newline in the replacement splits a line, which moves the rest.
    let mut added = 0;

    for n in range.start..=range.end {
        let n = n + added;
        let line = match buf.line(n) {
            Some(l) => l.to_string(),
            None => continue,
        };
        let line_bytes = line.as_bytes();

        let new_line = substitute(
            &subst.pattern,
            line_bytes,
            &subst.replacement,
            subst.nth,
            subst.global,
        );
        let new_line = match new_line {
            Ok(new_line) => new_line,
            Err(e) => return Action::Error(e),
        };

        if let Some(new_bytes) = new_line {
            // Always valid UTF-8: `line_bytes` and `replacement` are
            // both valid UTF-8 (they come from `str`), the BRE
            // engine's `.` and bracket atoms consume whole
            // characters, and every match/group/octal-escape byte
            // range therefore lands on a character boundary.
            let new_str = String::from_utf8(new_bytes).expect("substitution result is valid UTF-8");
            let mut last = n;
            for (i, piece) in new_str.split('\n').enumerate() {
                if i == 0 {
                    buf.replace_line(n, piece.to_string());
                } else {
                    buf.append_after(last, piece.to_string());
                    last += 1;
                }
            }
            added += last - n;
            last_modified_line = Some(last);
        }
    }

    match last_modified_line {
        Some(n) => {
            buf.set_current(n);
            match buf.line(n) {
                Some(line) => match mode {
                    Some(mode) => Action::Print(format_line(n, line, mode)),
                    None => Action::Confirm(line.to_string()),
                },
                None => Action::Error("invalid address".to_string()),
            }
        }
        None => Action::NothingSubstituted,
    }
}

/// POSIX allows any character but space and newline. The fields are
/// scanned byte by byte, so ved also requires it to be one byte.
fn valid_delimiter(delim: u8) -> bool {
    delim.is_ascii() && !matches!(delim, b' ' | b'\n')
}

/// Split a replacement from what follows it at the first unescaped
/// `delim`, or return None if there is no closing delimiter. Escapes are
/// skipped, not interpreted, so the replacement expander, which knows
/// what they mean, sees what the user typed. It reads an escaped
/// delimiter as the literal character.
fn scan_delimited(input: &[u8], delim: u8) -> Option<(&[u8], &[u8])> {
    let mut i = 0;
    while i < input.len() {
        if input[i] == delim {
            return Some((&input[..i], &input[i + 1..]));
        }
        if input[i] == b'\\' && i + 1 < input.len() {
            i += 2;
        } else {
            i += 1;
        }
    }
    None
}

/// Parse what follows the replacement in `s/re/new/`: a count, `g`,
/// and at most one of `p`, `l` and `n`, each at most once. A count and
/// `g` together are an error, as in GNU ed; POSIX leaves them
/// unspecified.
fn parse_suffix(rest: &[u8]) -> Result<(usize, bool, Option<PrintMode>), String> {
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    let nth = if digits == 0 {
        1
    } else {
        match std::str::from_utf8(&rest[..digits])
            .ok()
            .and_then(|d| d.parse().ok())
        {
            Some(n) if n > 0 => n,
            _ => return Err("invalid count".to_string()),
        }
    };
    let flags = String::from_utf8_lossy(&rest[digits..]);
    let global = digits == 0 && flags.contains('g');
    let print = if global {
        flags.replacen('g', "", 1)
    } else {
        flags.into_owned()
    };
    let mode = PrintMode::parse(&print);
    if mode.is_none() && !print.is_empty() {
        return Err(format!("unknown suffix: {}", String::from_utf8_lossy(rest)));
    }
    Ok((nth, global, mode))
}

/// Replace matches of `re` in `text`: the `nth` match (counting from 1),
/// and with `global` every match after it too. Returns None if nothing
/// was replaced.
///
/// Searching resumes in the whole line rather than in the slice after
/// the last match, so `^` can match only at the start of the line. An
/// empty match at the position where the previous match ended is not a
/// new match, which is POSIX's rule: `s/a*/X/g` on `baaac` gives
/// `XbXcX`, with one X for `aaa` and none for the nothing after it.
fn substitute(
    re: &bre::Regex,
    text: &[u8],
    replacement: &[u8],
    nth: usize,
    global: bool,
) -> Result<Option<Vec<u8>>, String> {
    let mut result = Vec::new();
    let mut copied = 0;
    let mut search = 0;
    let mut prev_end = None;
    let mut seen = 0;
    let mut replaced = false;

    while search <= text.len() {
        let Some(m) = re.find_at(text, search)? else {
            break;
        };
        let step = if m.start == m.end {
            bre::char_width(&text[m.start..]).max(1)
        } else {
            0
        };
        if m.start == m.end && prev_end == Some(m.start) {
            search = m.start + step;
            continue;
        }
        seen += 1;
        if seen >= nth {
            result.extend_from_slice(&text[copied..m.start]);
            result.extend_from_slice(&bre::expand_replacement(replacement, &m, text));
            copied = m.end;
            replaced = true;
            if !global {
                break;
            }
        }
        prev_end = Some(m.end);
        search = m.end + step;
    }

    if !replaced {
        return Ok(None);
    }
    result.extend_from_slice(&text[copied..]);
    Ok(Some(result))
}

/// Write the addressed range to a file. Empty spec defaults to the
/// whole buffer (1,$). Filename can be passed inline (`w foo.txt`)
/// or omitted to reuse the buffer's remembered filename.
fn run_write(spec: &Spec, buf: &mut Buffer, args: &str) -> Action {
    // The argument string has whatever followed the `w` letter,
    // including any leading space. Trim it.
    let filename_arg = args.trim_start();

    // Build the content. The one place we deviate from the normal
    // resolve flow: an empty buffer with no address spec is allowed
    // (it writes a 0-byte file). Anything else goes through the
    // resolver and errors on an empty buffer.
    let (content, wrote_whole) = if buf.is_empty() && spec.is_empty() {
        (String::new(), true)
    } else {
        let range = match spec.resolve_or_whole(buf) {
            Ok(r) => r,
            Err(e) => return Action::Error(e),
        };
        let mut s = String::new();
        for n in range.start..=range.end {
            if let Some(line) = buf.line(n) {
                s.push_str(line);
                s.push('\n');
            }
        }
        let whole = range.start == 1 && range.end == buf.len();
        (s, whole)
    };

    let bytes = content.len();

    if let Some(input) = filename_arg.strip_prefix('!') {
        let command = match expand_shell_command(buf, input) {
            Ok(command) => command,
            Err(e) => return Action::Error(e),
        };
        return match shell::write(&command, &content) {
            Ok(status) => confirm_shell(format!("wrote {bytes} bytes to !{command}"), status),
            Err(e) => Action::Error(e),
        };
    }

    let filename: String = if filename_arg.is_empty() {
        match buf.filename() {
            Some(f) => f.to_string(),
            None => return Action::Error("no current filename".to_string()),
        }
    } else {
        filename_arg.to_string()
    };

    if let Err(e) = std::fs::write(&filename, &content) {
        return Action::Error(format!("cannot write {filename}: {e}"));
    }

    let msg = format!("wrote {bytes} bytes to {filename}");
    if buf.filename().is_none() {
        buf.set_filename(filename);
    }
    if wrote_whole {
        buf.mark_saved();
    }
    Action::Confirm(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run a command and return everything it reports.
    fn dispatch(cmd: &str, buf: &mut Buffer) -> Action {
        let mut actions = Vec::new();
        let last = super::dispatch(cmd, buf, &mut |action| actions.push(action));
        actions.push(last);
        actions.retain(|a| !matches!(a, Action::Done | Action::NothingSubstituted));
        match actions.len() {
            0 => Action::Done,
            1 => actions.remove(0),
            _ => Action::Batch(actions),
        }
    }

    fn temp_path(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let mut p = std::env::temp_dir();
        p.push(format!("ved_test_{tag}_{}_{nanos}", std::process::id()));
        p
    }

    // ── CLI argument parsing ───────────────────────────────────
    // -h/--help and -V/--version aren't covered here: both call
    // std::process::exit directly inside parse_args, which would
    // kill the test binary rather than return.

    #[test]
    fn parse_args_with_nothing_returns_no_prompt_or_filename() {
        let Options {
            prompt, filename, ..
        } = parse_args(&[]).unwrap();
        assert_eq!(prompt, None);
        assert_eq!(filename, None);
    }

    #[test]
    fn parse_args_prompt_flag_takes_the_next_arg() {
        let args = ["-p".to_string(), "custom> ".to_string()];
        let Options {
            prompt, filename, ..
        } = parse_args(&args).unwrap();
        assert_eq!(prompt, Some("custom> ".to_string()));
        assert_eq!(filename, None);
    }

    #[test]
    fn parse_args_long_prompt_flag_is_the_same_as_short() {
        let args = ["--prompt".to_string(), "custom> ".to_string()];
        let Options { prompt, .. } = parse_args(&args).unwrap();
        assert_eq!(prompt, Some("custom> ".to_string()));
    }

    #[test]
    fn parse_args_prompt_equals_form() {
        let args = ["--prompt=custom> ".to_string()];
        let Options { prompt, .. } = parse_args(&args).unwrap();
        assert_eq!(prompt, Some("custom> ".to_string()));
    }

    #[test]
    fn parse_args_prompt_flag_with_no_value_errors() {
        let args = ["-p".to_string()];
        assert!(parse_args(&args).is_err());
    }

    #[test]
    fn parse_args_unknown_flag_errors() {
        let args = ["--nope".to_string()];
        assert!(parse_args(&args).is_err());
    }

    #[test]
    fn parse_args_bare_word_is_a_filename() {
        let args = ["notes.txt".to_string()];
        let Options {
            prompt, filename, ..
        } = parse_args(&args).unwrap();
        assert_eq!(prompt, None);
        assert_eq!(filename, Some("notes.txt".to_string()));
    }

    #[test]
    fn parse_args_prompt_and_filename_together() {
        let args = ["-p".to_string(), "> ".to_string(), "notes.txt".to_string()];
        let Options {
            prompt, filename, ..
        } = parse_args(&args).unwrap();
        assert_eq!(prompt, Some("> ".to_string()));
        assert_eq!(filename, Some("notes.txt".to_string()));
    }

    #[test]
    fn missing_file_loads_as_new_file() {
        let path = temp_path("newfile");
        assert!(!path.exists());

        let mut buf = Buffer::new();
        let outcome = load_file(path.to_str().unwrap(), &mut buf);

        assert!(matches!(outcome, Ok(LoadOutcome::NewFile)));
        assert_eq!(buf.filename(), path.to_str());
        assert!(buf.is_empty());
        assert!(!buf.is_modified());
        assert!(!path.exists(), "opening a new file must not create it");
    }

    #[test]
    fn directory_is_still_an_error() {
        let path = temp_path("dir");
        std::fs::create_dir(&path).unwrap();

        let mut buf = Buffer::new();
        let outcome = load_file(path.to_str().unwrap(), &mut buf);

        std::fs::remove_dir(&path).unwrap();

        assert!(outcome.is_err());
        assert!(buf.filename().is_none());
    }

    // ── w (write) command ─────────────────────────────────────

    #[test]
    fn write_command_writes_buffer_and_remembers_filename() {
        let path = temp_path("write_explicit");
        let mut buf = buf_with(&["foo", "bar"]);
        let act = dispatch(&format!("w {}", path.to_str().unwrap()), &mut buf);
        assert!(matches!(act, Action::Confirm(ref s) if s.contains("wrote")));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "foo\nbar\n",
            "written content"
        );
        assert_eq!(buf.filename(), path.to_str());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn bare_write_reuses_remembered_filename() {
        let path = temp_path("write_bare");
        let mut buf = buf_with(&["only"]);
        let _ = dispatch(&format!("w {}", path.to_str().unwrap()), &mut buf);
        buf.replace_line(1, "changed".to_string());
        let act = dispatch("w", &mut buf);
        assert!(matches!(act, Action::Confirm(_)));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "changed\n");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn wq_writes_the_remembered_file_and_quits() {
        let path = temp_path("wq_remembered");
        let mut buf = buf_with(&["foo"]);
        buf.set_filename(path.to_str().unwrap().to_string());
        let act = dispatch("wq", &mut buf);
        assert!(matches!(act, Action::ConfirmAndQuit(ref s) if s.contains("wrote")));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "foo\n");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn wq_with_a_filename_writes_that_file_and_quits() {
        let path = temp_path("wq_named");
        let mut buf = buf_with(&["foo"]);
        let act = dispatch(&format!("wq {}", path.to_str().unwrap()), &mut buf);
        assert!(matches!(act, Action::ConfirmAndQuit(_)));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "foo\n");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn wq_that_cannot_write_does_not_quit() {
        let mut buf = buf_with(&["foo"]);
        let act = dispatch("wq", &mut buf);
        assert!(matches!(act, Action::Error(_)));
    }

    #[test]
    fn write_letter_glued_to_a_word_is_an_error_not_a_filename() {
        let mut buf = buf_with(&["foo"]);
        for cmd in ["wfoo", "efoo", "rfoo", "writer", "wqx"] {
            let act = dispatch(cmd, &mut buf);
            assert!(matches!(act, Action::Error(_)), "{cmd} should be an error");
        }
        assert_eq!(buf.len(), 1);
    }

    #[test]
    fn long_form_write_edit_and_read_name_the_file_that_follows() {
        let path = temp_path("long_forms");
        let p = path.to_str().unwrap();
        let mut buf = buf_with(&["foo"]);
        assert!(matches!(
            dispatch(&format!("write {p}"), &mut buf),
            Action::Confirm(_)
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "foo\n");
        assert!(matches!(
            dispatch(&format!("read {p}"), &mut buf),
            Action::Confirm(_)
        ));
        assert_eq!(buf.len(), 2);
        assert!(matches!(
            dispatch(&format!("write {p}"), &mut buf),
            Action::Confirm(_)
        ));
        assert!(matches!(
            dispatch(&format!("edit {p}"), &mut buf),
            Action::Confirm(_)
        ));
        assert_eq!(buf.len(), 2);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn write_with_no_filename_and_none_remembered_errors() {
        let mut buf = buf_with(&["x"]);
        let act = dispatch("w", &mut buf);
        assert!(matches!(act, Action::Error(_)));
    }

    #[test]
    fn write_of_a_partial_range_does_not_mark_the_buffer_saved() {
        // A fresh buffer starts modified (append_after sets it).
        // Writing only line 1 leaves the rest of the buffer
        // unsaved, so that flag must survive the write — only a
        // whole-buffer write is allowed to clear it.
        let path = temp_path("write_partial");
        let mut buf = buf_with(&["a", "b", "c"]);
        assert!(buf.is_modified());
        let _ = dispatch(&format!("1w {}", path.to_str().unwrap()), &mut buf);
        assert!(buf.is_modified());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn write_of_the_whole_buffer_marks_it_saved() {
        let path = temp_path("write_whole");
        let mut buf = buf_with(&["a", "b", "c"]);
        assert!(buf.is_modified());
        let _ = dispatch(&format!("w {}", path.to_str().unwrap()), &mut buf);
        assert!(!buf.is_modified());
        std::fs::remove_file(&path).unwrap();
    }

    // ── r (read) command ──────────────────────────────────────

    #[test]
    fn read_command_inserts_file_contents_after_the_address() {
        let path = temp_path("read_insert");
        std::fs::write(&path, "x\ny\n").unwrap();
        let mut buf = buf_with(&["foo", "bar"]);
        let act = dispatch(&format!("1r {}", path.to_str().unwrap()), &mut buf);
        assert!(matches!(act, Action::Confirm(_)));
        assert_eq!(buf.line(1), Some("foo"));
        assert_eq!(buf.line(2), Some("x"));
        assert_eq!(buf.line(3), Some("y"));
        assert_eq!(buf.line(4), Some("bar"));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn read_with_no_filename_and_none_remembered_errors() {
        let mut buf = buf_with(&["x"]);
        let act = dispatch("r", &mut buf);
        assert!(matches!(act, Action::Error(_)));
    }

    #[test]
    fn read_of_a_missing_file_errors() {
        let path = temp_path("read_missing");
        let mut buf = buf_with(&["x"]);
        let act = dispatch(&format!("r {}", path.to_str().unwrap()), &mut buf);
        assert!(matches!(act, Action::Error(_)));
    }

    // ── e (edit) command ──────────────────────────────────────

    #[test]
    fn edit_command_replaces_the_buffer_with_file_contents() {
        let path = temp_path("edit_replace");
        std::fs::write(&path, "new1\nnew2\n").unwrap();
        let mut buf = buf_with(&["old1", "old2", "old3"]);
        buf.mark_saved();
        let act = dispatch(&format!("e {}", path.to_str().unwrap()), &mut buf);
        assert!(matches!(act, Action::Confirm(_)));
        assert_eq!(buf.len(), 2);
        assert_eq!(buf.line(1), Some("new1"));
        assert_eq!(buf.line(2), Some("new2"));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn edit_with_no_filename_and_none_remembered_errors() {
        let mut buf = buf_with(&["x"]);
        buf.mark_saved();
        let act = dispatch("e", &mut buf);
        assert!(matches!(act, Action::Error(_)));
        // A failed edit must not touch the buffer.
        assert_eq!(buf.line(1), Some("x"));
    }

    #[test]
    fn edit_of_a_missing_file_wipes_the_buffer_as_a_new_file() {
        let path = temp_path("edit_missing");
        let mut buf = buf_with(&["old1"]);
        buf.mark_saved();
        let act = dispatch(&format!("e {}", path.to_str().unwrap()), &mut buf);
        assert!(matches!(act, Action::Confirm(ref s) if s.contains("new file")));
        assert!(buf.is_empty());
    }

    fn lines_of(buf: &Buffer) -> Vec<&str> {
        (1..=buf.len()).filter_map(|n| buf.line(n)).collect()
    }

    #[test]
    fn comma_on_an_empty_buffer_is_address_zero_for_a_and_i() {
        for cmd in [",a", ",i", ";a", "$a", ".a", "1,$a"] {
            let mut buf = Buffer::new();
            assert!(
                matches!(dispatch(cmd, &mut buf), Action::EnterInputMode(_)),
                "{cmd}"
            );
            assert_eq!(buf.current(), 0, "{cmd}");
        }
        for cmd in ["1a", "$,1a", ",p"] {
            let mut buf = Buffer::new();
            assert!(matches!(dispatch(cmd, &mut buf), Action::Error(_)), "{cmd}");
        }
    }

    #[test]
    fn a_relative_address_can_reach_line_zero_where_zero_is_allowed() {
        let mut buf = buf_with(&["a1", "b2", "a3"]);
        buf.set_current(1);
        assert!(matches!(dispatch("+1m-1", &mut buf), Action::Confirm(_)));
        assert_eq!(lines_of(&buf), ["b2", "a1", "a3"]);
        let mut buf = buf_with(&["a1", "b2"]);
        buf.set_current(1);
        assert!(matches!(
            dispatch("-1a", &mut buf),
            Action::EnterInputMode(_)
        ));
        assert_eq!(buf.current(), 0);
        let mut buf = buf_with(&["a1", "b2"]);
        buf.set_current(1);
        assert!(matches!(dispatch("-1p", &mut buf), Action::Error(_)));
        assert!(matches!(dispatch("-2t0", &mut buf), Action::Error(_)));
    }

    #[test]
    fn global_delete_leaves_the_line_after_the_last_deletion_current() {
        let mut buf = buf_with(&["a1", "b2", "a3", "b4", "a5", "ab6"]);
        dispatch("g/a/d", &mut buf);
        assert_eq!(buf.line(buf.current()), Some("b4"));
        let mut buf = buf_with(&["a1", "b2", "a3", "b4"]);
        dispatch("g/a/d", &mut buf);
        assert_eq!(buf.line(buf.current()), Some("b4"));
        let mut buf = buf_with(&["a1", "a2"]);
        dispatch("g/a/d", &mut buf);
        assert_eq!(buf.current(), 0);
    }

    #[test]
    fn global_relative_delete_hits_the_lines_before_the_marked_ones() {
        let mut buf = buf_with(&["x", "a1", "y", "a2"]);
        dispatch("g/a/-1d", &mut buf);
        assert_eq!(lines_of(&buf), ["a1", "a2"]);
    }

    #[test]
    fn global_join_follows_its_marks_after_each_join() {
        let mut buf = buf_with(&["a1", "b1", "a2", "b2"]);
        dispatch("g/a/j", &mut buf);
        assert_eq!(lines_of(&buf), ["a1b1", "a2b2"]);
    }

    #[test]
    fn global_insert_above_a_mark_does_not_shift_it_onto_another_line() {
        let mut buf = buf_with(&["a1", "a2"]);
        dispatch("g/a/t0", &mut buf);
        assert_eq!(lines_of(&buf), ["a2", "a1", "a1", "a2"]);
    }

    #[test]
    fn global_rejects_input_commands_before_touching_the_buffer() {
        for prefix in ["g/b/", "v/b/"] {
            for command in ["a", "insert", "c", "0append", ".i", "1,$change", "/b/+1c"] {
                let mut buf = buf_with(&["a", "b", "c"]);
                buf.mark_saved();
                buf.set_current(3);
                let cmd = format!("{prefix} {command}");
                let act = dispatch(&cmd, &mut buf);
                assert!(
                    matches!(act, Action::Error(msg) if msg.contains("g or v")),
                    "{cmd}"
                );
                assert_eq!(lines_of(&buf), ["a", "b", "c"], "{cmd}");
                assert_eq!(buf.current(), 3, "{cmd}");
                assert!(!buf.is_modified(), "{cmd}");
                assert_eq!(buf.take_mark(), None, "{cmd}");
            }
        }
    }

    #[test]
    fn global_goes_on_past_lines_a_substitute_does_not_match() {
        // Expected values are GNU ed's.
        for (cmd, lines) in [
            ("g/a/s/b/X/", ["ax", "aX", "c", "aX"]),
            ("v/c/s/b/X/", ["ax", "aX", "c", "aX"]),
            ("g/a/s/zip/X/", ["ax", "ab", "c", "ab"]),
        ] {
            let mut buf = buf_with(&["ax", "ab", "c", "ab"]);
            let act = dispatch(cmd, &mut buf);
            assert!(!matches!(act, Action::Error(_)), "{cmd}");
            assert_eq!(lines_of(&buf), lines, "{cmd}");
            assert_eq!(buf.current(), 4, "{cmd}");
        }
    }

    #[test]
    fn global_stops_when_an_address_search_finds_nothing() {
        let mut buf = buf_with(&["ab", "ab"]);
        let act = dispatch("g/a//zip/s/b/X/", &mut buf);
        assert!(matches!(act, Action::Error(msg) if msg == "no match"));
        assert_eq!(lines_of(&buf), ["ab", "ab"]);
    }

    #[test]
    fn global_stops_at_the_first_failing_command() {
        let mut buf = buf_with(&["a1", "b", "a2"]);
        let act = dispatch("g/a/-1d", &mut buf);
        assert!(matches!(act, Action::Error(_)));
        assert_eq!(lines_of(&buf), ["a1", "b", "a2"]);
        assert_eq!(buf.take_mark(), None, "marks are cleared after an error");
    }

    #[test]
    fn global_skips_selected_lines_that_an_earlier_step_moved_or_changed() {
        for (cmd, expected) in [
            ("g/[ab]/1,2m$", ["c", "d", "a", "b"]),
            ("g/./2,3m0", ["c", "a", "b", "d"]),
            ("g/./.,$s/$/x/", ["ax", "bx", "cx", "dx"]),
            ("v/a/2,$s/$/y/", ["a", "by", "cy", "dy"]),
        ] {
            let mut buf = buf_with(&["a", "b", "c", "d"]);
            dispatch(cmd, &mut buf);
            assert_eq!(lines_of(&buf), expected, "{cmd}");
        }
    }

    #[test]
    fn global_still_visits_selected_lines_that_a_substitute_missed() {
        let mut buf = buf_with(&["a", "b", "c"]);
        dispatch("g/[ab]/1,2s/a/ax/", &mut buf);
        assert_eq!(lines_of(&buf), ["axx", "b", "c"]);
    }

    #[test]
    fn moving_or_replacing_a_line_clears_its_mark() {
        let mut buf = buf_with(&["a", "b", "c"]);
        buf.set_mark(3, true);
        dispatch("3m0", &mut buf);
        assert_eq!(buf.take_mark(), None);
        buf.set_mark(2, true);
        dispatch("2s/a/x/", &mut buf);
        assert_eq!(buf.take_mark(), None);
    }

    #[test]
    fn a_mark_stays_on_its_line_when_others_move_past_it() {
        for (cmd, at) in [("1m$", 1), ("3m0", 3)] {
            let mut buf = buf_with(&["a", "b", "c"]);
            buf.set_mark(2, true);
            dispatch(cmd, &mut buf);
            assert_eq!(buf.take_mark(), Some(at), "{cmd}");
        }
    }

    #[test]
    fn global_reverses_a_file_with_move_to_zero() {
        let mut buf = buf_with(&["1", "2", "3", "4"]);
        dispatch("g/^/m0", &mut buf);
        assert_eq!(lines_of(&buf), ["4", "3", "2", "1"]);
    }

    #[test]
    fn append_and_insert_accept_the_addresses_ed_accepts() {
        // Each case: command, the line input mode appends after.
        for (cmd, after) in [
            ("0a", 0),
            ("$a", 3),
            ("2a", 2),
            ("1,2a", 2),
            ("3,1a", 1),
            ("a", 1),
        ] {
            let mut buf = buf_with(&["one", "two", "three"]);
            buf.set_current(1);
            assert!(
                matches!(dispatch(cmd, &mut buf), Action::EnterInputMode(_)),
                "{cmd}"
            );
            assert_eq!(buf.current(), after, "{cmd}");
        }
        for (cmd, after) in [("0i", 0), ("1i", 0), ("3i", 2)] {
            let mut buf = buf_with(&["one", "two", "three"]);
            assert!(
                matches!(dispatch(cmd, &mut buf), Action::EnterInputMode(_)),
                "{cmd}"
            );
            assert_eq!(buf.current(), after, "{cmd}");
        }
    }

    #[test]
    fn append_and_insert_reject_an_address_past_the_end() {
        for cmd in ["5a", "3,9a", "5i"] {
            let mut buf = buf_with(&["one", "two", "three"]);
            buf.set_current(1);
            assert!(matches!(dispatch(cmd, &mut buf), Action::Error(_)), "{cmd}");
            assert_eq!(buf.current(), 1, "{cmd} must not move the current line");
        }
        let mut empty = Buffer::new();
        assert!(matches!(
            dispatch("a", &mut empty),
            Action::EnterInputMode(_)
        ));
        assert!(matches!(dispatch("1a", &mut empty), Action::Error(_)));
    }

    #[test]
    fn an_escaped_delimiter_is_the_literal_character() {
        // Each case: line, command, result. Expected values are GNU
        // ed's output for the same input.
        for (line, cmd, want) in [
            ("a.b", "s.a\\..X.", "Xb"),
            ("x*y", "s*x\\*y*Z*", "Z"),
            ("abc", "s&a&\\&&", "&bc"),
            ("a/b", "s/\\//-/", "a-b"),
            ("abc", "s/b/\\n/", "anc"),
        ] {
            let mut buf = buf_with(&[line]);
            dispatch(cmd, &mut buf);
            assert_eq!(buf.line(1), Some(want), "{cmd} on {line}");
        }
        let mut buf = buf_with(&["axb"]);
        assert!(matches!(dispatch("s.a\\..X.", &mut buf), Action::Error(_)));
        assert_eq!(buf.line(1), Some("axb"));
    }

    #[test]
    fn a_utf8_file_with_the_utf7_marker_loads_and_saves_in_place() {
        let path = temp_path("utf7_marker");
        std::fs::write(&path, "see +ACI- here\n").unwrap();
        let mut buf = Buffer::new();
        load_file(path.to_str().unwrap(), &mut buf).unwrap();
        dispatch("s/see/saw/", &mut buf);
        assert!(matches!(dispatch("w", &mut buf), Action::Confirm(_)));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "saw +ACI- here\n");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn crlf_line_endings_survive_a_load_and_a_write() {
        let path = temp_path("crlf");
        std::fs::write(&path, "one\r\ntwo\r\n").unwrap();
        let mut buf = Buffer::new();
        load_file(path.to_str().unwrap(), &mut buf).unwrap();
        assert_eq!(buf.line(1), Some("one\r"));
        assert!(matches!(dispatch("w", &mut buf), Action::Confirm(_)));
        assert_eq!(std::fs::read(&path).unwrap(), b"one\r\ntwo\r\n");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_missing_final_newline_still_ends_the_last_line() {
        assert_eq!(split_lines("a\nb").collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(split_lines("a\nb\n").collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(split_lines("").count(), 0);
    }

    #[test]
    fn edit_on_a_modified_buffer_asks_the_loop_to_warn() {
        let mut buf = buf_with(&["unsaved"]);
        let act = dispatch("e other.txt", &mut buf);
        assert!(matches!(act, Action::EditModified(ref a) if a.trim() == "other.txt"));
        assert_eq!(buf.line(1), Some("unsaved"));
    }

    #[test]
    fn capital_e_edits_a_modified_buffer_without_asking() {
        let path = temp_path("capital_e");
        std::fs::write(&path, "new\n").unwrap();
        let mut buf = buf_with(&["unsaved"]);
        let act = dispatch(&format!("E {}", path.to_str().unwrap()), &mut buf);
        assert!(matches!(act, Action::Confirm(_)));
        assert_eq!(buf.line(1), Some("new"));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn edit_that_fails_to_load_leaves_the_buffer_alone() {
        let dir = std::env::temp_dir();
        let mut buf = buf_with(&["unsaved"]);
        let act = dispatch(&format!("E {}", dir.to_str().unwrap()), &mut buf);
        assert!(matches!(act, Action::Error(_)));
        assert_eq!(buf.line(1), Some("unsaved"));
        assert!(buf.is_modified());
    }

    // ── render_list_line (l command) ─────────────────────────

    #[test]
    fn list_printable_ascii_passes_through() {
        assert_eq!(render_list_line("hello world"), "hello world$");
    }

    #[test]
    fn list_empty_line_is_just_dollar() {
        assert_eq!(render_list_line(""), "$");
    }

    #[test]
    fn list_writes_c_escapes_where_posix_names_them() {
        let line = "a\tb\\c\rd\u{7}e\u{8}f\u{c}g\u{b}h\u{1}i\u{7f}j";
        assert_eq!(
            render_list_line(line),
            "a\\tb\\\\c\\rd\\ae\\bf\\fg\\vh\\001i\\177j$"
        );
    }

    #[test]
    fn list_folds_a_line_after_76_columns() {
        let a = |n| "a".repeat(n);
        assert_eq!(render_list_line(&a(76)), format!("{}$", a(76)));
        assert_eq!(render_list_line(&a(77)), format!("{}\\\na$", a(76)));
        assert_eq!(
            render_list_line(&a(152)),
            format!("{}\\\n{}$", a(76), a(76))
        );
        assert_eq!(
            render_list_line(&format!("{}\t", a(75))),
            format!("{}\\t$", a(75))
        );
    }

    #[test]
    fn list_ascii_separators_become_octal() {
        // FS GS RS US — the ASCII information separators
        let s = "A\u{1C}B\u{1D}C\u{1E}D\u{1F}E";
        assert_eq!(render_list_line(s), "A\\034B\\035C\\036D\\037E$");
    }

    #[test]
    fn list_backslash_escapes_to_double_backslash() {
        assert_eq!(render_list_line("a\\b"), "a\\\\b$");
    }

    #[test]
    fn list_utf8_multibyte_renders_byte_by_byte() {
        // ü is 0xC3 0xBC in UTF-8; l surfaces every non-ASCII byte
        assert_eq!(render_list_line("ü"), "\\303\\274$");
    }

    #[test]
    fn list_high_bit_byte_pads_to_three_digits() {
        // 0x7F (DEL) is non-printable; 0xFF is high-bit
        let s = "\u{7F}";
        assert_eq!(render_list_line(s), "\\177$");
    }

    // ── j (join) command ─────────────────────────────────────

    fn buf_with(lines: &[&str]) -> Buffer {
        let mut b = Buffer::new();
        for (i, l) in lines.iter().enumerate() {
            b.append_after(i, (*l).to_string());
        }
        b
    }

    #[test]
    fn join_default_joins_current_and_next() {
        let mut buf = buf_with(&["foo", "bar", "baz"]);
        buf.set_current(1);
        let act = dispatch("j", &mut buf);
        assert!(matches!(act, Action::Confirm(_)));
        assert_eq!(buf.len(), 2);
        assert_eq!(buf.line(1), Some("foobar"));
        assert_eq!(buf.line(2), Some("baz"));
        assert_eq!(buf.current(), 1);
    }

    #[test]
    fn join_range_concatenates_all_lines() {
        let mut buf = buf_with(&["a", "b", "c", "d", "e"]);
        let act = dispatch("2,4j", &mut buf);
        assert!(matches!(act, Action::Confirm(_)));
        assert_eq!(buf.len(), 3);
        assert_eq!(buf.line(2), Some("bcd"));
        assert_eq!(buf.line(3), Some("e"));
        assert_eq!(buf.current(), 2);
    }

    #[test]
    fn join_single_line_is_silent_noop() {
        let mut buf = buf_with(&["one", "two", "three"]);
        let act = dispatch("2j", &mut buf);
        assert!(matches!(act, Action::Done));
        assert_eq!(buf.len(), 3);
        assert_eq!(buf.line(2), Some("two"));
        assert_eq!(buf.current(), 3, "the current line is unchanged");
    }

    #[test]
    fn join_does_not_insert_separators() {
        // ed semantics: literal concatenation, no spaces added.
        let mut buf = buf_with(&["hello", "world"]);
        let _ = dispatch("1,2j", &mut buf);
        assert_eq!(buf.line(1), Some("helloworld"));
    }

    #[test]
    fn join_at_last_line_errors() {
        // Bare `j` on the last line wants `.+1`, which is off-end.
        let mut buf = buf_with(&["only", "lines", "here"]);
        buf.set_current(3);
        let act = dispatch("j", &mut buf);
        assert!(matches!(act, Action::Error(_)));
    }

    #[test]
    fn join_long_form_alias_works() {
        let mut buf = buf_with(&["a", "b", "c"]);
        let _ = dispatch("1,3join", &mut buf);
        assert_eq!(buf.len(), 1);
        assert_eq!(buf.line(1), Some("abc"));
    }

    #[test]
    fn join_marks_buffer_modified() {
        let mut buf = buf_with(&["x", "y"]);
        buf.mark_saved();
        assert!(!buf.is_modified());
        let _ = dispatch("1,2j", &mut buf);
        assert!(buf.is_modified());
    }

    // ── d (delete) command ────────────────────────────────────

    #[test]
    fn delete_single_line_reports_singular_message() {
        let mut buf = buf_with(&["a", "b", "c"]);
        let act = dispatch("2d", &mut buf);
        assert!(matches!(act, Action::Confirm(ref s) if s == "deleted line 2"));
        assert_eq!(buf.len(), 2);
        assert_eq!(buf.line(1), Some("a"));
        assert_eq!(buf.line(2), Some("c"));
    }

    #[test]
    fn delete_range_reports_count_and_bounds() {
        let mut buf = buf_with(&["a", "b", "c", "d"]);
        let act = dispatch("2,3d", &mut buf);
        assert!(matches!(act, Action::Confirm(ref s) if s == "deleted 2 lines (2-3)"));
        assert_eq!(buf.len(), 2);
    }

    #[test]
    fn delete_long_form_alias_works() {
        let mut buf = buf_with(&["a", "b"]);
        let _ = dispatch("1delete", &mut buf);
        assert_eq!(buf.len(), 1);
        assert_eq!(buf.line(1), Some("b"));
    }

    // ── g/v (global / inverse global) command ──────────────────

    #[test]
    fn global_runs_print_on_every_matching_line() {
        let mut buf = buf_with(&["foo", "bar", "foo2"]);
        let act = dispatch("g/foo/p", &mut buf);
        let Action::Batch(results) = act else {
            panic!("expected one result per matching line");
        };
        assert!(
            matches!(&results[..], [Action::Print(a), Action::Print(b)] if a == "foo" && b == "foo2")
        );
    }

    #[test]
    fn global_defaults_to_print_when_no_command_is_given() {
        let mut buf = buf_with(&["foo", "bar"]);
        let act = dispatch("g/foo/", &mut buf);
        assert!(matches!(act, Action::Print(ref s) if s == "foo"));
    }

    #[test]
    fn inverse_global_v_runs_on_lines_that_do_not_match() {
        let mut buf = buf_with(&["foo", "bar", "foo2"]);
        let act = dispatch("v/foo/p", &mut buf);
        assert!(matches!(act, Action::Print(ref s) if s == "bar"));
    }

    #[test]
    fn global_delete_removes_matching_lines() {
        let mut buf = buf_with(&["foo", "bar", "foo2", "baz"]);
        let act = dispatch("g/foo/d", &mut buf);
        assert!(matches!(act, Action::Done));
        assert_eq!(buf.len(), 2);
        assert_eq!(buf.line(1), Some("bar"));
        assert_eq!(buf.line(2), Some("baz"));
    }

    #[test]
    fn global_with_no_selected_lines_preserves_dot_and_the_buffer() {
        for cmd in ["g/zzz/p", "v/./d", "1,2g/c/s/c/X/", "2,3v/[bc]/"] {
            let mut buf = buf_with(&["a", "b", "c"]);
            buf.set_current(2);
            buf.mark_saved();
            assert!(matches!(dispatch(cmd, &mut buf), Action::Done), "{cmd}");
            assert_eq!(buf.current(), 2, "{cmd}");
            assert_eq!(lines_of(&buf), ["a", "b", "c"], "{cmd}");
            assert!(!buf.is_modified(), "{cmd}");
        }
    }

    #[test]
    fn global_with_no_delimiter_errors() {
        let mut buf = buf_with(&["x"]);
        let act = dispatch("g", &mut buf);
        assert!(matches!(act, Action::Error(_)));
    }

    #[test]
    fn a_pattern_that_cannot_be_used_says_why() {
        for (pattern, reason) in [
            ("[ab", "unmatched ["),
            ("a\\(b", "unmatched \\("),
            ("a\\)b", "unmatched \\)"),
            ("[b-a]", "invalid range: b-a"),
            ("a\\1", "invalid back reference: \\1"),
            ("\\(a\\1\\)", "invalid back reference: \\1"),
            ("\\<a", "\\< is not supported"),
            ("a\\>", "\\> is not supported"),
        ] {
            for cmd in [
                format!("s/{pattern}/X/"),
                format!("g/{pattern}/p"),
                format!("/{pattern}/p"),
            ] {
                let mut buf = buf_with(&["a", "ab"]);
                let act = dispatch(&cmd, &mut buf);
                assert!(
                    matches!(act, Action::Error(ref msg) if msg == reason),
                    "{cmd}"
                );
            }
        }
        let act = dispatch("/a\\", &mut buf_with(&["a"]));
        assert!(matches!(act, Action::Error(msg) if msg == "trailing backslash"));
    }

    #[test]
    fn a_bad_pattern_does_not_replace_the_last_one() {
        let mut buf = buf_with(&["ab"]);
        dispatch("s/a/x/", &mut buf);
        dispatch("s/[/y/", &mut buf);
        buf.replace_line(1, "ab".to_string());
        dispatch("s", &mut buf);
        assert_eq!(lines_of(&buf), ["xb"]);
        buf.replace_line(1, "ab".to_string());
        dispatch("s//z/", &mut buf);
        assert_eq!(lines_of(&buf), ["zb"]);
    }

    #[test]
    fn a_delimiter_inside_brackets_does_not_end_the_pattern() {
        let mut buf = buf_with(&["a/b", "c"]);
        dispatch("1s/[/]/-/", &mut buf);
        assert_eq!(lines_of(&buf), ["a-b", "c"]);
        let mut buf = buf_with(&["a/b", "c"]);
        dispatch("1s/[[:digit:]/]/-/", &mut buf);
        assert_eq!(lines_of(&buf), ["a-b", "c"]);
        let mut buf = buf_with(&["a/b", "c"]);
        dispatch("g/[^/a-z]*[/]/d", &mut buf);
        assert_eq!(lines_of(&buf), ["c"]);
        let mut buf = buf_with(&["c", "a/b", "?"]);
        dispatch("/[]/]/d", &mut buf);
        assert_eq!(lines_of(&buf), ["c", "?"]);
        dispatch("?[?]?d", &mut buf);
        assert_eq!(lines_of(&buf), ["c"]);
    }

    #[test]
    fn an_escaped_delimiter_is_literal_even_if_the_escape_means_something() {
        for (cmd, expected) in [
            ("s(a\\(b(X(", "X<1"),
            ("s<b\\<<X<", "a(X1"),
            ("s1\\11X1", "a(b<X"),
        ] {
            let mut buf = buf_with(&["a(b<1"]);
            dispatch(cmd, &mut buf);
            assert_eq!(lines_of(&buf), [expected], "{cmd}");
        }
    }

    // ── help command ──────────────────────────────────────────

    #[test]
    fn help_command_prints_command_summary() {
        let mut buf = buf_with(&["a"]);
        let act = dispatch("help", &mut buf);
        assert!(matches!(act, Action::Print(ref s) if s.contains("ved commands")));
    }

    #[test]
    fn help_mentions_every_command_the_dispatcher_accepts() {
        let Action::Print(help) = run_help() else {
            panic!("help should print");
        };
        for cmd in [
            "a", "i", "c", "d", "p", "n", "l", "j", "m", "t", "s", "g", "v", "w", "wq", "r", "e",
            "E", "q", "Q", "h", "H", "=", "help",
        ] {
            let listed = help.lines().any(|l| {
                l.trim_start()
                    .trim_start_matches(|c| "[.,+1$]".contains(c))
                    .starts_with(cmd)
            });
            assert!(listed, "help does not list {cmd}");
        }
    }

    // ── a/i/c (append/insert/change) pre-input-mode state ──────
    // These hand off to Action::EnterInputMode, so the actual text
    // entry isn't unit-testable here; what dispatch itself is
    // responsible for is positioning `current` correctly before
    // that handoff, which is what these check.

    #[test]
    fn append_positions_current_at_the_addressed_line() {
        let mut buf = buf_with(&["x", "y"]);
        let act = dispatch("1a", &mut buf);
        assert!(matches!(act, Action::EnterInputMode(_)));
        assert_eq!(buf.current(), 1);
    }

    #[test]
    fn insert_positions_current_before_the_addressed_line() {
        let mut buf = buf_with(&["x", "y"]);
        let act = dispatch("2i", &mut buf);
        assert!(matches!(act, Action::EnterInputMode(_)));
        assert_eq!(buf.current(), 1);
    }

    #[test]
    fn insert_at_line_one_positions_current_at_the_sentinel() {
        let mut buf = buf_with(&["x", "y"]);
        let _ = dispatch("1i", &mut buf);
        assert_eq!(buf.current(), 0);
    }

    #[test]
    fn change_deletes_the_range_and_positions_before_it() {
        let mut buf = buf_with(&["a", "b", "c"]);
        let act = dispatch("1,2c", &mut buf);
        assert!(matches!(act, Action::EnterInputMode(_)));
        assert_eq!(buf.len(), 1);
        assert_eq!(buf.line(1), Some("c"));
        assert_eq!(buf.current(), 0);
    }

    // ── Q (force quit) command ─────────────────────────────────

    #[test]
    fn force_quit_returns_force_quit_regardless_of_modified_state() {
        let mut buf = buf_with(&["x"]);
        assert!(matches!(dispatch("Q", &mut buf), Action::ForceQuit));
    }

    // ── m (move) command ─────────────────────────────────────

    #[test]
    fn move_range_to_after_later_line() {
        let mut buf = buf_with(&["a", "b", "c", "d", "e"]);
        let _ = dispatch("2,3m5", &mut buf);
        // Removed b, c from positions 2-3; appended after the
        // shifted-down dest. Result: a, d, e, b, c.
        assert_eq!(buf.line(1), Some("a"));
        assert_eq!(buf.line(2), Some("d"));
        assert_eq!(buf.line(3), Some("e"));
        assert_eq!(buf.line(4), Some("b"));
        assert_eq!(buf.line(5), Some("c"));
        assert_eq!(buf.current(), 5);
    }

    #[test]
    fn move_range_to_after_earlier_line() {
        let mut buf = buf_with(&["a", "b", "c", "d", "e"]);
        let _ = dispatch("4,5m1", &mut buf);
        // Move d,e to after line 1. Result: a, d, e, b, c.
        assert_eq!(buf.line(1), Some("a"));
        assert_eq!(buf.line(2), Some("d"));
        assert_eq!(buf.line(3), Some("e"));
        assert_eq!(buf.line(4), Some("b"));
        assert_eq!(buf.line(5), Some("c"));
    }

    #[test]
    fn move_to_top_with_dest_zero() {
        let mut buf = buf_with(&["a", "b", "c"]);
        let _ = dispatch("3m0", &mut buf);
        assert_eq!(buf.line(1), Some("c"));
        assert_eq!(buf.line(2), Some("a"));
        assert_eq!(buf.line(3), Some("b"));
        assert_eq!(buf.current(), 1);
    }

    #[test]
    fn move_to_end_with_dollar() {
        let mut buf = buf_with(&["a", "b", "c", "d"]);
        let _ = dispatch("1m$", &mut buf);
        // Move line 1 to after line 4 (the $). Result: b, c, d, a.
        assert_eq!(buf.line(1), Some("b"));
        assert_eq!(buf.line(2), Some("c"));
        assert_eq!(buf.line(3), Some("d"));
        assert_eq!(buf.line(4), Some("a"));
    }

    #[test]
    fn move_into_self_errors() {
        let mut buf = buf_with(&["a", "b", "c", "d", "e"]);
        let act = dispatch("2,4m3", &mut buf);
        assert!(matches!(act, Action::Error(_)));
        // Buffer unchanged
        assert_eq!(buf.line(2), Some("b"));
        assert_eq!(buf.line(3), Some("c"));
        assert_eq!(buf.line(4), Some("d"));
    }

    #[test]
    fn move_to_after_its_own_last_line_errors() {
        for cmd in ["2m2", "1,3m3", "1,3m$"] {
            let mut buf = buf_with(&["a", "b", "c"]);
            assert!(matches!(dispatch(cmd, &mut buf), Action::Error(_)), "{cmd}");
            assert_eq!(lines_of(&buf), ["a", "b", "c"], "{cmd}");
        }
    }

    #[test]
    fn move_invalid_dest_errors() {
        let mut buf = buf_with(&["a", "b"]);
        let act = dispatch("1m99", &mut buf);
        assert!(matches!(act, Action::Error(_)));
    }

    #[test]
    fn a_replacement_that_names_a_missing_group_keeps_the_digit() {
        let mut buf = buf_with(&["ab"]);
        dispatch("s/\\(a\\)b/\\1\\2/", &mut buf);
        assert_eq!(lines_of(&buf), ["a2"]);
        // The group is there but took no part in the match.
        dispatch("s/\\(x\\)*a/<\\1>/", &mut buf);
        assert_eq!(lines_of(&buf), ["<>2"]);
    }

    // ── command lists ────────────────────────────────────────

    #[test]
    fn global_runs_every_command_in_its_list_on_each_line() {
        // Expected values are Seventh Edition ed's.
        for (cmd, expected) in [
            ("g/a/s/a/Q/\\\ns/$/!/", vec!["Q!", "b", "Q!"]),
            (
                "g/a/s/a/Q/\\\na\\\nN1\\\nN2\\\n.\\\ns/N/M/",
                vec!["Q", "N1", "M2", "b", "Q", "N1", "M2"],
            ),
            ("g/b/a\\\nN1", vec!["a", "b", "N1", "a"]),
            ("g/b/i\\\nN1\\\nN2", vec!["a", "N1", "N2", "b", "a"]),
            ("g/a/c\\\nN1", vec!["N1", "b", "N1"]),
            ("g/a/c\\\n.", vec!["b"]),
            ("g/b/s/b/x\\\ny/\\\ns/$/z/", vec!["a", "x", "yz", "a"]),
            ("g/./s/zip//\\\ns/^/-/", vec!["-a", "-b", "-a"]),
            ("v/a/-d\\\nd", vec!["a"]),
        ] {
            let mut buf = buf_with(&["a", "b", "a"]);
            let act = dispatch(cmd, &mut buf);
            assert!(!matches!(act, Action::Error(_)), "{cmd}");
            assert_eq!(lines_of(&buf), expected, "{cmd}");
            dispatch("u", &mut buf);
            assert_eq!(lines_of(&buf), ["a", "b", "a"], "undo {cmd}");
        }
    }

    #[test]
    fn global_refuses_a_list_it_cannot_run_before_changing_anything() {
        for step in [
            "a", "2c", "insert", "g/a/p", "v/a/p", "u", "q", "Q", "wq", "E x", "e",
        ] {
            let cmd = format!("g/a/s/a/X/\\\n{step}");
            let mut buf = buf_with(&["a", "b", "a"]);
            buf.set_current(2);
            let act = dispatch(&cmd, &mut buf);
            assert!(
                matches!(act, Action::Error(msg) if msg.contains("g or v")),
                "{cmd}"
            );
            assert_eq!(lines_of(&buf), ["a", "b", "a"], "{cmd}");
            assert_eq!(buf.current(), 2, "{cmd}");
        }
    }

    #[test]
    fn a_newline_in_a_replacement_splits_the_line() {
        let mut buf = buf_with(&["a,b,c", "d,e", "f"]);
        dispatch("1,2s/,/\\\n/g", &mut buf);
        assert_eq!(lines_of(&buf), ["a", "b", "c", "d", "e", "f"]);
        assert_eq!(buf.current(), 5);
        let mut buf = buf_with(&["a,b,c", "d,e", "f"]);
        dispatch("g/,/s//\\\n/", &mut buf);
        assert_eq!(lines_of(&buf), ["a", "b,c", "d", "e", "f"]);
    }

    // ── u (undo) command ─────────────────────────────────────

    #[test]
    fn undo_reverses_each_command_that_changes_the_buffer() {
        for cmd in [
            "1d",
            "1,2j",
            "3m0",
            "1t.",
            "s/b/X/",
            "g/./s/$/x/",
            "v/b/d",
            "g/[ab]/m$",
        ] {
            let mut buf = buf_with(&["a", "b", "c"]);
            buf.set_current(2);
            dispatch(cmd, &mut buf);
            let changed: Vec<String> = lines_of(&buf).iter().map(|l| l.to_string()).collect();
            assert_ne!(changed, ["a", "b", "c"], "{cmd}");
            let current = buf.current();

            assert!(
                matches!(dispatch("u", &mut buf), Action::Confirm(_)),
                "{cmd}"
            );
            assert_eq!(lines_of(&buf), ["a", "b", "c"], "{cmd}");
            assert_eq!(buf.current(), 2, "{cmd}");

            dispatch("undo", &mut buf);
            assert_eq!(lines_of(&buf), changed, "a second undo redoes {cmd}");
            assert_eq!(buf.current(), current, "{cmd}");
        }
    }

    #[test]
    fn undo_skips_commands_that_changed_nothing() {
        let mut buf = buf_with(&["a", "b", "c"]);
        dispatch("1d", &mut buf);
        for cmd in ["p", "s/zip/X/", "9d", "=", "a", "1m0", "2m1"] {
            dispatch(cmd, &mut buf);
        }
        dispatch("u", &mut buf);
        assert_eq!(lines_of(&buf), ["a", "b", "c"]);
    }

    #[test]
    fn undo_after_a_global_that_changed_nothing_is_an_error() {
        // POSIX: u then has no effect.
        let mut buf = buf_with(&["a", "b", "c"]);
        dispatch("1d", &mut buf);
        dispatch("g/b/p", &mut buf);
        let act = dispatch("u", &mut buf);
        assert!(matches!(act, Action::Error(msg) if msg == "nothing to undo"));
        assert_eq!(lines_of(&buf), ["b", "c"]);
    }

    #[test]
    fn undo_needs_a_change_and_takes_no_address() {
        let mut buf = buf_with(&["a"]);
        assert!(matches!(dispatch("u", &mut buf), Action::Error(_)));
        dispatch("s/a/b/", &mut buf);
        let act = dispatch("1u", &mut buf);
        assert!(matches!(act, Action::Error(msg) if msg == "u takes no address"));
        let act = dispatch("g/./u", &mut buf);
        assert!(matches!(act, Action::Error(_)));
        assert_eq!(lines_of(&buf), ["b"]);
    }

    #[test]
    fn undo_knows_whether_the_buffer_matches_the_file() {
        let path = temp_path("undo");
        let write = format!("w {}", path.to_str().unwrap());
        let mut buf = buf_with(&["a", "b"]);
        dispatch(&write, &mut buf);
        dispatch("1d", &mut buf);
        dispatch("u", &mut buf);
        assert!(!buf.is_modified(), "back to what was written");
        dispatch("u", &mut buf);
        assert!(buf.is_modified());
        dispatch("w", &mut buf);
        dispatch("u", &mut buf);
        assert!(buf.is_modified(), "the file has the change that was undone");
        std::fs::remove_file(&path).unwrap();
    }

    // ── t (transfer/copy) command ────────────────────────────

    #[test]
    fn transfer_copies_range_after_dest() {
        let mut buf = buf_with(&["a", "b", "c"]);
        let _ = dispatch("1,2t3", &mut buf);
        // Original lines stay, copy of 1-2 appended after 3.
        assert_eq!(buf.len(), 5);
        assert_eq!(buf.line(4), Some("a"));
        assert_eq!(buf.line(5), Some("b"));
        assert_eq!(buf.current(), 5);
    }

    #[test]
    fn transfer_to_top_with_dest_zero() {
        let mut buf = buf_with(&["x", "y"]);
        let _ = dispatch("2t0", &mut buf);
        assert_eq!(buf.line(1), Some("y"));
        assert_eq!(buf.line(2), Some("x"));
        assert_eq!(buf.line(3), Some("y"));
        assert_eq!(buf.current(), 1);
    }

    #[test]
    fn transfer_within_self_is_allowed() {
        // Unlike m, t can target inside the source range.
        let mut buf = buf_with(&["a", "b", "c", "d"]);
        let act = dispatch("1,3t2", &mut buf);
        assert!(matches!(act, Action::Confirm(_)));
        assert_eq!(buf.len(), 7);
    }

    #[test]
    fn move_and_transfer_mark_buffer_modified() {
        let mut buf = buf_with(&["a", "b", "c"]);
        buf.mark_saved();
        let _ = dispatch("1t3", &mut buf);
        assert!(buf.is_modified());

        let mut buf = buf_with(&["a", "b", "c"]);
        buf.mark_saved();
        let _ = dispatch("1m3", &mut buf);
        assert!(buf.is_modified());
    }

    // ── bare s repeats last substitute ───────────────────────

    #[test]
    fn substitute_without_its_closing_delimiter_runs_to_the_end_of_the_line() {
        let mut buf = buf_with(&["abc"]);
        assert!(matches!(dispatch("s/a/b", &mut buf), Action::Print(ref l) if l == "bbc"));
        let mut buf = buf_with(&["abc"]);
        dispatch("s/b/", &mut buf);
        assert_eq!(buf.line(1), Some("ac"));
        let mut buf = buf_with(&["abc"]);
        assert!(matches!(dispatch("s/a", &mut buf), Action::Error(_)));
    }

    #[test]
    fn substitute_count_replaces_only_that_match() {
        for (cmd, want) in [("s/a/X/2", "aXa"), ("s/a/X/3", "aaX"), ("s/a/X/2p", "aXa")] {
            let mut buf = buf_with(&["aaa"]);
            assert!(
                matches!(
                    dispatch(cmd, &mut buf),
                    Action::Print(_) | Action::Confirm(_)
                ),
                "{cmd}"
            );
            assert_eq!(buf.line(1), Some(want), "{cmd}");
        }
        let mut buf = buf_with(&["aaa"]);
        assert!(matches!(dispatch("s/a/X/4", &mut buf), Action::Error(_)));
    }

    #[test]
    fn substitute_print_suffixes_choose_how_the_line_is_shown() {
        let mut buf = buf_with(&["aaa"]);
        assert!(matches!(dispatch("s/a/X/n", &mut buf), Action::Print(ref l) if l == "1\tXaa"));
        let mut buf = buf_with(&["aaa"]);
        assert!(matches!(dispatch("s/a/X/l", &mut buf), Action::Print(ref l) if l == "Xaa$"));
        let mut buf = buf_with(&["aaa"]);
        assert!(matches!(dispatch("s/a/X/gp", &mut buf), Action::Print(ref l) if l == "XXX"));
    }

    #[test]
    fn substitute_rejects_suffixes_it_does_not_understand() {
        for cmd in [
            "s/a/X/z", "s/a/X/gq", "s/a/X/2g", "s/a/X/g2", "s/a/X/0", "s/a/X/pp", "s/a/X/ g",
            "s/a/X/gg",
        ] {
            let mut buf = buf_with(&["aaa"]);
            assert!(matches!(dispatch(cmd, &mut buf), Action::Error(_)), "{cmd}");
            assert_eq!(buf.line(1), Some("aaa"), "{cmd}");
        }
    }

    #[test]
    fn bare_s_repeats_the_count_too() {
        let mut buf = buf_with(&["aaa", "aaa"]);
        dispatch("1s/a/X/2", &mut buf);
        dispatch("2s", &mut buf);
        assert_eq!(buf.line(2), Some("aXa"));
    }

    #[test]
    fn percent_alone_is_the_previous_replacement() {
        let mut buf = buf_with(&["ab"]);
        dispatch("s/a/X/", &mut buf);
        dispatch("s/b/%/", &mut buf);
        assert_eq!(buf.line(1), Some("XX"));
        dispatch("s/X/a%/", &mut buf);
        assert_eq!(buf.line(1), Some("a%X"));
        let mut fresh = buf_with(&["ab"]);
        assert!(matches!(dispatch("s/a/%/", &mut fresh), Action::Error(_)));
        assert_eq!(fresh.line(1), Some("ab"));
    }

    #[test]
    fn backslash_can_be_the_delimiter() {
        let mut buf = buf_with(&["a"]);
        dispatch("s\\a\\b\\", &mut buf);
        assert_eq!(buf.line(1), Some("b"));
    }

    #[test]
    fn a_delimiter_that_is_not_one_ascii_byte_is_an_error_not_a_panic() {
        for cmd in [
            "s\u{e9}*\u{d7}j\\",
            "s\u{e9}a\u{e9}b\u{e9}",
            "g\u{e9}a\u{e9}p",
            "s a b ",
        ] {
            let mut buf = buf_with(&["a"]);
            assert!(matches!(dispatch(cmd, &mut buf), Action::Error(_)), "{cmd}");
            assert_eq!(buf.line(1), Some("a"), "{cmd}");
        }
    }

    #[test]
    fn substitute_with_an_invalid_address_is_not_remembered() {
        let mut buf = buf_with(&["aaa", "bbb"]);
        assert!(matches!(dispatch("9s/a/X/g", &mut buf), Action::Error(_)));
        assert!(matches!(dispatch("1s", &mut buf), Action::Error(_)));
        assert_eq!(buf.line(1), Some("aaa"));
    }

    #[test]
    fn bare_s_with_no_prior_substitute_errors() {
        let mut buf = buf_with(&["hello world"]);
        let act = dispatch("s", &mut buf);
        assert!(matches!(act, Action::Error(_)));
    }

    #[test]
    fn bare_s_repeats_last_substitute() {
        let mut buf = buf_with(&["foo", "foo", "foo"]);
        let _ = dispatch("1s/foo/bar/", &mut buf);
        assert_eq!(buf.line(1), Some("bar"));
        // Bare s on a different line replays it.
        let _ = dispatch("2s", &mut buf);
        assert_eq!(buf.line(2), Some("bar"));
        let _ = dispatch("3s", &mut buf);
        assert_eq!(buf.line(3), Some("bar"));
    }

    #[test]
    fn bare_s_preserves_global_flag() {
        let mut buf = buf_with(&["xxx xxx xxx"]);
        let _ = dispatch("s/x/Y/g", &mut buf);
        assert_eq!(buf.line(1), Some("YYY YYY YYY"));
        // Reset the line content, then bare s should also be global.
        buf.replace_line(1, "xxx xxx xxx".to_string());
        let _ = dispatch("s", &mut buf);
        assert_eq!(buf.line(1), Some("YYY YYY YYY"));
    }

    // ── substitute over multi-byte UTF-8 characters ────────────
    // (issue #13: `.` and bracket expressions in bre.rs now consume
    // a whole UTF-8 character, matching GNU ed's counts, closing the
    // gap #10 had worked around with a boundary check.)

    #[test]
    fn substitute_dot_global_on_multibyte_line_matches_by_character() {
        let mut buf = buf_with(&["café"]);
        let act = dispatch("s/./Y/g", &mut buf);
        assert!(!matches!(act, Action::Error(_)));
        // Four characters, not café's five bytes.
        assert_eq!(buf.line(1), Some("YYYY"));
    }

    #[test]
    fn substitute_does_not_panic_when_search_would_slide_into_a_character() {
        // A failed match attempt starting exactly on a multi-byte
        // character must not fall through to the search trying the
        // bytes inside it as further starting offsets: that used to
        // panic run_substitute's UTF-8 rebuild (a real bug caught
        // while closing out issue #13, distinct from the atom-width
        // fix itself — the failure lived in bre::Regex::find's
        // search loop).
        let mut buf = buf_with(&["\u{20ac}yq"]); // "€yq"
        let act = dispatch("s/\\(..\\)y/[\\1]/", &mut buf);
        assert!(matches!(act, Action::Error(_)));
        assert_eq!(buf.line(1), Some("\u{20ac}yq"));
    }

    #[test]
    fn global_substitute_with_star_that_can_match_empty_preserves_characters() {
        // `[a-z]*` matches zero-width at é, and stepping past an empty
        // match has to move a whole character, not a byte. The empty
        // match right after `caf` is not a new match. sed gives XéX.
        let mut buf = buf_with(&["café"]);
        let act = dispatch("s/[a-z]*/X/g", &mut buf);
        assert!(!matches!(act, Action::Error(_)));
        assert_eq!(buf.line(1), Some("XéX"));
    }

    #[test]
    fn substitute_global_matches_caret_once_and_skips_adjacent_empty_matches() {
        // Expected values are sed's: GNU ed refuses the empty-match
        // cases with "Infinite substitution loop".
        for (line, cmd, want) in [
            ("aaa", "s/^a/X/g", "Xaa"),
            ("baaac", "s/a*/X/g", "XbXcX"),
            ("abc", "s/x*/-/g", "-a-b-c-"),
            ("abc", "s/b*/-/g", "-a-c-"),
            ("bca", "s/a*$/E/g", "bcE"),
            ("abc", "s/$/!/g", "abc!"),
        ] {
            let mut buf = buf_with(&[line]);
            dispatch(cmd, &mut buf);
            assert_eq!(buf.line(1), Some(want), "{cmd} on {line}");
        }
    }

    // ── search addresses: /pattern/ and ?pattern? ─────────────
    // (issue #7)

    #[test]
    fn forward_search_finds_next_matching_line() {
        let mut buf = buf_with(&["alpha", "beta", "gamma"]);
        buf.set_current(1);
        let act = dispatch("/beta/p", &mut buf);
        assert!(matches!(act, Action::Print(ref s) if s == "beta"));
        assert_eq!(buf.current(), 2);
    }

    #[test]
    fn backward_search_wraps_past_the_top() {
        let mut buf = buf_with(&["alpha", "beta", "gamma"]);
        buf.set_current(1);
        let act = dispatch("?gamma?p", &mut buf);
        assert!(matches!(act, Action::Print(ref s) if s == "gamma"));
        assert_eq!(buf.current(), 3);
    }

    #[test]
    fn forward_search_wraps_past_the_bottom() {
        let mut buf = buf_with(&["alpha", "beta", "gamma"]);
        buf.set_current(3);
        let act = dispatch("/alpha/p", &mut buf);
        assert!(matches!(act, Action::Print(ref s) if s == "alpha"));
        assert_eq!(buf.current(), 1);
    }

    #[test]
    fn search_can_match_current_line_on_full_wraparound() {
        // Only the current line matches, so the search has to go all
        // the way around the buffer and back to it.
        let mut buf = buf_with(&["alpha", "beta"]);
        buf.set_current(1);
        let act = dispatch("/alpha/p", &mut buf);
        assert!(matches!(act, Action::Print(ref s) if s == "alpha"));
    }

    #[test]
    fn search_with_no_match_errors() {
        let mut buf = buf_with(&["alpha", "beta"]);
        buf.set_current(1);
        let act = dispatch("/nope/p", &mut buf);
        assert!(matches!(act, Action::Error(_)));
    }

    #[test]
    fn search_address_with_no_command_letter_prints() {
        // A bare address with nothing after it defaults to "go there
        // and print", same as any other address form.
        let mut buf = buf_with(&["alpha", "beta"]);
        buf.set_current(1);
        let act = dispatch("/beta", &mut buf);
        assert!(matches!(act, Action::Print(ref s) if s == "beta"));
    }

    #[test]
    fn search_pattern_can_escape_its_own_delimiter() {
        let mut buf = buf_with(&["foo/bar", "baz"]);
        buf.set_current(1);
        let act = dispatch("/foo\\/bar/p", &mut buf);
        assert!(matches!(act, Action::Print(ref s) if s == "foo/bar"));
    }

    #[test]
    fn search_address_works_as_a_range_endpoint() {
        let mut buf = buf_with(&["one", "two", "three", "four"]);
        buf.set_current(1);
        let act = dispatch("/two/,/four/p", &mut buf);
        assert!(matches!(act, Action::Print(_)));
    }

    #[test]
    fn search_on_empty_buffer_errors_not_panics() {
        let mut buf = Buffer::new();
        let act = dispatch("/x/p", &mut buf);
        assert!(matches!(act, Action::Error(_)));
    }

    #[test]
    fn dot_after_literal_consumes_the_whole_next_character() {
        // "f." matches 'f' plus the whole of é (not just its first
        // byte), so the replacement swallows both.
        let mut buf = buf_with(&["café"]);
        let act = dispatch("s/f./Z/", &mut buf);
        assert!(!matches!(act, Action::Error(_)));
        assert_eq!(buf.line(1), Some("caZ"));
    }

    #[test]
    fn substitute_whole_multibyte_character_still_works() {
        let mut buf = buf_with(&["café"]);
        let act = dispatch("s/é/e/", &mut buf);
        assert!(!matches!(act, Action::Error(_)));
        assert_eq!(buf.line(1), Some("cafe"));
    }

    #[test]
    fn bare_s_without_global_flag_stays_non_global() {
        let mut buf = buf_with(&["aaa aaa"]);
        let _ = dispatch("s/a/Z/", &mut buf);
        // First a only.
        assert_eq!(buf.line(1), Some("Zaa aaa"));
        let _ = dispatch("s", &mut buf);
        // Bare s repeats: still non-global, so next first-a becomes Z.
        assert_eq!(buf.line(1), Some("ZZa aaa"));
    }

    #[test]
    fn explicit_s_updates_the_remembered_state() {
        let mut buf = buf_with(&["one two three"]);
        let _ = dispatch("s/one/ONE/", &mut buf);
        assert_eq!(buf.line(1), Some("ONE two three"));
        // A new explicit s replaces the remembered command.
        let _ = dispatch("s/two/TWO/", &mut buf);
        assert_eq!(buf.line(1), Some("ONE TWO three"));
        // Reset and confirm bare s now reuses the SECOND substitute.
        buf.replace_line(1, "one two three".to_string());
        let _ = dispatch("s", &mut buf);
        assert_eq!(buf.line(1), Some("one TWO three"));
    }

    // ── the empty pattern reuses the last one ─────────────────

    #[test]
    fn an_empty_pattern_reuses_the_last_one() {
        // Each case: commands, and the buffer they leave. Expected
        // values are GNU ed's.
        for (cmds, lines) in [
            (&["/foo/", "s//X/"][..], ["a1", "X", "b3", "foo6"]),
            (&["1", "/foo/s//X/"], ["a1", "X", "b3", "foo6"]),
            (&["g/foo/s//X/"], ["a1", "X", "b3", "X6"]),
            (&["2s/foo/Y/", "4s//Z/"], ["a1", "Y", "b3", "Z6"]),
            (&["2s/foo/Y/", "/b3/", "s//Z/"], ["a1", "Y", "Z", "foo6"]),
            (&["g/foo/p", "v//d"], ["foo", "foo6", "", ""]),
            (&["1", "/foo/,$g//d"], ["a1", "b3", "", ""]),
            (&["1", "/foo/", "//s/$/!/"], ["a1", "foo", "b3", "foo6!"]),
            (&["1", "/foo/", "??s/$/!/"], ["a1", "foo", "b3", "foo6!"]),
        ] {
            let mut buf = buf_with(&["a1", "foo", "b3", "foo6"]);
            for cmd in cmds {
                assert!(
                    !matches!(dispatch(cmd, &mut buf), Action::Error(_)),
                    "{cmds:?}: {cmd}"
                );
            }
            let expected: Vec<&str> = lines.into_iter().filter(|l| !l.is_empty()).collect();
            assert_eq!(lines_of(&buf), expected, "{cmds:?}");
        }
    }

    #[test]
    fn an_empty_pattern_with_no_last_one_is_an_error() {
        for cmd in ["s//X/", "//", "??", "g//p", "v//d"] {
            let mut buf = buf_with(&["a", "b"]);
            assert!(
                matches!(dispatch(cmd, &mut buf), Action::Error(msg) if msg == "no previous pattern"),
                "{cmd}"
            );
            assert_eq!(lines_of(&buf), ["a", "b"], "{cmd}");
        }
    }

    #[test]
    fn a_pattern_that_did_not_match_is_still_the_last_one() {
        let mut buf = buf_with(&["foo", "bar"]);
        let _ = dispatch("/foo/", &mut buf);
        let _ = dispatch("/zip/", &mut buf);
        assert!(matches!(dispatch("1s//X/", &mut buf), Action::Error(msg) if msg == "no match"));
        assert_eq!(lines_of(&buf), ["foo", "bar"]);
    }

    #[test]
    fn bare_s_repeats_a_substitute_made_with_the_empty_pattern() {
        let mut buf = buf_with(&["foo", "foo", "bar"]);
        let _ = dispatch("1s/foo/X/", &mut buf);
        let _ = dispatch("2s//Y/", &mut buf);
        let _ = dispatch("/bar/", &mut buf);
        buf.replace_line(1, "foo".to_string());
        let _ = dispatch("1s", &mut buf);
        assert_eq!(buf.line(1), Some("Y"));
    }

    #[test]
    fn edit_keeps_the_last_pattern_and_substitute() {
        let path = temp_path("edit_keeps_pattern");
        std::fs::write(&path, "foo\nfoo\n").unwrap();
        let mut buf = buf_with(&["foo"]);
        let _ = dispatch("s/foo/X/", &mut buf);
        let _ = dispatch(&format!("E {}", path.display()), &mut buf);
        let _ = dispatch("1s//Y/", &mut buf);
        let _ = dispatch("2s", &mut buf);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(lines_of(&buf), ["Y", "Y"]);
    }

    // ── = (line number) command ───────────────────────────────

    #[test]
    fn equals_prints_the_addressed_line_number() {
        // Expected values are GNU ed's.
        for (cmd, number) in [
            ("=", "3"),
            (".=", "2"),
            ("0=", "0"),
            ("1,2=", "2"),
            ("/a/=", "1"),
            ("$-1=", "2"),
        ] {
            let mut buf = buf_with(&["a", "b", "c"]);
            buf.set_current(2);
            assert!(
                matches!(dispatch(cmd, &mut buf), Action::Print(n) if n == number),
                "{cmd}"
            );
            assert_eq!(buf.current(), 2, "{cmd} must not move the current line");
        }
        assert!(matches!(dispatch("=", &mut Buffer::new()), Action::Print(n) if n == "0"));
    }

    #[test]
    fn equals_rejects_an_address_past_the_end() {
        let mut buf = buf_with(&["a", "b"]);
        assert!(matches!(dispatch("9=", &mut buf), Action::Error(msg) if msg == "invalid address"));
    }

    // ── ranges with an address left out ──────────────────────

    #[test]
    fn a_range_with_an_address_left_out_selects_the_lines_ed_does() {
        // Each case: address, the lines it selects from line 2.
        // Expected values are GNU ed's.
        for (address, lines) in [
            ("1,", "1"),
            ("2,", "2"),
            ("$,", "4"),
            ("/c/,", "3"),
            ("1+1,", "2"),
            (",2", "1 2"),
            (", 2", "1 2"),
            (",/c/", "1 2 3"),
            (",+1", "1 2 3"),
            (";3", "2 3"),
            (";+1", "2 3"),
            (",", "1 2 3 4"),
            (";", "2 3 4"),
        ] {
            let mut buf = buf_with(&["1", "2", "c", "4"]);
            buf.set_current(2);
            let Action::Print(printed) = dispatch(&format!("{address}n"), &mut buf) else {
                panic!("{address} should print");
            };
            let numbers: Vec<&str> = printed
                .lines()
                .filter_map(|l| l.split('\t').next())
                .collect();
            assert_eq!(numbers.join(" "), lines, "{address}");
        }
    }

    #[test]
    fn a_trailing_comma_does_not_delete_past_its_address() {
        let mut buf = buf_with(&["a", "b", "c"]);
        let _ = dispatch("1,d", &mut buf);
        assert_eq!(lines_of(&buf), ["b", "c"]);
    }

    #[test]
    fn a_leading_semicolon_cannot_reach_back_past_the_current_line() {
        let mut buf = buf_with(&["a", "b", "c"]);
        buf.set_current(3);
        assert!(
            matches!(dispatch(";1p", &mut buf), Action::Error(msg) if msg == "invalid address")
        );
    }

    // ── address offsets ──────────────────────────────────────

    #[test]
    fn offsets_apply_to_any_address() {
        // Each case: command, the current line it leaves, starting from
        // line 3. Expected values are GNU ed's.
        for (cmd, line) in [
            ("$-2p", 4),
            ("5-3p", 2),
            ("/bar/+1p", 5),
            ("?foo?+1p", 3),
            (".-2p", 1),
            ("--p", 1),
            ("+++p", 6),
            ("-1+2p", 4),
            ("5-3+1p", 3),
            ("1-3+4p", 2),
            ("/bar/2p", 6),
            ("1 2p", 3),
            ("+ 2p", 6),
            ("$ - 1 p", 6),
            ("1 , 2 p", 2),
            ("1,3-1p", 2),
            ("$-2", 4),
        ] {
            let mut buf = buf_with(&["a1", "foo", "b3", "bar", "c5", "foo6"]);
            buf.set_current(3);
            let act = dispatch(cmd, &mut buf);
            assert!(matches!(act, Action::Print(_)), "{cmd}");
            assert_eq!(buf.current(), line, "{cmd}");
        }
    }

    #[test]
    fn an_offset_that_leaves_the_buffer_is_an_error() {
        for cmd in [
            "1-2p",
            "$+1p",
            "1-1p",
            "99999999999999999999+1p",
            "9223372036854775807+9p",
        ] {
            let mut buf = buf_with(&["a", "b", "c"]);
            buf.set_current(2);
            assert!(
                matches!(dispatch(cmd, &mut buf), Action::Error(msg) if msg == "invalid address"),
                "{cmd}"
            );
            assert_eq!(buf.current(), 2, "{cmd}");
        }
    }

    #[test]
    fn move_and_transfer_destinations_take_offsets() {
        let mut buf = buf_with(&["a", "b", "c", "d"]);
        let _ = dispatch("1m$-1", &mut buf);
        assert_eq!(lines_of(&buf), ["b", "c", "a", "d"]);
        let _ = dispatch("$t1-1", &mut buf);
        assert_eq!(lines_of(&buf), ["d", "b", "c", "a", "d"]);
    }

    // ── non-ASCII input ──────────────────────────────────────

    #[test]
    fn non_ascii_command_letter_is_an_error_not_a_panic() {
        let mut buf = buf_with(&["a", "b"]);
        // The command letter is taken as a character, so a multi-byte
        // one reports an unknown command instead of slicing `rest`
        // off a char boundary.
        assert!(matches!(dispatch("\u{e9}", &mut buf), Action::Error(_)));
        assert!(matches!(
            dispatch("\u{4e16}\u{754c}", &mut buf),
            Action::Error(_)
        ));
        // With an address in front, and with trailing arguments.
        assert!(matches!(dispatch("1\u{e9}", &mut buf), Action::Error(_)));
        assert!(matches!(
            dispatch("1,2\u{e9}foo", &mut buf),
            Action::Error(_)
        ));
        // The buffer is untouched by any of them.
        assert_eq!(buf.len(), 2);
        assert_eq!(buf.line(1), Some("a"));
    }
}
