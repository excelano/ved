// Run the ved binary on a script and check what it printed, the file it
// left, and its exit status.
//
// Author: David M. Anderson
// Built with AI assistance (Claude, Anthropic)

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Run {
    stdout: String,
    status: i32,
    file: String,
}

fn run(args: &[&str], content: &str, script: &str) -> Run {
    // Parallel scripts can start on the same clock tick.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir: PathBuf =
        std::env::temp_dir().join(format!("ved_cli_{}_{nanos}_{id}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("f.txt"), content).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_ved"))
        .args(args)
        .arg("f.txt")
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let file = std::fs::read_to_string(dir.join("f.txt")).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    Run {
        stdout: String::from_utf8(out.stdout).unwrap(),
        status: out.status.code().unwrap(),
        file,
    }
}

#[test]
fn a_clean_script_exits_zero() {
    let r = run(&[], "one\n", "s/one/two/\nw\nq\n");
    assert_eq!(r.status, 0);
    assert_eq!(r.file, "two\n");
}

#[test]
fn global_change_reports_an_error_and_leaves_the_file_intact() {
    let r = run(&["-s"], "a\nb\nc\n", "g/b/c\n,p\nw\nq\n");
    assert_eq!(r.status, 1);
    assert_eq!(
        r.stdout,
        "? a, i and c inside g or v need text: end every line but the last with \\\na\nb\nc\n"
    );
    assert_eq!(r.file, "a\nb\nc\n");
}

#[test]
fn any_error_makes_the_exit_status_nonzero() {
    let r = run(&[], "one\n", "zz\n1p\nq\n");
    assert_eq!(r.status, 1);
    assert!(
        r.stdout.contains("one"),
        "commands after the error still run"
    );
}

#[test]
fn the_modified_buffer_warning_counts_as_an_error() {
    let r = run(&[], "one\n", "a\nX\n.\nq\nq\n");
    assert_eq!(r.status, 1);
    assert_eq!(r.file, "one\n");
}

#[test]
fn wq_saves_and_exits() {
    let r = run(&[], "one\n", "s/one/ONE/\nwq\n");
    assert_eq!(r.status, 0);
    assert_eq!(r.file, "ONE\n");
}

#[test]
fn end_of_input_on_a_modified_buffer_warns_like_q() {
    let r = run(&[], "one\n", "a\nX\n.\n");
    assert!(r.stdout.contains("warning: buffer modified"));
    assert_eq!(r.status, 1);
    assert_eq!(r.file, "one\n");
}

#[test]
fn end_of_input_on_a_saved_buffer_exits_quietly() {
    let r = run(&[], "one\n", "a\nX\n.\nw\n");
    assert!(!r.stdout.contains("warning"));
    assert_eq!(r.status, 0);
    assert_eq!(r.file, "one\nX\n");
}

#[test]
fn script_flag_prints_only_what_the_script_asks_for() {
    let r = run(&["-s"], "hello\n", ",p\nd\nw\nq\n");
    assert_eq!(r.stdout, "hello\n");
    assert_eq!(r.file, "");
}

#[test]
fn script_flag_keeps_s_quiet_unless_it_has_a_print_suffix() {
    let r = run(&["-s"], "aaa\n", "s/a/X/\ns/a/Y/p\nw\nq\n");
    assert_eq!(r.stdout, "XYa\n");
    assert_eq!(r.file, "XYa\n");
}

#[test]
fn script_flag_still_reports_errors() {
    let r = run(&["-s"], "one\n", "zz\nq\n");
    assert_eq!(r.stdout, "? unknown command: zz\n");
    assert_eq!(r.status, 1);
}

#[test]
fn without_the_script_flag_ved_confirms_each_command() {
    let r = run(&[], "hello\n", ",p\nd\nw\nq\n");
    assert_eq!(
        r.stdout,
        "6\nhello\ndeleted line 1\nwrote 0 bytes to f.txt\n"
    );
}

#[test]
fn capital_h_turns_error_explanations_off_and_on() {
    let r = run(&["-s"], "one\n", "zz\nH\nyy\nH\nxx\nq\n");
    assert_eq!(
        r.stdout,
        "? unknown command: zz\n?\nunknown command: yy\n? unknown command: xx\n"
    );
    assert_eq!(r.status, 1);
}

#[test]
fn capital_h_confirms_the_new_setting() {
    let r = run(&[], "one\n", "H\nH\nq\n");
    assert_eq!(
        r.stdout,
        "4\nerror explanations off\nerror explanations on\n"
    );
    assert_eq!(r.status, 0);
}

#[test]
fn h_explains_the_last_error() {
    let r = run(&["-s"], "one\n", "h\nH\nzz\n1p\nh\nq\n");
    assert_eq!(r.stdout, "?\none\nunknown command: zz\n");
}

#[test]
fn h_explains_the_modified_buffer_warning_without_resetting_it() {
    let r = run(&["-s"], "one\n", "H\n1d\nq\nh\nq\n");
    assert_eq!(r.stdout, "?\nwarning: buffer modified\n");
}

#[test]
fn h_and_capital_h_work_inside_g() {
    let r = run(&["-s"], "one\n", "zz\ng/one/h\ng/one/H\nyy\nq\n");
    assert_eq!(r.stdout, "? unknown command: zz\nunknown command: zz\n?\n");
}

#[test]
fn a_global_that_selects_nothing_is_silent_and_succeeds() {
    let r = run(&["-s"], "a\nb\nc\n", "2p\ng/zz/p\nv/./d\n.=\nq\n");
    assert_eq!(r.stdout, "b\n2\n");
    assert_eq!(r.status, 0);
}

#[test]
fn a_backslash_continues_g_and_s_on_the_next_line() {
    let script = "g/a/s/a/Q/\\\na\\\nnew\n$s/b/x\\\ny/\n,n\nw\nq\n";
    let r = run(&["-s"], "a\nb\n", script);
    assert_eq!(r.stdout, "1\tQ\n2\tnew\n3\tx\n4\ty\n");
    assert_eq!(r.status, 0);
    assert_eq!(r.file, "Q\nnew\nx\ny\n");
}

#[test]
fn a_command_cut_off_by_the_end_of_input_does_not_run() {
    let r = run(&["-s"], "a\nb\n", "g/a/s/a/Q/\\\n");
    assert_eq!(r.stdout, "? unexpected end of input\n");
    assert_eq!(r.status, 1);
}

#[test]
fn undo_takes_back_all_the_text_one_command_entered() {
    let r = run(
        &["-s"],
        "a\nb\n",
        "1a\nx\ny\n.\nu\n,p\nu\n2c\nz\n.\nu\n,n\nw\nq\n",
    );
    assert_eq!(r.stdout, "a\nb\n1\ta\n2\tx\n3\ty\n4\tb\n");
    assert_eq!(r.status, 0);
}

#[test]
fn undoing_a_change_that_was_written_makes_q_warn() {
    let r = run(&["-s"], "a\nb\n", "1d\nw\nu\nq\nq\n");
    assert_eq!(r.stdout, "? warning: buffer modified\n");
    assert_eq!(r.file, "b\n");
}

#[test]
fn a_substitute_that_misses_inside_g_does_not_fail_the_script() {
    let r = run(&["-s"], "ax\nab\n", "g/a/s/b/X/p\nw\nq\n");
    assert_eq!(r.stdout, "aX\n");
    assert_eq!(r.file, "ax\naX\n");
    assert_eq!(r.status, 0);
}
