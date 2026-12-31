// The two signals ved catches: an interrupt, which goes back to command mode,
// and a hangup, which saves the buffer to `ed.hup`.
//
// The standard library cannot catch a signal, so this calls the C library that
// std already links. The handlers only set a flag. The one place ved waits is
// its read of a line, which a caught signal ends, and that is where the flags
// are looked at.
//
// Author: David M. Anderson
// Built with AI assistance (Claude, Anthropic)

use std::io::{self, BufRead, ErrorKind};

/// What reading a line came to.
pub enum Input {
    Line,
    End,
    Interrupted,
    HungUp,
}

/// Read a line onto `line`, as `read_line` does, but stop for a signal.
pub fn read_line(reader: &mut impl BufRead, line: &mut String) -> io::Result<Input> {
    let mut bytes = Vec::new();
    loop {
        if sys::hung_up() {
            return Ok(Input::HungUp);
        }
        if sys::take_interrupt() {
            return Ok(Input::Interrupted);
        }
        let available = match reader.fill_buf() {
            Ok(available) => available,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) if sys::terminal_gone() => return Ok(Input::HungUp),
            Err(e) => return Err(e),
        };
        let end = available.is_empty();
        let (used, done) = match available.iter().position(|&b| b == b'\n') {
            Some(at) => (at + 1, true),
            None => (available.len(), end),
        };
        bytes.extend_from_slice(&available[..used]);
        reader.consume(used);
        if !done {
            continue;
        }
        // A terminal that closes can end the input before its signal comes.
        if end && sys::terminal_gone() {
            return Ok(Input::HungUp);
        }
        if bytes.is_empty() {
            return Ok(Input::End);
        }
        let text = String::from_utf8(bytes).map_err(|_| {
            io::Error::new(ErrorKind::InvalidData, "stream did not contain valid UTF-8")
        })?;
        line.push_str(&text);
        return Ok(Input::Line);
    }
}

pub use sys::{catch, forget_interrupt};

#[cfg(unix)]
mod sys {
    use std::ffi::c_int;
    use std::io::{IsTerminal, stdin};
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

    // These numbers are the same on every Unix.
    const SIGHUP: c_int = 1;
    const SIGINT: c_int = 2;
    const SIG_IGN: usize = 1;

    static HUNG_UP: AtomicBool = AtomicBool::new(false);
    static INTERRUPTED: AtomicBool = AtomicBool::new(false);
    static AT_TERMINAL: AtomicBool = AtomicBool::new(false);

    unsafe extern "C" {
        fn signal(number: c_int, handler: usize) -> usize;
        fn siginterrupt(number: c_int, flag: c_int) -> c_int;
    }

    extern "C" fn on_signal(number: c_int) {
        if number == SIGHUP {
            HUNG_UP.store(true, Relaxed);
        } else {
            INTERRUPTED.store(true, Relaxed);
        }
    }

    /// Catch the signals from here on. An interrupt is caught only at a
    /// terminal, so that it still stops a script.
    pub fn catch() {
        handle(SIGHUP);
        if stdin().is_terminal() {
            AT_TERMINAL.store(true, Relaxed);
            handle(SIGINT);
        }
    }

    /// Have a signal end a read rather than let it go on, leaving a signal
    /// that ved was started to ignore, as `nohup` does, ignored.
    fn handle(number: c_int) {
        let handler = on_signal as extern "C" fn(c_int) as usize;
        // SAFETY: both functions take any signal number, and the handler only
        // stores to an atomic, which is safe inside a signal.
        unsafe {
            if signal(number, handler) == SIG_IGN {
                signal(number, SIG_IGN);
            } else {
                siginterrupt(number, 1);
            }
        }
    }

    pub fn hung_up() -> bool {
        HUNG_UP.load(Relaxed)
    }

    pub fn take_interrupt() -> bool {
        INTERRUPTED.swap(false, Relaxed)
    }

    /// Drop an interrupt that was meant for a shell command.
    pub fn forget_interrupt() {
        INTERRUPTED.store(false, Relaxed);
    }

    /// Whether ved was started at a terminal that is no longer there.
    pub fn terminal_gone() -> bool {
        HUNG_UP.load(Relaxed) || (AT_TERMINAL.load(Relaxed) && !stdin().is_terminal())
    }
}

#[cfg(not(unix))]
mod sys {
    pub fn catch() {}
    pub fn hung_up() -> bool {
        false
    }
    pub fn take_interrupt() -> bool {
        false
    }
    pub fn forget_interrupt() {}
    pub fn terminal_gone() -> bool {
        false
    }
}
