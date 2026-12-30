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
