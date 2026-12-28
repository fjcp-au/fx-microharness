//! The sibling executables.
//!
//! The harness spawns `fx-microtoolbox`, `fx-microproxy` and the cores from its own
//! install directory --- the absolute path of the running binary, symlinks
//! followed --- never from PATH or the cwd: the microspace is model-writable,
//! and nothing spawned may resolve *code* implicitly there.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStderr, Command};
use std::time::{Duration, Instant};

use crate::config::toolbox::executable;

/// a long-lived child (the core, the toolbox) in a process group of its own:
/// the terminal's ^C goes to its foreground group, and must reach only the
/// agent, which turns it into an `interrupt` --- never kill the children
pub fn own_process_group(cmd: &mut Command) -> &mut Command {
    cmd.process_group(0)
}

/// a long-lived child's stderr, relayed to this process's own stderr line by
/// line. A child that inherited the harness's stderr would hold a copy of the
/// pipe the supervisor reads, and outlive a harness that was killed; with its
/// own pipe, only this thread holds it. The thread ends at the child's EOF and
/// is never joined.
pub fn relay_stderr(stderr: ChildStderr, name: &str) {
    let _ = spawn_relay(stderr, std::io::stderr(), name);
}

/// `relay_stderr`'s thread, for any reader and writer: the handle, to join it
fn spawn_relay(from: impl std::io::Read + Send + 'static, to: impl Write + Send + 'static, name: &str) -> Option<std::thread::JoinHandle<()>> {
    std::thread::Builder::new().name(format!("fx-stderr-{name}")).spawn(move || relay_lines(from, to)).ok()
}

/// copy `from` to `to` line by line until EOF (a write that fails is dropped); the bytes go as
/// they are, so a line that is not UTF-8 neither ends the relay nor changes
fn relay_lines(from: impl std::io::Read, mut to: impl Write) {
    read_lines_raw(BufReader::new(from), |line| {
        let _ = to.write_all(line);
        if !line.ends_with(b"\n") {
            let _ = to.write_all(b"\n");
        }
    });
}

/// read `from` to its end, handing each line's bytes (with its newline, if it has one) to `each`.
/// It ends only at EOF or a read error, never at bytes that are not UTF-8: a reader that stops
/// early drops the pipe's read end, and the child's next write to it fails with EPIPE
pub fn read_lines_raw(mut from: impl BufRead, mut each: impl FnMut(&[u8])) {
    let mut line = Vec::new();
    loop {
        line.clear();
        match from.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => each(&line),
        }
    }
}

/// kill a child that leads its own group (`own_process_group`) and the group
/// with it: a runner or grandchild the child started goes too. Only for a
/// child not yet waited for, so the pid is still its group's id.
pub fn kill_group(child: &mut Child) {
    // SAFETY: killpg signals a process group by id; no memory is shared
    unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
    let _ = child.kill();
}

/// how a child `reap_together` waited for ended, for the stop's log line
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ended {
    pub pid: u32,
    /// its exit status: None when even the wait after the kill failed
    pub status: Option<std::process::ExitStatus>,
    /// it outlived the grace, so its group was killed
    pub killed: bool,
}

impl std::fmt::Display for Ended {
    /// `exit status: 1`, or `killed after the wait (signal: 9 (SIGKILL))`
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (self.killed, self.status) {
            (false, Some(status)) => write!(f, "{status}"),
            (true, Some(status)) => write!(f, "killed after the wait ({status})"),
            (_, None) => write!(f, "killed after the wait (its end not seen)"),
        }
    }
}

/// wait for children that were already told to stop (their stdin closed) up
/// to one shared `grace`, then kill the groups of those left and wait for
/// them: the stops run together, not one after another. How each ended, in
/// the order given
pub fn reap_together(children: Vec<Child>, grace: Duration) -> Vec<Ended> {
    let deadline = Instant::now() + grace;
    let mut ended: Vec<Option<Ended>> = vec![None; children.len()];
    let mut left: Vec<(usize, Child)> = children.into_iter().enumerate().collect();
    while !left.is_empty() && Instant::now() < deadline {
        left.retain_mut(|(i, c)| match c.try_wait() {
            Ok(Some(status)) => {
                ended[*i] = Some(Ended { pid: c.id(), status: Some(status), killed: false });
                false
            }
            _ => true,
        });
        if !left.is_empty() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    for (i, mut child) in left {
        kill_group(&mut child);
        ended[i] = Some(Ended { pid: child.id(), status: child.wait().ok(), killed: true });
    }
    ended.into_iter().flatten().collect()
}

/// the absolute path of a sibling binary, if it is installed beside this one
pub fn sibling(name: &str) -> Option<PathBuf> {
    let me = std::env::current_exe().ok()?;
    let me = std::fs::canonicalize(&me).unwrap_or(me);
    let candidate = me.parent()?.join(name);
    (candidate.is_file() && executable(&candidate)).then_some(candidate)
}

/// the process group and sibling discovery (startup's checks)
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_process_group_leaves_the_terminals_group() {
        let mut child = own_process_group(&mut Command::new("/bin/sleep")).arg("5").spawn().unwrap();
        let pid = child.id() as libc::pid_t;
        // SAFETY: getpgid reads another process's group; no memory is shared
        let (theirs, ours) = unsafe { (libc::getpgid(pid), libc::getpgid(0)) };
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(theirs, pid, "the child leads its own group");
        assert_ne!(theirs, ours, "the child is not in the parent's group");
    }

    fn sh(script: &str) -> Child {
        use std::process::Stdio;
        own_process_group(&mut Command::new("/bin/sh")).args(["-c", script])
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
            .spawn().unwrap()
    }

    fn alive(pid: libc::pid_t) -> bool {
        // SAFETY: signal 0 only checks the process exists
        unsafe { libc::kill(pid, 0) == 0 }
    }

    #[test]
    fn kill_group_takes_the_grandchildren_too() {
        use std::process::Stdio;
        let mut child = own_process_group(&mut Command::new("/bin/sh")).args(["-c", "sleep 30 & echo $!; wait"])
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())
            .spawn().unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let grandchild: libc::pid_t = line.trim().parse().unwrap();
        assert!(alive(grandchild));
        kill_group(&mut child);
        let _ = child.wait();
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive(grandchild) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!alive(grandchild), "the grandchild in the group is gone");
    }

    #[test]
    fn reap_together_waits_once_for_all_and_kills_the_stubborn() {
        let started = Instant::now();
        reap_together(vec![sh("trap '' TERM; sleep 30"), sh("sleep 30"), sh("exit 0")], Duration::from_millis(300));
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(300), "waited the grace: {took:?}");
        assert!(took < Duration::from_secs(3), "one deadline for all, not one each: {took:?}");
    }

    #[test]
    fn reap_together_says_how_each_ended_in_the_order_given() {
        let ended = reap_together(vec![sh("trap '' TERM; sleep 30"), sh("exit 0"), sh("exit 3")], Duration::from_millis(300));
        let codes: Vec<(Option<i32>, bool)> = ended.iter().map(|e| (e.status.and_then(|s| s.code()), e.killed)).collect();
        assert_eq!(codes, [(None, true), (Some(0), false), (Some(3), false)]);
        assert_eq!(ended[1].to_string(), "exit status: 0");
        assert_eq!(ended[2].to_string(), "exit status: 3");
        assert!(ended[0].to_string().starts_with("killed after the wait (signal: 9"), "{}", ended[0]);
    }

    #[test]
    fn reap_together_returns_at_once_when_all_are_gone() {
        let started = Instant::now();
        reap_together(vec![sh("exit 0"), sh("exit 1")], Duration::from_secs(10));
        reap_together(Vec::new(), Duration::from_secs(10));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn relay_lines_copies_every_line_and_ends_at_eof() {
        let mut out = Vec::new();
        relay_lines(&b"one\ntwo\nthree"[..], &mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "one\ntwo\nthree\n");
    }

    #[test]
    fn relay_lines_goes_on_past_a_line_that_is_not_utf_8() {
        let mut out = Vec::new();
        relay_lines(&b"one\n\xff\xfe\nthree\n"[..], &mut out);
        assert_eq!(out, b"one\n\xff\xfe\nthree\n");
        let mut out = Vec::new();
        relay_lines(&b"\xff"[..], &mut out);
        assert_eq!(out, b"\xff\n", "the last line, without a newline, gets one");
    }

    #[test]
    fn read_lines_raw_hands_over_each_line_with_its_newline() {
        let mut seen: Vec<Vec<u8>> = Vec::new();
        read_lines_raw(&b"a\n\xffb\nc"[..], |l| seen.push(l.to_vec()));
        assert_eq!(seen, [b"a\n".to_vec(), b"\xffb\n".to_vec(), b"c".to_vec()]);
    }

    #[test]
    fn relay_stderr_reads_a_child_s_pipe_to_its_end() {
        use std::process::Stdio;
        let mut child = Command::new("/bin/sh").args(["-c", "echo relayed >&2"])
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped())
            .spawn().unwrap();
        let out = SharedBuf::default();
        let relay = spawn_relay(child.stderr.take().unwrap(), out.clone(), "test").expect("the thread starts");
        assert!(child.wait().unwrap().success());
        relay.join().expect("the relay thread ends at the child's EOF");
        assert_eq!(out.text(), "relayed\n");
    }

    /// a writer the test can read back after the relay thread has it
    #[derive(Clone, Default)]
    struct SharedBuf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl SharedBuf {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
    }

    #[test]
    fn sibling_is_none_when_not_installed() {
        assert_eq!(sibling("no-such-sibling-binary"), None);
        assert_eq!(sibling(""), None); // the install dir itself is not an executable file
    }
}
