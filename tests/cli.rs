// Run the ved binary on a script and check what it printed, the file it
// left, and its exit status.
//
// Author: David M. Anderson
// Built with AI assistance (Claude, Anthropic)

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Run {
    stdout: String,
    status: i32,
    file: String,
}

fn run(args: &[&str], content: &str, script: &str) -> Run {
    let dir = temp_dir();
    std::fs::write(dir.join("f.txt"), content).unwrap();
    let out = ved_in(&dir, &[args, &["f.txt"]].concat(), script);
    let file = std::fs::read_to_string(dir.join("f.txt")).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    Run {
        stdout: String::from_utf8(out.stdout).unwrap(),
        status: out.status.code().unwrap(),
        file,
    }
}

fn temp_dir() -> PathBuf {
    // Parallel scripts can start on the same clock tick.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("ved_cli_{}_{nanos}_{id}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn ved_in(dir: &Path, args: &[&str], script: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ved"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // ved can exit without reading its input.
    let _ = child.stdin.take().unwrap().write_all(script.as_bytes());
    child.wait_with_output().unwrap()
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

#[test]
fn a_shell_command_runs_and_leaves_the_buffer_alone() {
    let r = run(&["-s"], "a\nb\n", "1p\n!echo hi\n.=\nq\n");
    assert_eq!(r.stdout.replace('\r', ""), "a\nhi\n1\n");
    assert_eq!(r.status, 0);
    let r = run(&[], "a\n", "!echo hi\nq\n");
    assert_eq!(r.stdout.replace('\r', ""), "2\nhi\n!\n");
}

#[test]
fn r_e_and_w_take_a_shell_command_in_place_of_a_file() {
    let r = run(&["-s"], "b\na\n", "1r !echo new\nw !sort\nq\nq\n");
    assert_eq!(
        r.stdout.replace('\r', ""),
        "a\nb\nnew\n? warning: buffer modified\n"
    );
    assert_eq!(r.file, "b\na\n", "w !command does not write the file");
    let r = run(&["-s"], "b\na\n", "e !echo new\nw\nq\n");
    assert_eq!(
        r.file.replace('\r', ""),
        "new\n",
        "e !command keeps the filename"
    );
    assert_eq!(r.status, 0);
}

#[test]
fn a_shell_command_expands_percent_and_a_leading_bang() {
    let script = "!echo \\%\n!echo %\n!!\n!! \\%\nr !echo [%]\n$p\nQ\n";
    let r = run(&["-s"], "a\n", script);
    assert_eq!(
        r.stdout.replace('\r', ""),
        "%\n\
         echo f.txt\nf.txt\n\
         echo f.txt\nf.txt\n\
         echo f.txt %\nf.txt %\n\
         echo [f.txt]\n[f.txt]\n"
    );
}

#[test]
fn a_failing_shell_command_is_reported_but_is_not_an_error() {
    let r = run(&[], "a\n", "!exit 3\nr !exit 4\nw !exit 5\nq\n");
    assert_eq!(
        r.stdout,
        "2\nexit status 3\n!\n0\nexit status 4\nwrote 2 bytes to !exit 5\nexit status 5\n"
    );
    assert_eq!(r.status, 0);
}

#[test]
fn a_shell_command_that_cannot_run_is_an_error() {
    for (command, reason) in [
        ("!!", "no previous shell command"),
        ("!", "no shell command"),
        ("1!echo x", "! takes no address"),
        ("wq !cat", "wq needs a file; use w !command, then q"),
        ("g/a/!echo x", "cannot use ! inside g or v"),
    ] {
        let r = run(&["-s"], "a\n", &format!("{command}\nq\n"));
        assert_eq!(r.stdout, format!("? {reason}\n"), "{command}");
        assert_eq!(r.status, 1, "{command}");
    }
}

#[test]
fn w_does_not_mind_a_command_that_stops_reading() {
    let r = run(&["-s"], &"line\n".repeat(50_000), "w !exit 0\nq\n");
    assert_eq!((r.stdout.as_str(), r.status), ("", 0));
}

#[test]
fn w_to_another_file_keeps_the_remembered_filename() {
    let r = run(&["-s"], "a\nb\n", "w other.txt\n1d\nw\nq\n");
    assert_eq!((r.file.as_str(), r.status), ("b\n", 0));
    let r = run(&["-s"], "a\nb\n", "1d\nw\n1d\nwq other.txt\n");
    assert_eq!((r.file.as_str(), r.status), ("b\n", 0));
}

#[test]
fn s_without_its_closing_delimiter_prints_the_line() {
    for args in [&["-s"][..], &[]] {
        let r = run(args, "a\nb\n", "1s/a/x\n2s/b/\nQ\n");
        let count = if args.is_empty() { "4\n" } else { "" };
        assert_eq!(r.stdout, format!("{count}x\n\n"));
    }
}

#[test]
fn r_checks_its_address_in_an_empty_buffer() {
    for address in ["1", "2,3", "/x/"] {
        let script = format!("{address}r !echo x\n,p\nQ\n");
        let r = run(&["-s"], "", &script);
        assert_eq!(r.status, 1, "{address}");
        assert!(!r.stdout.lines().any(|line| line == "x"), "{address}");
    }
    for address in ["", "0", "$", "."] {
        let r = run(&["-s"], "", &format!("{address}r !echo x\n,p\nQ\n"));
        assert_eq!(r.stdout.replace('\r', ""), "x\n", "{address}");
    }
}

#[test]
fn r_reads_above_the_first_line_at_address_0() {
    let r = run(&["-s"], "a\nb\n", "0r !echo x\n.=\n,p\nQ\n");
    assert_eq!(r.stdout.replace('\r', ""), "1\nx\na\nb\n");
}

#[test]
fn a_range_with_no_command_prints_its_last_line() {
    for (range, line) in [
        ("1,2", "b"),
        (",", "c"),
        ("2,", "b"),
        ("1", "a"),
        ("3;-", "b"),
        ("1,2p", "a\nb"),
    ] {
        let r = run(&["-s"], "a\nb\nc\n", &format!("{range}\n.p\nQ\n"));
        let last = line.lines().last().unwrap();
        assert_eq!(r.stdout, format!("{line}\n{last}\n"), "{range}");
    }
}

#[test]
fn input_that_ends_with_no_text_sets_the_current_line() {
    for (script, current) in [
        ("2a\n.\n", "2"),
        ("2i\n.\n", "2"),
        ("1i\n.\n", "1"),
        ("2,3c\n.\n", "2"),
        ("3,4c\n.\n", "2"),
        ("1,4c\n.\n", "0"),
        ("2i\nx\n.\n", "2"),
        ("2,3c\nx\ny\n.\n", "3"),
        ("g/b/i\\\n.\n", "2"),
        ("g/b/c\\\n.\n", "2"),
        ("g/b/c\\\nx\n", "2"),
    ] {
        let r = run(&["-s"], "a\nb\nc\nd\n", &format!("{script}.=\nQ\n"));
        assert_eq!(r.stdout, format!("{current}\n"), "{script}");
    }
}

#[test]
fn g_and_v_without_a_closing_delimiter_print_the_lines() {
    for (command, printed) in [("g/a", "a\nab\n"), ("v/a", "b\n"), ("g/a$", "a\n")] {
        let r = run(&["-s"], "a\nb\nab\n", &format!("{command}\nQ\n"));
        assert_eq!((r.stdout.as_str(), r.status), (printed, 0), "{command}");
    }
}

#[test]
fn addresses_are_read_from_left_to_right_and_the_last_ones_count() {
    // POSIX: an address that is not used may be out of range.
    for (addresses, printed) in [
        ("1,2,3", "2 3"),
        ("4,1,2", "1 2"),
        ("9,1,2", "1 2"),
        ("1-5,1,2", "1 2"),
        ("1,2,", "2"),
        ("1,,", "1"),
        (",,", "5"),
        (",;", "5"),
        (";;", "5"),
        (";,", "5"),
        ("2;", "2"),
        ("2;4", "2 3 4"),
        ("2;+1", "2 3"),
        ("2;+1;+1", "3 4"),
        ("2;3,+2", "3 4"),
        ("/2/;/[13]/", "2 3"),
        ("4;?2?,3", "2 3"),
    ] {
        let r = run(&["-s"], "1\n2\n3\n4\n5\n", &format!("{addresses}p\nQ\n"));
        assert_eq!(
            r.stdout.trim_end().replace('\n', " "),
            printed,
            "{addresses}"
        );
        assert_eq!(r.status, 0, "{addresses}");
    }
    for addresses in ["1,2,9", "3;2", "1;9", "9;+1", "1,3,2"] {
        let r = run(&["-s"], "1\n2\n3\n4\n5\n", &format!("{addresses}p\nQ\n"));
        assert_eq!(r.stdout, "? invalid address\n", "{addresses}");
    }
}

#[test]
fn a_semicolon_moves_the_current_line() {
    // Seventh Edition ed gives the same.
    for script in ["1;3=\n.=\n", "1;9p\n.=\n"] {
        let r = run(&["-s"], "1\n2\n3\n", &format!("{script}Q\n"));
        assert_eq!(r.stdout.lines().last(), Some("1"), "{script}");
    }
    let r = run(&["-s"], "1\n2\n3\n", "1;+1d\n,p\nu\n,p\nQ\n");
    assert_eq!(r.stdout, "3\n1\n2\n3\n");
}

#[test]
fn a_print_suffix_prints_the_current_line_after_the_command() {
    for (command, printed) in [
        ("2dp", "c\n"),
        ("1,3jn", "1\tabc\n"),
        ("2m0p", "b\n"),
        ("2t0n", "1\tb\n"),
        ("2ap\nx\n.", "x\n"),
        ("2ip\n.", "b\n"),
        ("2cn\nx\ny\n.", "3\ty\n"),
        ("2=p", "2\nd\n"),
        ("1d\nup", "d\n"),
        ("1s/a/\\\\/l", "\\\\$\n"),
        ("1s/a/x/pn", "1\tx\n"),
        ("1s/a/x/pgn", "1\tx\n"),
        ("2pp", "b\n"),
        ("2nn", "2\tb\n"),
        ("2pn", "2\tb\n"),
        ("2nl", "2\tb$\n"),
        ("g/[ab]/dp", "b\nc\n"),
        ("g/a/ap\\\nx", "x\n"),
        ("g/[ab]/m0n", "1\ta\n1\tb\n"),
    ] {
        let r = run(&["-s"], "a\nb\nc\nd\n", &format!("{command}\nQ\n"));
        assert_eq!((r.stdout.as_str(), r.status), (printed, 0), "{command}");
    }
}

#[test]
fn a_suffix_that_cannot_be_used_is_an_error() {
    for (command, error, file) in [
        ("2m0x", "unknown suffix: x", "a\nb\n"),
        ("2t0px", "unknown suffix: px", "a\nb\n"),
        ("2dx", "unknown command: dx", "a\nb\n"),
        ("2dpp", "unknown command: dpp", "a\nb\n"),
        ("2t0pp", "unknown suffix: pp", "a\nb\n"),
        ("wp", "unknown command: wp", "a\nb\n"),
        ("g/a/up", "cannot use u inside g or v", "a\nb\n"),
        // The lines go, and then there is no line to print.
        ("1,2dp", "invalid address", ""),
    ] {
        let r = run(&["-s"], "a\nb\n", &format!("{command}\nw\nq\n"));
        assert_eq!(r.stdout, format!("? {error}\n"), "{command}");
        assert_eq!((r.file.as_str(), r.status), (file, 1), "{command}");
    }
}

#[test]
fn a_command_that_takes_no_address_refuses_one() {
    for (command, name) in [
        ("q", "q"),
        ("quit", "quit"),
        ("Q", "Q"),
        ("e f.txt", "e"),
        ("edit f.txt", "edit"),
        ("E f.txt", "E"),
        ("h", "h"),
        ("hp", "h"),
        ("H", "H"),
        ("help", "help"),
        ("u", "u"),
        ("undo", "undo"),
        ("!echo x", "!"),
    ] {
        for address in ["2", "1,2", ","] {
            let script = format!("1d\n{address}{command}\n,p\nQ\n");
            let r = run(&["-s"], "a\nb\nc\n", &script);
            let expected = format!("? {name} takes no address\nb\nc\n");
            assert_eq!((r.stdout, r.status), (expected, 1), "{address}{command}");
        }
    }
}

#[test]
fn e_on_a_modified_buffer_warns_once_and_then_discards_the_changes() {
    let r = run(&["-s"], "a\nb\n", "1d\ne\n,p\nQ\n");
    assert_eq!(r.stdout, "? warning: buffer modified\nb\n");
    let r = run(&["-s"], "a\nb\n", "1d\ne\ne\n,p\nq\n");
    assert_eq!(r.stdout, "? warning: buffer modified\na\nb\n");
    // Another command in between brings the warning back.
    let r = run(&["-s"], "a\nb\n", "1d\ne\n1p\ne\n,p\nQ\n");
    let warning = "? warning: buffer modified\n";
    assert_eq!(r.stdout, format!("{warning}b\n{warning}b\n"));
}

#[test]
fn a_write_that_fails_leaves_the_buffer_unsaved() {
    let r = run(&["-s"], "a\nb\n", "1d\nw no/such/dir\nq\n,p\nw\nq\n");
    let lines: Vec<&str> = r.stdout.lines().collect();
    assert!(
        lines[0].starts_with("? cannot write no/such/dir"),
        "{}",
        r.stdout
    );
    assert_eq!(lines[1..], ["? warning: buffer modified", "b"]);
    assert_eq!((r.file.as_str(), r.status), ("b\n", 1));
}

#[test]
fn enter_prints_the_next_line_and_stops_at_the_last() {
    let r = run(&["-s"], "a\nb\nc\n", "1\n\n\n\n.=\nq\n");
    assert_eq!(r.stdout, "a\nb\nc\n? invalid address\n3\n");
    let r = run(&["-s"], "", "\nq\n");
    assert_eq!(r.stdout, "? invalid address\n");
}

#[test]
fn end_of_input_ends_the_text() {
    let warning = "? warning: buffer modified\n";
    for (script, line) in [("1ap\nx\n", "x\n"), ("2,3cp\n", "d\n"), ("2ip\n", "b\n")] {
        let r = run(&["-s"], "a\nb\nc\nd\n", script);
        let warning = if script == "2ip\n" { "" } else { warning };
        assert_eq!(r.stdout, format!("{line}{warning}"), "{script}");
    }
}

#[test]
fn the_long_names_of_p_n_and_l_print() {
    let r = run(&["-s"], "a\nb\n", ",print\n2number\n2list\nq\n");
    assert_eq!(r.stdout, "a\nb\n2\tb\nb$\n");
}

#[test]
fn m_and_t_refuse_a_range_as_the_destination() {
    for command in ["1m2,3", "1t2,3"] {
        let r = run(&["-s"], "a\nb\nc\n", &format!("{command}\n,p\nq\n"));
        assert_eq!(
            r.stdout, "? destination must be a single address\na\nb\nc\n",
            "{command}"
        );
    }
}

#[test]
fn a_file_that_does_not_exist_is_created_by_w() {
    let dir = temp_dir();
    let out = ved_in(&dir, &["new.txt"], "a\nhello\n.\nw\nq\n");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.starts_with("new.txt: new file\n"), "{stdout}");
    assert_eq!(out.status.code(), Some(0));
    let file = std::fs::read_to_string(dir.join("new.txt")).unwrap();
    assert_eq!(file, "hello\n");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_file_that_cannot_be_read_as_utf_8_is_not_overwritten() {
    let dir = temp_dir();
    for (content, encoding) in [
        (&b"\xff\xfeh\0i\0"[..], "UTF-16LE"),
        (b"\xfe\xff\0h\0i", "UTF-16BE"),
        (b"caf\xe9\n", ""),
    ] {
        std::fs::write(dir.join("f.txt"), content).unwrap();
        let out = ved_in(&dir, &["-s", "f.txt"], "a\nx\n.\nw\nQ\n");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(stdout.starts_with("? cannot open f.txt"), "{stdout}");
        assert!(stdout.ends_with("? no current filename\n"), "{stdout}");
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.contains(encoding), "{stderr}");
        assert_eq!(out.status.code(), Some(1));
        assert_eq!(std::fs::read(dir.join("f.txt")).unwrap(), content);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_command_line_options_exit_as_documented() {
    let dir = temp_dir();
    let version = format!("ved {}\n", env!("CARGO_PKG_VERSION"));
    for (option, start) in [
        ("--version", version.as_str()),
        ("-V", version.as_str()),
        ("--help", "ved - the verbose ed\n"),
        ("-h", "ved - the verbose ed\n"),
    ] {
        let out = ved_in(&dir, &[option], "");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(stdout.starts_with(start), "{option}: {stdout}");
        assert_eq!(out.status.code(), Some(0), "{option}");
    }
    let out = ved_in(&dir, &["--no-such-option"], "");
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("--no-such-option"), "{stderr}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[test]
fn shell_output_that_is_not_utf_8_leaves_the_buffer_alone() {
    for command in ["r", "e"] {
        let script = format!("{command} !printf '\\377'\n,p\nq\n");
        let r = run(&["-s"], "a\n", &script);
        let error = "? the command's output is not UTF-8\n";
        assert_eq!(r.stdout, format!("{error}a\n"), "{command}");
        assert_eq!(r.status, 1, "{command}");
    }
}

#[cfg(unix)]
#[test]
fn a_shell_command_stopped_by_a_signal_is_reported() {
    let r = run(&[], "a\n", "!kill -9 $$\nq\n");
    assert_eq!(r.stdout, "2\nstopped by a signal\n!\n");
    assert_eq!(r.status, 0);
}

#[test]
fn a_failing_shell_command_is_reported_under_s_too() {
    // On stderr, so that the output is still only what the script asks for.
    for command in ["!exit 3", "r !exit 3", "w !exit 3", "e !exit 3"] {
        let dir = temp_dir();
        let out = ved_in(&dir, &["-s"], &format!("{command}\nq\n"));
        assert_eq!(String::from_utf8(out.stdout).unwrap(), "", "{command}");
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert_eq!(stderr, "exit status 3\n", "{command}");
        assert_eq!(out.status.code(), Some(0), "{command}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn a_global_prints_as_it_goes() {
    let r = run(&["-s"], "a\nb\nc\n", "g/[ab]/p\\\nw !echo x\nq\n");
    let stdout = r.stdout.replace('\r', "");
    assert_eq!(stdout, "a\nx\nb\nx\n");
}

#[test]
fn a_print_suffix_with_no_line_to_print_ends_the_global() {
    let r = run(&["-s"], "a\n", "g/a/dp\\\n0a\\\nx\n,p\nQ\n");
    assert_eq!(r.stdout, "? invalid address\n? invalid address\n");
}

#[cfg(unix)]
#[test]
fn a_closed_output_does_not_stop_a_script() {
    let dir = temp_dir();
    std::fs::write(dir.join("f.txt"), "a\nb\n").unwrap();
    let script = "printf '1d\\n!echo %%\\nw\\nq\\n' | (sleep 0.2; \"$VED\" -s f.txt) | true";
    let status = Command::new("sh")
        .args(["-c", script])
        .env("VED", env!("CARGO_BIN_EXE_ved"))
        .current_dir(&dir)
        .status()
        .unwrap();
    assert!(status.success());
    let file = std::fs::read_to_string(dir.join("f.txt")).unwrap();
    assert_eq!(file, "b\n");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_backreference_works_on_a_long_line() {
    let line = format!("{}xyz{}xyz.\n", "abc ".repeat(500), "d e f ".repeat(400));
    let r = run(
        &["-s"],
        &line,
        "s/\\(xyz*\\).*\\1/X/\ns/\\(....*\\).*\\1/Y/\nw\nq\n",
    );
    assert_eq!((r.stdout.as_str(), r.status), ("", 0));
}

#[test]
fn a_shell_command_can_quote_its_program_and_its_arguments() {
    let program = if cfg!(windows) { "findstr" } else { "grep" };
    let script = format!("!\"{program}\" \"b\" \"f.txt\"\nq\n");
    let r = run(&["-s"], "a\nb\n", &script);
    assert_eq!(r.stdout.replace('\r', ""), "b\n");
}

#[test]
fn a_mark_stays_with_its_line() {
    let r = run(
        &["-s"],
        "one\ntwo\nthree\nfour\n",
        "2ka\n1i\nnew\n.\n'an\n1d\n'an\n'a+1n\n'a,$n\n'am$\n'an\n1m'a\n'an\nQ\n",
    );
    assert_eq!(
        r.stdout,
        "3\ttwo\n2\ttwo\n3\tthree\n2\ttwo\n3\tthree\n4\tfour\n4\ttwo\n3\ttwo\n"
    );
    assert_eq!(r.status, 0);
}

#[test]
fn k_marks_the_current_line_by_default_and_does_not_move_it() {
    let r = run(
        &["-s"],
        "one\ntwo\nthree\n",
        "1\nkap\n2,3kb\n.=\n'bn\n1kb\n'bn\nq\n",
    );
    assert_eq!(r.stdout, "one\none\n1\n3\tthree\n1\tone\n");
    assert_eq!(r.status, 0);
}

#[test]
fn a_mark_is_lost_with_its_line_and_undo_restores_it() {
    for change in ["2d", "2s/w/W/", "2c\nX\n.", "2,3j"] {
        let script = format!("2ka\n{change}\n'an\nu\n'an\nQ\n");
        let r = run(&["-s"], "one\ntwo\nthree\n", &script);
        assert_eq!(
            r.stdout.replace("tWo\n", ""),
            "? no line is marked a\n2\ttwo\n",
            "{change}"
        );
    }
}

#[test]
fn a_bad_mark_is_an_error() {
    let r = run(&["-s"], "one\n", "k\nkA\nkax\n0ka\n'\n'A\n'ap\n");
    assert_eq!(
        r.stdout,
        "? k needs a letter from a to z\n? k needs a letter from a to z\n\
         ? unknown suffix: x\n? invalid address\n\
         ? ' needs a mark, a letter from a to z\n? ' needs a mark, a letter from a to z\n\
         ? no line is marked a\n"
    );
}

#[test]
fn a_mark_does_not_survive_another_file() {
    let r = run(&["-s"], "one\n", "1ka\ne\n'ap\n");
    assert_eq!(r.stdout, "? no line is marked a\n");
}

#[test]
fn f_shows_and_changes_the_filename() {
    let r = run(
        &["-s"],
        "one\n",
        "f\nf new name.txt\nf\nw\nr\n,p\nf f.txt\n1d\nw\nq\n",
    );
    assert_eq!(
        r.stdout,
        "f.txt\nnew name.txt\nnew name.txt\none\none\nf.txt\n"
    );
    assert_eq!(r.status, 0);
    assert_eq!(r.file, "one\n");
}

#[test]
fn f_refuses_what_is_not_a_filename() {
    let r = run(&["-s"], "one\n", "1f\nfx\nf !ls\nf\n");
    assert_eq!(
        r.stdout,
        "? f takes no address\n? unknown command: fx\n\
         ? f needs a filename, not a shell command\nf.txt\n"
    );
}

#[test]
fn f_without_a_filename_is_an_error() {
    let dir = temp_dir();
    let out = ved_in(&dir, &["-s"], "f\nf a\n");
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(out.stdout, b"? no current filename\na\n");
}

#[test]
fn p_turns_the_prompt_on_and_off() {
    let r = run(&["-s"], "one\n", "p\nP\np\nPp\np\nQ\n");
    assert_eq!(r.stdout, "one\n*one\n*one\none\n");
    let r = run(&["-s", "-p", "> "], "one\n", "p\nP\np\nP\n1P\nQ\n");
    assert_eq!(r.stdout, "> one\n> one\n> ? P takes no address\n> ");
}

const O_LINES: &str = "one\ntwo\nthree\nfour\nfive\n";

#[test]
fn interactive_global_reads_a_command_for_each_line() {
    let r = run(
        &["-s"],
        O_LINES,
        "G/o/\ns/o/0/p\n\n&\n,p\nu\n,p\nV/o/\nd\n&\n,p\nQ\n",
    );
    assert_eq!(
        r.stdout,
        "one\n0ne\ntwo\nfour\nf0ur\n0ne\ntwo\nthree\nf0ur\nfive\n\
         one\ntwo\nthree\nfour\nfive\nthree\nfive\none\ntwo\nfour\n"
    );
    assert_eq!(r.status, 0);
}

#[test]
fn interactive_global_skips_a_line_that_is_gone_and_takes_a_suffix() {
    let r = run(&["-s"], O_LINES, "G/o/n\n2d\n.=\nG/zz/\n.=\nQ\n");
    assert_eq!(r.stdout, "1\tone\n3\tfour\n3\n3\n");
    assert_eq!(r.status, 0);
}

#[test]
fn an_error_ends_an_interactive_global() {
    for (command, error) in [
        ("a", "cannot use a inside G or V"),
        ("1insert", "cannot use insert inside G or V"),
        ("cp", "cannot use c inside G or V"),
        ("g/x/p", "cannot use g inside G or V"),
        ("1,2V/x/", "cannot use V inside G or V"),
        ("&", "no previous command"),
        ("9p", "invalid address"),
        ("u", "nothing to undo"),
    ] {
        let r = run(&["-s"], O_LINES, &format!("G/o/\n{command}\n.=\nQ\n"));
        assert_eq!(r.stdout, format!("one\n? {error}\n1\n"), "{command}");
        assert_eq!(r.status, 1, "{command}");
    }
}

#[test]
fn a_substitute_that_matches_nothing_does_not_end_an_interactive_global() {
    let r = run(&["-s"], O_LINES, "1,2G/o/\ns/zz/y/\n.=\nQ\n");
    assert_eq!(r.stdout, "one\ntwo\n2\n");
    assert_eq!(r.status, 0);
}

#[test]
fn an_interactive_global_can_be_left() {
    let r = run(&["-s"], O_LINES, "G/o/\nq\n");
    assert_eq!((r.stdout.as_str(), r.status), ("one\n", 0));
    let r = run(&["-s"], O_LINES, "G/o/\nd\nq\nq\n");
    assert_eq!(
        (r.stdout.as_str(), r.status),
        ("one\ntwo\n? warning: buffer modified\n", 1)
    );
    let r = run(&["-s"], O_LINES, "G/o/\n");
    assert_eq!(
        (r.stdout.as_str(), r.status),
        ("one\n? unexpected end of input\n", 1)
    );
}

#[test]
fn an_interactive_global_shows_no_prompt_and_cannot_nest() {
    let r = run(&["-s", "-p", "*"], O_LINES, "4,5G/o/\n\ng/o/G/x/\nQ\n");
    assert_eq!(r.stdout, "*four\n*? cannot use G inside g or v\n*");
}

/// Send ved a hangup once it has carried out `script`, with its input still
/// open.
#[cfg(unix)]
fn hang_up(dir: &Path, script: &str) -> Output {
    use std::io::Read;
    let mut child = Command::new(env!("CARGO_BIN_EXE_ved"))
        .args(["f.txt"])
        .current_dir(dir)
        .env("HOME", dir.join("home"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input
        .write_all(format!("{script}!echo ready\n").as_bytes())
        .unwrap();
    let mut said = String::new();
    let mut output = child.stdout.take().unwrap();
    while !said.contains("ready\n!") {
        let mut byte = [0];
        assert_eq!(output.read(&mut byte).unwrap(), 1, "ved ended: {said}");
        said.push(byte[0] as char);
    }
    Command::new("kill")
        .args(["-HUP", &child.id().to_string()])
        .status()
        .unwrap();
    let ended = child.wait_with_output().unwrap();
    drop(input);
    ended
}

#[cfg(unix)]
#[test]
fn a_hangup_saves_unsaved_changes_beside_the_file() {
    let dir = temp_dir();
    std::fs::write(dir.join("f.txt"), "one\n").unwrap();
    let ended = hang_up(&dir, "a\ntwo\n.\n");
    assert_eq!(ended.status.code(), Some(0));
    let kept = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
    assert_eq!(kept("ed.hup"), "one\ntwo\n");
    assert_eq!(kept("f.txt"), "one\n");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[test]
fn a_hangup_saves_to_the_home_directory_where_the_current_one_cannot_be_written() {
    let dir = temp_dir();
    std::fs::write(dir.join("f.txt"), "one\n").unwrap();
    // A directory of the name stands in for one that cannot be written, which
    // root always can.
    std::fs::create_dir(dir.join("ed.hup")).unwrap();
    std::fs::create_dir(dir.join("home")).unwrap();
    hang_up(&dir, "a\ntwo\n.\n");
    let kept = std::fs::read_to_string(dir.join("home/ed.hup")).unwrap();
    assert_eq!(kept, "one\ntwo\n");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[test]
fn a_hangup_with_nothing_unsaved_writes_nothing() {
    let dir = temp_dir();
    std::fs::write(dir.join("f.txt"), "one\n").unwrap();
    hang_up(&dir, "1p\n");
    assert!(!dir.join("ed.hup").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}
