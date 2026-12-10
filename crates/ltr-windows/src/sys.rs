//! What the modules share: paths as the API takes them, the user this process runs as, and
//! errors.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::{HANDLE, LocalFree, WIN32_ERROR};
use windows_sys::Win32::Security::{GetTokenInformation, PSID, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Paths this long or longer need the `\\?\` form (`CreateDirectoryW`'s limit; files allow 260).
const SHORT_PATH: usize = 248;

/// `path` as a NUL-terminated UTF-16 string for `CreateFileW` and the security functions:
/// absolute, and in the `\\?\` form when it is too long for the plain one.
pub(crate) fn wide_path(path: &Path) -> io::Result<Vec<u16>> {
    let abs = std::path::absolute(path)?;
    let mut w: Vec<u16> = abs.as_os_str().encode_wide().collect();
    if w.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a path with a NUL character",
        ));
    }
    let verbatim: Vec<u16> = r"\\?\".encode_utf16().collect();
    if w.len() >= SHORT_PATH && !w.starts_with(&verbatim) {
        // \\server\share\… becomes \\?\UNC\server\share\… (one leading backslash dropped).
        let unc = w.starts_with(&[u16::from(b'\\'), u16::from(b'\\')]);
        let mut v: Vec<u16> = if unc {
            r"\\?\UNC".encode_utf16().collect()
        } else {
            verbatim
        };
        v.extend(w.iter().skip(usize::from(unc)));
        w = v;
    }
    w.push(0);
    Ok(w)
}

/// `name` (ASCII, no NUL) as a NUL-terminated UTF-16 string.
pub(crate) fn wide_str(name: &str) -> Vec<u16> {
    name.encode_utf16().chain(std::iter::once(0)).collect()
}

/// An error code a function returned (not `GetLastError`).
pub(crate) fn error(code: WIN32_ERROR) -> io::Error {
    i32::try_from(code).map_or_else(
        |_| io::Error::other(format!("Windows error {code}")),
        io::Error::from_raw_os_error,
    )
}

/// `Ok` for a call that returned a nonzero `BOOL`, else the thread's last error.
pub(crate) fn check(ok: windows_sys::core::BOOL) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// A handle the call just returned, owned (closed once, on drop).
pub(crate) fn owned(h: HANDLE) -> OwnedHandle {
    // SAFETY: every caller passes a valid handle it was just given and does not close it itself.
    unsafe { OwnedHandle::from_raw_handle(h) }
}

/// Memory the system allocated for us with `LocalAlloc` (a security descriptor it returned),
/// freed on drop.
pub(crate) struct Local(pub(crate) *mut core::ffi::c_void);

impl Drop for Local {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from a function documented to allocate it with
            // LocalAlloc for the caller to free with LocalFree, and is freed only here.
            unsafe { LocalFree(self.0) };
        }
    }
}

/// The user this process runs as: its `TOKEN_USER`, whose SID points into the same buffer.
pub(crate) struct User {
    /// 8-byte aligned, as `TOKEN_USER` (which holds a pointer) must be.
    buf: Vec<u64>,
}

impl User {
    /// The user of this process's token.
    pub(crate) fn current() -> io::Result<Self> {
        let mut token: HANDLE = ptr::null_mut();
        // SAFETY: GetCurrentProcess returns a pseudo-handle that needs no closing; OpenProcessToken
        // writes one handle to `token`, which `owned` closes.
        check(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) })?;
        let token = owned(token);
        let mut len = 0u32;
        // SAFETY: with no buffer and a length of 0 the call only writes the length it needs (and
        // fails with ERROR_INSUFFICIENT_BUFFER, which is expected).
        unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                ptr::null_mut(),
                0,
                &raw mut len,
            )
        };
        if len == 0 {
            return Err(io::Error::last_os_error());
        }
        let words = usize::try_from(len).map_err(io::Error::other)?.div_ceil(8);
        let mut buf = vec![0u64; words];
        // SAFETY: `buf` holds at least `len` writable bytes, aligned for TOKEN_USER.
        check(unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                buf.as_mut_ptr().cast(),
                len,
                &raw mut len,
            )
        })?;
        Ok(Self { buf })
    }

    /// The user's SID, valid while `self` lives.
    pub(crate) fn sid(&self) -> PSID {
        // SAFETY: GetTokenInformation(TokenUser) filled `buf`, which starts with a TOKEN_USER
        // and is aligned for it; its SID pointer points into `buf`.
        unsafe { (*self.buf.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn long_paths_get_the_verbatim_form() {
        let short = wide_path(Path::new(r"C:\Users\u\x")).unwrap();
        assert_eq!(String::from_utf16_lossy(&short), "C:\\Users\\u\\x\0");
        let long = format!(r"C:\{}", "d".repeat(300));
        let w = String::from_utf16_lossy(&wide_path(Path::new(&long)).unwrap());
        assert!(w.starts_with(r"\\?\C:\d"), "{w}");
        let unc = format!(r"\\server\share\{}", "d".repeat(300));
        let w = String::from_utf16_lossy(&wide_path(Path::new(&unc)).unwrap());
        assert!(w.starts_with(r"\\?\UNC\server\share\d"), "{w}");
    }

    #[test]
    fn this_process_has_a_user() {
        let u = User::current().unwrap();
        assert!(!u.sid().is_null());
    }
}
