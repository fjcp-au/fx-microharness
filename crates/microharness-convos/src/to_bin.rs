//! Move a file or folder to the Bin (the Finder's Trash), as the Finder's
//! Move to Bin does: with `NSFileManager`'s `trashItemAtURL`, so the Finder
//! can put it back. A user's delete of an agent goes this way; a sweep of old
//! archives still removes for good.
//!
//! - **Put Back:** macOS records where an item came from only for the first
//!   item a process trashes (a long-known bug); the one-shot `--delete-agent`
//!   trashes one item per run, so its items always have it
//! - **Tests:** a sandboxed test cannot write the Bin, so `MICA_TEST_BIN` names
//!   a folder that stands in for it
//! - **Off macOS** there is no Bin to move to: the item is removed, and no
//!   path comes back

use std::path::{Path, PathBuf};

/// the folder a test uses as the Bin, set in its environment
pub const BIN_FOR_TESTS: &str = "MICA_TEST_BIN";

/// move `path` to the Bin: `Some` where it went, `None` when it was removed
/// (no Bin off macOS)
pub fn to_bin(path: &Path) -> std::io::Result<Option<PathBuf>> {
    if let Some(bin) = std::env::var_os(BIN_FOR_TESTS).filter(|v| !v.is_empty()) {
        return into_folder(path, Path::new(&bin)).map(Some);
    }
    system_bin(path)
}

/// move `path` into `bin`, with a number added to its name when the name is taken, as the Bin does
fn into_folder(path: &Path, bin: &Path) -> std::io::Result<PathBuf> {
    std::fs::symlink_metadata(path)?; // a missing item fails as the Bin's move would
    std::fs::create_dir_all(bin)?;
    let name = path.file_name().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "no file name"))?;
    let mut to = bin.join(name);
    let mut n = 2;
    while to.symlink_metadata().is_ok() {
        to = bin.join(format!("{} {n}", name.to_string_lossy()));
        n += 1;
    }
    std::fs::rename(path, &to)?;
    Ok(to)
}

#[cfg(not(target_os = "macos"))]
fn system_bin(path: &Path) -> std::io::Result<Option<PathBuf>> {
    if path.is_dir() {
        std::fs::remove_dir_all(path)?;
    } else {
        std::fs::remove_file(path)?;
    }
    Ok(None)
}

#[cfg(target_os = "macos")]
fn system_bin(path: &Path) -> std::io::Result<Option<PathBuf>> {
    std::fs::symlink_metadata(path)?; // Cocoa's own error for a missing item has no POSIX code
    objc::trash(path).map(Some)
}

/// the Objective-C runtime, called directly: one `trashItemAtURL` needs no more
#[cfg(target_os = "macos")]
mod objc {
    use std::ffi::{c_char, c_void, CStr, CString};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};

    type Id = *mut c_void;
    type Sel = *mut c_void;

    #[link(name = "Foundation", kind = "framework")]
    extern "C" {}

    #[link(name = "objc")]
    extern "C" {
        fn objc_getClass(name: *const c_char) -> Id;
        fn sel_registerName(name: *const c_char) -> Sel;
        fn objc_msgSend();
        fn objc_autoreleasePoolPush() -> *mut c_void;
        fn objc_autoreleasePoolPop(pool: *mut c_void);
    }

    /// an autorelease pool, drained when dropped: every object below is autoreleased
    struct Pool(*mut c_void);

    impl Drop for Pool {
        fn drop(&mut self) {
            unsafe { objc_autoreleasePoolPop(self.0) }
        }
    }

    fn class(name: &CStr) -> Id {
        unsafe { objc_getClass(name.as_ptr()) }
    }

    fn sel(name: &CStr) -> Sel {
        unsafe { sel_registerName(name.as_ptr()) }
    }

    /// `[receiver selector]`, returning an object
    unsafe fn send0(receiver: Id, selector: &CStr) -> Id {
        let f: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        f(receiver, sel(selector))
    }

    /// `[receiver selector:arg]`, returning an object
    unsafe fn send1(receiver: Id, selector: &CStr, arg: *const c_void) -> Id {
        let f: unsafe extern "C" fn(Id, Sel, *const c_void) -> Id = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        f(receiver, sel(selector), arg)
    }

    /// an NSString's UTF-8 bytes
    unsafe fn bytes(string: Id) -> Option<Vec<u8>> {
        if string.is_null() {
            return None;
        }
        let utf8 = send0(string, c"UTF8String") as *const c_char;
        (!utf8.is_null()).then(|| CStr::from_ptr(utf8).to_bytes().to_vec())
    }

    /// `[[NSFileManager defaultManager] trashItemAtURL:resultingItemURL:error:]` on `path`: where it went
    pub(super) fn trash(path: &Path) -> std::io::Result<PathBuf> {
        let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
        unsafe {
            let _pool = Pool(objc_autoreleasePoolPush());
            let string = send1(class(c"NSString"), c"stringWithUTF8String:", c_path.as_ptr().cast());
            let url = send1(class(c"NSURL"), c"fileURLWithPath:", string);
            let manager = send0(class(c"NSFileManager"), c"defaultManager");
            if string.is_null() || url.is_null() || manager.is_null() {
                return Err(std::io::Error::other("the Foundation objects could not be made"));
            }
            let mut resulting: Id = std::ptr::null_mut();
            let mut error: Id = std::ptr::null_mut();
            let f: unsafe extern "C" fn(Id, Sel, Id, *mut Id, *mut Id) -> u8 = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let ok = f(manager, sel(c"trashItemAtURL:resultingItemURL:error:"), url, &mut resulting, &mut error) != 0;
            if !ok {
                let why = (!error.is_null()).then(|| bytes(send0(error, c"localizedDescription"))).flatten();
                let why = why.map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_else(|| "the move to the Bin failed".into());
                // the cause, where Foundation gives one: a POSIX error keeps its kind (not found, not permitted)
                let code = (!error.is_null()).then(|| posix_code(error)).flatten();
                return Err(match code {
                    Some(code) => std::io::Error::new(std::io::Error::from_raw_os_error(code).kind(), why),
                    None => std::io::Error::other(why),
                });
            }
            let went = (!resulting.is_null()).then(|| bytes(send0(resulting, c"path"))).flatten();
            went.map(|b| PathBuf::from(std::ffi::OsString::from_vec(b)))
                .ok_or_else(|| std::io::Error::other("the Bin gave no path for the moved item"))
        }
    }

    /// the POSIX errno under an NSError, if its domain or its underlying error's is NSPOSIXErrorDomain
    unsafe fn posix_code(error: Id) -> Option<i32> {
        let domain = bytes(send0(error, c"domain"))?;
        if domain == b"NSPOSIXErrorDomain" {
            let f: unsafe extern "C" fn(Id, Sel) -> isize = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            return i32::try_from(f(error, sel(c"code"))).ok();
        }
        let info = send0(error, c"userInfo");
        if info.is_null() {
            return None;
        }
        let key = send1(class(c"NSString"), c"stringWithUTF8String:", c"NSUnderlyingError".as_ptr().cast());
        let underlying = send1(info, c"objectForKey:", key);
        (!underlying.is_null()).then(|| posix_code(underlying)).flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_moves_into_the_test_bin_and_a_taken_name_gets_a_number() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("Bin");
        // named `fox`, not `fox.agent`: the sandbox refuses to make a `*.agent` folder
        let pkg = dir.path().join("fox");
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(pkg.join("agent.json"), "{}").unwrap();
        let first = into_folder(&pkg, &bin).unwrap();
        assert_eq!(first, bin.join("fox"));
        assert!(first.join("agent.json").exists() && !pkg.exists());
        std::fs::create_dir_all(&pkg).unwrap();
        let second = into_folder(&pkg, &bin).unwrap();
        assert_eq!(second, bin.join("fox 2"));
    }

    #[test]
    fn a_missing_item_is_an_error_and_makes_no_bin() {
        let dir = tempfile::tempdir().unwrap();
        let e = into_folder(&dir.path().join("gone"), &dir.path().join("Bin")).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
        assert!(!dir.path().join("Bin").exists());
    }

    /// a missing item is not found, before the real Bin is asked
    #[cfg(target_os = "macos")]
    #[test]
    fn the_system_bin_reports_a_missing_item_as_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let e = system_bin(&dir.path().join("gone")).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::NotFound, "{e}");
    }

    /// the FFI call runs and its NSError comes back as an io::Error with Cocoa's message
    #[cfg(target_os = "macos")]
    #[test]
    fn the_trash_call_turns_an_nserror_into_an_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let e = objc::trash(&dir.path().join("gone")).unwrap_err();
        assert!(e.to_string().contains("gone"), "{e}");
    }
}
