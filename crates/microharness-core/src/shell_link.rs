//! The shell link: the socket pair fx-macroharness opens for an agent's shells (fx-microprotocol's
//! `docs/agent-shells.md`). MICA holds its end and hands a copy to its toolbox, which starts and holds the shells.
//!
//! - **Taken at the start:** the end comes inherited, named in `MICA_SHELLS_FD`; `take_env` reads and clears the
//!   variable before anything is spawned, and marks the fd close-on-exec, so no child but the toolbox gets it.
//! - **Only for a toolbox that takes it:** an older toolbox would leave the fd open in every runner it spawns, which
//!   could then read the link and write frames up it. So the fd goes on only when `fx-microtoolbox --features` names
//!   `agent-shells`; otherwise it is closed, and the `hello` doesn't offer the feature.
//! - **Carried across a restart:** `restart::reexec` passes it on, named again (`carry`).

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::OnceLock;

use microprotocol::shell_link::SHELLS_FD_ENV;

/// the toolbox's `--features` name for a toolbox that takes the link and holds the shells
pub const TOOLBOX_FEATURE: &str = "agent-shells";

/// the link's fd, -1 when there is none (none given, or closed for a toolbox that can't take it)
static FD: AtomicI32 = AtomicI32::new(-1);

/// whether the toolbox takes the link: asked once, the first time it matters
static USABLE: OnceLock<bool> = OnceLock::new();

/// read and clear `MICA_SHELLS_FD`, and hold the fd it names when that is open: before anything is spawned
pub fn take_env() {
    let Some(value) = std::env::var_os(SHELLS_FD_ENV) else { return };
    std::env::remove_var(SHELLS_FD_ENV);
    if let Some(fd) = value.to_str().and_then(parse_fd).filter(|fd| close_on_exec(*fd)) {
        FD.store(fd, Ordering::SeqCst);
    }
}

/// the fd a `MICA_SHELLS_FD` value names: a number above stderr's
fn parse_fd(text: &str) -> Option<i32> {
    text.trim().parse::<i32>().ok().filter(|fd| *fd > 2)
}

/// mark `fd` close-on-exec; false when it isn't open. Also after a failed re-exec, which cleared the mark
pub(crate) fn close_on_exec(fd: i32) -> bool {
    // SAFETY: fcntl reads and sets an fd's flags, and refuses one that isn't open (EBADF)
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    flags >= 0 && unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } >= 0
}

/// the link's fd while it is held
pub fn held() -> Option<i32> {
    Some(FD.load(Ordering::SeqCst)).filter(|fd| *fd >= 0)
}

/// whether the toolbox gets the link: one is held and the toolbox says it takes it. Asked once; a toolbox that
/// can't take it has the link closed here, for good
pub fn usable() -> bool {
    *USABLE.get_or_init(|| decide(held(), crate::tools::toolbox_features))
}

/// the link's fd for the toolbox, when it takes it
pub fn fd() -> Option<i32> {
    held().filter(|_| usable())
}

/// whether a held link goes to the toolbox, whose features `features` asks (only when one is held); a link that
/// doesn't is closed
fn decide(held: Option<i32>, features: impl FnOnce() -> Result<Vec<String>, String>) -> bool {
    let Some(fd) = held else { return false };
    if takes(&features().unwrap_or_default()) {
        return true;
    }
    if FD.compare_exchange(fd, -1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
        // SAFETY: the fd is this process's own end of the link, held nowhere else in it
        unsafe { libc::close(fd) };
    }
    false
}

/// whether a toolbox reporting `features` takes the link
fn takes(features: &[String]) -> bool {
    features.iter().any(|f| f == TOOLBOX_FEATURE)
}

/// the variable a child must get to inherit the link (the fd and its name), when one is held; the caller clears
/// close-on-exec on it in the child (`keep_across_exec`)
pub fn carry() -> Option<(&'static str, String)> {
    held().map(|fd| (SHELLS_FD_ENV, fd.to_string()))
}

/// in a child between fork and exec: clear close-on-exec on `fd`, so the program it runs inherits it
pub fn keep_across_exec(fd: i32) -> std::io::Result<()> {
    // SAFETY: fcntl is async-signal-safe, so fit to run between fork and exec
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pipe() -> (i32, i32) {
        let mut fds = [0; 2];
        // SAFETY: a two-int array for pipe(2) to fill
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        (fds[0], fds[1])
    }

    fn flags(fd: i32) -> i32 {
        // SAFETY: reads an fd's flags
        unsafe { libc::fcntl(fd, libc::F_GETFD) }
    }

    #[test]
    fn only_a_number_above_stderr_names_the_link() {
        assert_eq!(parse_fd("7"), Some(7));
        assert_eq!(parse_fd(" 12\n"), Some(12));
        for refused in ["", "x", "-1", "0", "1", "2", "3.5"] {
            assert_eq!(parse_fd(refused), None, "{refused:?}");
        }
    }

    #[test]
    fn a_held_link_is_close_on_exec_and_a_closed_fd_is_refused() {
        let (read, write) = pipe();
        assert!(close_on_exec(read));
        assert_ne!(flags(read) & libc::FD_CLOEXEC, 0);
        keep_across_exec(read).unwrap();
        assert_eq!(flags(read) & libc::FD_CLOEXEC, 0);
        // SAFETY: the test's own fds
        unsafe {
            libc::close(read);
            libc::close(write);
        }
        assert!(!close_on_exec(read));
        assert!(keep_across_exec(read).is_err());
    }

    #[test]
    fn the_link_goes_only_to_a_toolbox_that_names_agent_shells() {
        assert!(takes(&["declared-links".into(), "agent-shells".into()]));
        assert!(!takes(&["declared-links".into()]));
        assert!(!takes(&[]));
        // nothing held: the toolbox isn't even asked
        assert!(!decide(None, || panic!("asked with no link held")));
    }

    #[test]
    fn a_toolbox_that_cant_take_the_link_gets_none_and_it_is_closed() {
        let (read, write) = pipe();
        // a held fd this test's alone: the process-wide one is never set in the tests
        assert!(decide(Some(read), || Ok(vec!["agent-shells".into()])));
        assert!(flags(read) >= 0, "a link the toolbox takes stays open");
        assert!(!decide(Some(read), || Err("an old toolbox".into())));
        // not the process's held fd, so left open here: the test closes it
        assert!(flags(read) >= 0);
        // SAFETY: the test's own fds
        unsafe {
            libc::close(read);
            libc::close(write);
        }
    }
}
