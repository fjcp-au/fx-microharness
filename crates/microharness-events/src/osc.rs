//! OSC escape-sequence writers for the core's own fast exits: the `--set-title`
//! tab title. A config-free leaf: the fast exit must work before --- and
//! without --- config, from any directory. (The terminal UI has its own copy,
//! richer by the notification and console-tty hooks.)

use std::io::{IsTerminal, Write};

/// the tab title set to literal text --- the whole job of `--set-title`
pub fn set_title_text(title: &str) {
    if terminal() {
        write_osc(&format!("2;{title}"));
    }
}

/// stdout is a terminal (in unit tests, an open OSC sink stands in for one)
pub fn terminal() -> bool {
    #[cfg(any(test, feature = "test-support"))]
    if test_sink::active() {
        return true;
    }
    std::io::stdout().is_terminal()
}

fn write_osc(payload: &str) {
    let sequence = format!("\x1b]{}\x07", clean(payload));
    #[cfg(any(test, feature = "test-support"))]
    if test_sink::write(&sequence) {
        return;
    }
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(sequence.as_bytes());
    let _ = stdout.flush();
}

/// unit tests stand a buffer in for the terminal: while a sink is open on
/// this thread, OSC writes land in it.
#[cfg(any(test, feature = "test-support"))]
pub mod test_sink {
    use std::cell::RefCell;

    thread_local! {
        static SINK: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    pub fn active() -> bool {
        SINK.with(|s| s.borrow().is_some())
    }

    pub fn write(text: &str) -> bool {
        SINK.with(|s| s.borrow_mut().as_mut().map(|b| b.push_str(text)).is_some())
    }

    /// run `f` with a sink open; what it wrote
    pub fn collect(f: impl FnOnce()) -> String {
        SINK.with(|s| *s.borrow_mut() = Some(String::new()));
        f();
        SINK.with(|s| s.borrow_mut().take().unwrap_or_default())
    }
}

/// collapse control characters: a stray BEL or ESC would end the sequence
/// early and spill the rest onto the screen.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_run = false;
    for c in text.chars() {
        if (c as u32) < 0x20 || c as u32 == 0x7f {
            if !in_run {
                out.push(' ');
                in_run = true;
            }
        } else {
            out.push(c);
            in_run = false;
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use std::io::IsTerminal;

    #[test]
    fn test_set_title_text_writes_osc_2_with_the_literal_text() {
        let got = super::test_sink::collect(|| super::set_title_text("deploy watch ⌚"));
        assert_eq!(got, "\x1b]2;deploy watch ⌚\x07");
    }

    #[test]
    fn test_clean_strips_and_flattens_control_characters() {
        assert_eq!(super::clean("  a\x07b\x1fc "), "a b c");
        assert_eq!(super::clean("a\x7f\x7fb"), "a b"); // DEL is a control character too, one run one space
    }

    #[test]
    fn test_terminal_is_stdout() {
        assert_eq!(super::terminal(), std::io::stdout().is_terminal());
        assert!(super::test_sink::collect(|| assert!(super::terminal())).is_empty()); // a sink stands in for a tty
    }

    #[test]
    fn test_osc_is_silent_when_stdout_is_not_a_tty() {
        // no sink: the test harness's stdout is not a terminal (or is captured)
        if std::io::stdout().is_terminal() {
            return;
        }
        assert!(!super::terminal());
        super::set_title_text("piped"); // writes nothing (and must not panic)
    }
}
