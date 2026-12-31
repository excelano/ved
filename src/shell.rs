// Shell commands: `!command`, and the `!command` that `e`, `r` and `w`
// take in place of a file.
//
// An interrupt at the terminal reaches the command and ved both. It is meant
// for the command, so ved drops it once the command is done.
//
// Author: David M. Anderson
// Built with AI assistance (Claude, Anthropic)

use std::io::{ErrorKind, Write};
use std::process::{Command, ExitStatus, Stdio};

/// Replace a `!` at the front of `input` with the `previous` command and
/// each `%` with the `filename`, and return whether there were any. `\%` is
/// a percent sign.
pub fn expand(
    input: &str,
    filename: Option<&str>,
    previous: Option<&str>,
) -> Result<(String, bool), String> {
    let mut replaced = input.starts_with('!');
    let (mut command, input) = match input.strip_prefix('!') {
        Some(rest) => (
            previous.ok_or("no previous shell command")?.to_string(),
            rest,
        ),
        None => (String::new(), input),
    };
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'%') => command.extend(chars.next()),
            '%' => {
                command.push_str(filename.ok_or("no current filename")?);
                replaced = true;
            }
            c => command.push(c),
        }
    }
    if command.trim().is_empty() {
        return Err("no shell command".to_string());
    }
    Ok((command, replaced))
}

/// Run `command` on the terminal.
pub fn run(command: &str) -> Result<ExitStatus, String> {
    let status = shell(command).status();
    crate::signals::forget_interrupt();
    status.map_err(cannot_run)
}

/// Run `command` and return what it prints.
pub fn read(command: &str) -> Result<(String, ExitStatus), String> {
    let output = shell(command)
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit())
        .output();
    crate::signals::forget_interrupt();
    let output = output.map_err(cannot_run)?;
    let text = String::from_utf8(output.stdout)
        .map_err(|_| "the command's output is not UTF-8".to_string())?;
    Ok((text, output.status))
}

/// Run `command` with `text` as its input. It need not read all of it.
pub fn write(command: &str, text: &str) -> Result<ExitStatus, String> {
    let mut child = shell(command)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(cannot_run)?;
    let written = match child.stdin.take() {
        Some(mut stdin) => stdin.write_all(text.as_bytes()),
        None => Ok(()),
    };
    let status = child.wait();
    crate::signals::forget_interrupt();
    let status = status.map_err(cannot_run)?;
    match written {
        Err(e) if e.kind() != ErrorKind::BrokenPipe => {
            Err(format!("cannot write to the command: {e}"))
        }
        _ => Ok(status),
    }
}

/// What to say about a command that failed, or None if it succeeded.
pub fn failure(status: ExitStatus) -> Option<String> {
    match status.code() {
        Some(0) => None,
        Some(code) => Some(format!("exit status {code}")),
        None => Some("stopped by a signal".to_string()),
    }
}

fn cannot_run(e: std::io::Error) -> String {
    format!("cannot run the shell: {e}")
}

#[cfg(not(windows))]
fn shell(command: &str) -> Command {
    let mut shell = Command::new("sh");
    shell.arg("-c").arg(command);
    shell
}

/// `cmd` has its own quoting rules, so it gets the command as typed. With
/// `/S` it removes one pair of quotes around the command and no others.
#[cfg(windows)]
fn shell(command: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut shell = Command::new("cmd");
    shell.args(["/S", "/C"]).raw_arg(format!("\"{command}\""));
    shell
}
