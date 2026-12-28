//! `mica.lock`: the advisory flock that keeps one session per conversation, and
//! the payload its holder leaves in it.
//!
//! Each session holds an exclusive non-blocking flock on `<convo>/mica.lock`
//! for its lifetime; the kernel releases it when the fd dies, so a crash leaves
//! no lock behind. What a crash does leave is the *payload* (`{"format":
//! "mica-conversation-lock","version":1,"pid":N,"started":"...","host":"..."}`), which
//! readers that never flock (FXMacroscope, macromail) take as "in use" while
//! that pid is alive. So a session empties the payload before letting go, and a
//! listing's probe clears a payload that names a dead pid or another program,
//! or another host (`host`, the machine's stable id: a pid means nothing on another machine).
//! `host` is only a hint for a clearer that has already won the flock: staleness is never a reason
//! to take the lock, and a record with no `host` (an older build's) counts as this host's.

use std::io::{Seek, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use microprotocol::packages::LockRecord;
use microprotocol_util::clock::LocalTime;
use microprotocol_util::pyfmt::dumps;
use serde_json::{json, Value};

/// inside a conversation dir: the advisory flock one live session holds
pub const LOCK_FILE: &str = "mica.lock";
/// the `format` key of the payload
pub const LOCK_FORMAT: &str = "mica-conversation-lock";
/// a contended flock is tried again this many times, this far apart, before the
/// conversation counts as held (a sweep's probe holds it for microseconds)
const LOCK_RETRIES: u32 = 3;
const LOCK_RETRY_PAUSE: std::time::Duration = std::time::Duration::from_millis(20);

/// the executables a MICA session runs as (proc_pidpath resolves links)
pub const MICA_PROGRAMS: [&str; 4] = ["fx-microharness", "mica", "fx-microagent", "microagent"];

/// extra program-name prefixes counted as MICA --- for a test binary that
/// holds locks itself (its name carries a hash)
static EXTRA_PREFIXES: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// count a program whose name starts with `prefix` as a MICA session; for tests
/// of a crate that holds conversation locks in its own test binary
pub fn accept_program_prefix(prefix: &'static str) {
    let mut extra = EXTRA_PREFIXES.lock().expect("prefixes");
    if !extra.contains(&prefix) {
        extra.push(prefix);
    }
}

pub fn is_mica_program(name: &str) -> bool {
    MICA_PROGRAMS.contains(&name)
        || cfg!(test) && name.starts_with("microharness_convos-")
        || EXTRA_PREFIXES.lock().expect("prefixes").iter().any(|p| name.starts_with(p))
}

/// when this process started its sessions, as display text with the offset in
/// force: "2026-11-09 23:01:05+11:00"
pub fn session_started() -> &'static str {
    static STARTED: OnceLock<String> = OnceLock::new();
    STARTED.get_or_init(|| LocalTime::now().iso_seconds().replacen('T', " ", 1))
}

/// this machine's stable id, what a lock record's `host` says: the platform UUID (macOS: `gethostuuid`, the
/// `IOPlatformUUID`; elsewhere `/etc/machine-id`), which no rename of the machine or change of network moves; its
/// host name if the UUID can't be had
pub fn machine_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| platform_uuid().unwrap_or_else(microprotocol_util::audit::host_name))
}

#[cfg(not(target_os = "macos"))]
fn platform_uuid() -> Option<String> {
    let id = std::fs::read_to_string("/etc/machine-id").ok()?;
    let id = id.trim();
    (!id.is_empty()).then(|| id.to_string())
}

#[cfg(target_os = "macos")]
fn platform_uuid() -> Option<String> {
    let mut id = [0u8; 16];
    let timeout = libc::timespec { tv_sec: 1, tv_nsec: 0 };
    // SAFETY: gethostuuid writes 16 bytes into the buffer it is given, and reads the timeout
    let rc = unsafe { libc::gethostuuid(id.as_mut_ptr(), &timeout) };
    (rc == 0 && id != [0u8; 16]).then(|| {
        let hex: String = id.iter().map(|b| format!("{b:02x}")).collect();
        format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
    })
}

/// this process's lock payload, one line
pub fn payload() -> String {
    let record = LockRecord::new(std::process::id(), json!(session_started()), Some(machine_id().to_string()));
    format!("{}\n", dumps(&serde_json::to_value(record).unwrap_or_default()))
}

/// the one-line identity of a conversation's lock holder, from its payload:
/// "pid 123, started 2026-11-09 23:01:05+11:00", or "holder unknown"
pub fn holder_summary(path: &Path) -> String {
    let Ok(content) = std::fs::read_to_string(path.join(LOCK_FILE)) else { return "holder unknown".into() };
    let content = content.trim();
    if content.is_empty() {
        return "holder unknown".into();
    }
    match serde_json::from_str::<Value>(content) {
        Ok(who) if who.get("format").and_then(Value::as_str) == Some(LOCK_FORMAT) => {
            format!("pid {}, started {}", microprotocol_util::pyfmt::py_str(&who["pid"]), microprotocol_util::pyfmt::py_str(&who["started"]))
        }
        _ => "holder unknown".into(), // the flock is what counts; the payload only names the holder
    }
}

/// a non-blocking exclusive flock on `file`: false when another fd holds it
pub fn try_flock(file: &std::fs::File) -> std::io::Result<bool> {
    // SAFETY: flock on an fd we own
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        return Ok(true);
    }
    let e = std::io::Error::last_os_error();
    if e.raw_os_error() == Some(libc::EWOULDBLOCK) {
        Ok(false)
    } else {
        Err(e)
    }
}

/// this process's hold on one conversation: the flock rides on the open file,
/// and goes when it is dropped
#[derive(Debug)]
pub struct Lock {
    file: std::fs::File,
}

/// the outcome of asking for a conversation's lock
#[derive(Debug)]
pub enum Acquired {
    Held(Lock),
    /// another live session holds it
    Busy,
}

impl Lock {
    /// take the exclusive flock on the conversation `path` (its folder must exist: a path a rename left behind is
    /// no place for a new agent folder), writing this process's payload into it. A short retry tells a sweep's
    /// momentary probe apart from a session that holds it for good.
    pub fn acquire(path: &Path) -> std::io::Result<Acquired> {
        if !path.is_dir() {
            return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
        }
        let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
            .open(path.join(LOCK_FILE))?;
        for attempt in 0..=LOCK_RETRIES {
            if try_flock(&file)? {
                let mut f = &file;
                let _ = f.set_len(0);
                let _ = f.seek(std::io::SeekFrom::Start(0));
                let _ = f.write_all(payload().as_bytes());
                return Ok(Acquired::Held(Self { file }));
            }
            if attempt < LOCK_RETRIES {
                std::thread::sleep(LOCK_RETRY_PAUSE);
            }
        }
        Ok(Acquired::Busy)
    }

    /// let go: empty the payload first (while still holding the flock, so it
    /// can never clobber another session's payload), then close
    pub fn release(self) {
        let _ = self.file.set_len(0);
    }
}

/// who a lock's payload names, and what that pid is now
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    pub pid: i32,
    pub started: String,
    /// the program running as that pid now; None when the pid is gone
    pub program: Option<String>,
    /// the machine the holder ran on (`machine_id`'s form); None in a record an older build wrote
    pub host: Option<String>,
}

impl Recorded {
    pub fn is_mica(&self) -> bool {
        self.program.as_deref().is_some_and(is_mica_program)
    }

    /// the record is another machine's
    pub fn foreign(&self) -> bool {
        self.host.as_deref().is_some_and(|h| h != machine_id())
    }

    /// the record can no longer be a live holder: another host's, or its pid is not a running MICA. Only a
    /// clearer that holds the flock may act on it
    pub fn stale(&self) -> bool {
        let record = LockRecord::new(u32::try_from(self.pid).unwrap_or(0), json!(self.started), self.host.clone());
        record.stale(machine_id(), |_| self.is_mica())
    }

    /// "pid 123 (fx-microharness), started …" / "pid 123 (gone), …"
    pub fn describe(&self) -> String {
        let now = match &self.program {
            _ if self.foreign() => "on another host".into(),
            Some(p) => p.clone(),
            None => "gone".into(),
        };
        format!("pid {} ({now}), started {}", self.pid, self.started)
    }
}

/// the file name of the program running as `pid`, or None if no process has it
pub fn program_of(pid: i32) -> Option<String> {
    if pid <= 0 {
        return None;
    }
    // SAFETY: signal 0 only checks the pid exists (EPERM: it does, not ours)
    let alive = unsafe { libc::kill(pid, 0) } == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    if !alive {
        return None;
    }
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: proc_pidpath writes at most buffersize bytes into our buffer
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return Some("unknown program".into());
    }
    let path = PathBuf::from(String::from_utf8_lossy(&buf[..n as usize]).into_owned());
    Some(path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| "unknown program".into()))
}

/// the payload's holder, if it names one in the current format
pub fn recorded(path: &Path) -> Option<Recorded> {
    let content = std::fs::read_to_string(path.join(LOCK_FILE)).ok()?;
    let who: Value = serde_json::from_str(content.trim()).ok()?;
    let pid = i32::try_from(who.get("pid")?.as_i64()?).ok()?;
    let started = who.get("started").map(microprotocol_util::pyfmt::py_str).unwrap_or_default();
    let host = who.get("host").and_then(Value::as_str).map(str::to_string);
    Some(Recorded { pid, started, program: program_of(pid), host })
}

/// what taking a conversation's flock for a moment found
#[derive(Debug, PartialEq, Eq)]
pub enum Probe {
    NotLocked,
    /// the flock was free; the payload it left, described, now emptied
    Cleared(String),
    Held,
}

/// take the flock for a moment: free means no live session holds it, so a
/// payload left behind is stale and is emptied while we hold it
pub fn probe(path: &Path) -> std::io::Result<Probe> {
    let lock = path.join(LOCK_FILE);
    let file = match std::fs::OpenOptions::new().read(true).write(true).open(&lock) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Probe::NotLocked),
        Err(e) => return Err(e),
    };
    if !try_flock(&file)? {
        return Ok(Probe::Held);
    }
    let left = std::fs::read_to_string(&lock).unwrap_or_default().trim().to_string();
    if left.is_empty() {
        return Ok(Probe::NotLocked);
    }
    let was = match recorded(path) {
        Some(r) => r.describe(),
        None => holder_summary(path),
    };
    file.set_len(0)?;
    Ok(Probe::Cleared(was)) // the flock goes with the file
}

/// a listing's probe found the flock free (and holds it, on `file`): a record
/// naming a pid that is gone, or not a MICA, or another host's, is stale --- emptied there and
/// then, and returned for the caller to log. A record naming a live MICA of this host is
/// left (a reused pid of another session: `probe` via /unlock is the
/// deliberate way), and so is one this build cannot read
pub fn clear_if_stale(path: &Path, file: &std::fs::File) -> Option<Recorded> {
    let r = recorded(path)?;
    if !r.stale() || file.set_len(0).is_err() {
        return None;
    }
    Some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(path: &Path) -> Lock {
        match Lock::acquire(path).unwrap() {
            Acquired::Held(lock) => lock,
            Acquired::Busy => panic!("busy"),
        }
    }

    #[test]
    fn a_lock_excludes_a_second_one_and_empties_its_payload_on_release() {
        let dir = tempfile::tempdir().unwrap();
        let convo = dir.path().join("2026-01-03-140509+0100");
        std::fs::create_dir(&convo).unwrap();
        let lock = held(&convo);
        assert!(std::fs::read_to_string(convo.join(LOCK_FILE)).unwrap().contains(LOCK_FORMAT));
        assert!(holder_summary(&convo).starts_with(&format!("pid {}, started ", std::process::id())));
        assert_eq!(probe(&convo).unwrap(), Probe::Held);
        assert!(matches!(Lock::acquire(&convo).unwrap(), Acquired::Busy));
        lock.release();
        assert_eq!(std::fs::read_to_string(convo.join(LOCK_FILE)).unwrap(), "");
        assert_eq!(probe(&convo).unwrap(), Probe::NotLocked);
        assert_eq!(holder_summary(&convo), "holder unknown");
    }

    #[test]
    fn a_lock_on_a_folder_that_is_gone_fails_and_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("2026-01-03-140509+0100-old");
        assert!(Lock::acquire(&gone).is_err());
        assert!(!gone.exists());
    }

    #[test]
    fn a_stale_payload_is_cleared_by_a_probe() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(LOCK_FILE),
                       format!("{{\"format\":\"{LOCK_FORMAT}\",\"version\":1,\"pid\":2147483646,\"started\":\"then\"}}\n")).unwrap();
        assert_eq!(recorded(dir.path()).unwrap().program, None);
        assert_eq!(holder_summary(dir.path()), "pid 2147483646, started then");
        assert_eq!(probe(dir.path()).unwrap(), Probe::Cleared("pid 2147483646 (gone), started then".into()));
        assert_eq!(std::fs::read_to_string(dir.path().join(LOCK_FILE)).unwrap(), "");
    }

    #[test]
    fn a_live_mica_record_is_not_cleared_by_a_listing_but_a_stranger_is() {
        let dir = tempfile::tempdir().unwrap();
        let open = |p: &Path| std::fs::OpenOptions::new().read(true).write(true).open(p.join(LOCK_FILE)).unwrap();
        // this test binary counts as a MICA program (its name starts microharness_convos-)
        let ours = format!("{{\"format\":\"{LOCK_FORMAT}\",\"version\":1,\"pid\":{},\"started\":\"x\"}}", std::process::id());
        std::fs::write(dir.path().join(LOCK_FILE), &ours).unwrap();
        assert!(recorded(dir.path()).unwrap().is_mica());
        assert_eq!(clear_if_stale(dir.path(), &open(dir.path())), None);
        // pid 1 is launchd/init: alive, not MICA
        std::fs::write(dir.path().join(LOCK_FILE), ours.replace(&std::process::id().to_string(), "1")).unwrap();
        let cleared = clear_if_stale(dir.path(), &open(dir.path())).expect("cleared");
        assert_eq!(cleared.pid, 1);
        assert_eq!(std::fs::read_to_string(dir.path().join(LOCK_FILE)).unwrap(), "");
        // a payload this build cannot read stays
        std::fs::write(dir.path().join(LOCK_FILE), "not json").unwrap();
        assert_eq!(clear_if_stale(dir.path(), &open(dir.path())), None);
        assert_eq!(program_of(0), None);
    }

    #[test]
    fn a_payload_names_this_host_and_a_record_from_another_host_is_stale() {
        let dir = tempfile::tempdir().unwrap();
        let open = |p: &Path| std::fs::OpenOptions::new().read(true).write(true).open(p.join(LOCK_FILE)).unwrap();
        let write = |host: Option<&str>| {
            let host = host.map_or(String::new(), |h| format!(",\"host\":\"{h}\""));
            std::fs::write(dir.path().join(LOCK_FILE),
                           format!("{{\"format\":\"{LOCK_FORMAT}\",\"version\":1,\"pid\":{},\"started\":\"x\"{host}}}", std::process::id())).unwrap();
        };
        let written: serde_json::Value = serde_json::from_str(&payload()).unwrap();
        assert_eq!(written["host"], machine_id());
        // a live MICA on this host: held, whatever the record's age
        write(Some(machine_id()));
        assert!(recorded(dir.path()).unwrap().is_mica() && !recorded(dir.path()).unwrap().stale());
        assert_eq!(clear_if_stale(dir.path(), &open(dir.path())), None);
        // a record with no host counts as this host's
        write(None);
        assert!(!recorded(dir.path()).unwrap().stale());
        assert_eq!(clear_if_stale(dir.path(), &open(dir.path())), None);
        // another host's, though the pid is a live MICA here: stale, once the flock is ours
        write(Some("another-machine"));
        let r = recorded(dir.path()).unwrap();
        assert!(r.foreign() && r.stale());
        assert_eq!(r.describe(), format!("pid {}, started x", std::process::id()).replacen(", ", " (on another host), ", 1));
        assert!(clear_if_stale(dir.path(), &open(dir.path())).is_some());
        assert_eq!(std::fs::read_to_string(dir.path().join(LOCK_FILE)).unwrap(), "");
    }

    #[test]
    fn a_foreign_record_never_takes_the_lock_from_a_live_holder() {
        // staleness is a reason to clear a record, never to take the flock: a held lock stays held
        let dir = tempfile::tempdir().unwrap();
        let lock = held(dir.path());
        std::fs::write(dir.path().join(LOCK_FILE),
                       format!("{{\"format\":\"{LOCK_FORMAT}\",\"version\":1,\"pid\":1,\"started\":\"x\",\"host\":\"another-machine\"}}")).unwrap();
        assert_eq!(probe(dir.path()).unwrap(), Probe::Held);
        assert!(matches!(Lock::acquire(dir.path()).unwrap(), Acquired::Busy));
        lock.release();
    }

    #[test]
    fn program_names() {
        assert!(is_mica_program("fx-microharness") && is_mica_program("mica"));
        assert!(!is_mica_program("bash"));
        accept_program_prefix("zz-test-");
        accept_program_prefix("zz-test-");
        assert!(is_mica_program("zz-test-abc"));
    }
}
