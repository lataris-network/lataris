//! Files and directories only this user can open: what mode 0600 (a file) and 0700 (a directory)
//! do on unix.
//!
//! Their DACL is protected, so nothing is inherited from the directory above, and has one entry:
//! full access for the user this process runs as (the SID of its token, also when it runs
//! elevated). A directory's entry is inherited by the files and directories made in it. Other
//! users, the Administrators group included, are not in the DACL; an administrator can still take
//! ownership of a file, as root can read any file on unix.

use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::ptr;

use crate::sys::{Local, User, check, error, owned, wide_path};
use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GENERIC_WRITE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Authorization::{
    GetNamedSecurityInfoW, SE_FILE_OBJECT, SetNamedSecurityInfoW, SetSecurityInfo,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_FLAGS, ACL, ACL_REVISION, AddAccessAllowedAceEx, CONTAINER_INHERIT_ACE,
    DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetLengthSid, GetSecurityDescriptorControl,
    InitializeAcl, InitializeSecurityDescriptor, IsWellKnownSid, OBJECT_INHERIT_ACE,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
    SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SetSecurityDescriptorControl,
    SetSecurityDescriptorDacl, WinAuthenticatedUserSid, WinBuiltinUsersSid, WinWorldSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_ALWAYS, CREATE_NEW, CreateFileW, FILE_ALL_ACCESS, FILE_ATTRIBUTE_NORMAL,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, WRITE_DAC,
};

/// `SECURITY_DESCRIPTOR_REVISION` (in `Win32_System_SystemServices`, not worth the feature).
const SD_REVISION: u32 = 1;
/// `ACCESS_ALLOWED_ACE_TYPE`, as `ACE_HEADER::AceType` holds it.
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
/// `INHERIT_ONLY_ACE`, in `ACE_HEADER::AceFlags`: the entry is for what is made inside a directory,
/// not for the directory itself.
const INHERIT_ONLY_ACE: u8 = 0x08;
/// What reading the file's data takes: `FILE_READ_DATA`, and the generic rights that include it
/// (`GENERIC_READ`, `GENERIC_ALL`; the system maps them to the specific ones when it stores an
/// entry, so they are rarely seen here).
const READ_RIGHTS: u32 = 0x0000_0001 | 0x8000_0000 | 0x1000_0000;

/// The owner-only DACL, and a security descriptor holding it for `CreateFileW`.
struct OwnerOnly {
    /// The ACL, 4-byte aligned as an ACL must be. Its heap buffer does not move when `self` does.
    acl: Vec<u32>,
    /// Boxed so its address stays put; it points to `acl`.
    sd: Box<SECURITY_DESCRIPTOR>,
}

impl OwnerOnly {
    /// The DACL for a file, or (`dir`) for a directory, whose entry its contents inherit.
    fn new(dir: bool) -> io::Result<Self> {
        let user = User::current()?;
        let sid = user.sid();
        // SAFETY: `sid` is the valid SID of `user`, which lives to the end of this function.
        let sid_len = unsafe { GetLengthSid(sid) };
        // An ACL header, then one ACCESS_ALLOWED_ACE whose last field is the SID's first 4 bytes.
        let len = size_of::<ACL>() + size_of::<ACCESS_ALLOWED_ACE>() - size_of::<u32>()
            + usize::try_from(sid_len).map_err(io::Error::other)?;
        let mut acl = vec![0u32; len.div_ceil(4)];
        let acl_bytes = u32::try_from(acl.len() * 4).map_err(io::Error::other)?;
        let pacl = acl.as_mut_ptr().cast::<ACL>();
        // SAFETY: `pacl` points to `acl_bytes` writable bytes, 4-byte aligned.
        check(unsafe { InitializeAcl(pacl, acl_bytes, ACL_REVISION) })?;
        let flags: ACE_FLAGS = if dir {
            OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
        } else {
            0
        };
        // SAFETY: the ACL was sized for exactly this one entry; `sid` is valid (above).
        check(unsafe { AddAccessAllowedAceEx(pacl, ACL_REVISION, flags, FILE_ALL_ACCESS, sid) })?;
        let mut sd = Box::new(SECURITY_DESCRIPTOR::default());
        let psd: PSECURITY_DESCRIPTOR = (&raw mut *sd).cast();
        // SAFETY: `psd` points to a writable, aligned SECURITY_DESCRIPTOR.
        check(unsafe { InitializeSecurityDescriptor(psd, SD_REVISION) })?;
        // SAFETY: `psd` was initialised above. The descriptor keeps a pointer to the ACL, whose
        // buffer lives (and stays put) as long as the descriptor: both are fields of `Self`.
        check(unsafe { SetSecurityDescriptorDacl(psd, 1, pacl, 0) })?;
        // SAFETY: as above; marks the DACL protected (no inherited entries).
        check(unsafe { SetSecurityDescriptorControl(psd, SE_DACL_PROTECTED, SE_DACL_PROTECTED) })?;
        Ok(Self { acl, sd })
    }

    fn acl(&self) -> *const ACL {
        self.acl.as_ptr().cast()
    }

    fn descriptor(&mut self) -> PSECURITY_DESCRIPTOR {
        (&raw mut *self.sd).cast()
    }
}

/// How [`create_file`] treats an existing file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Create {
    /// Fail if it exists (`create_new`), with [`io::ErrorKind::AlreadyExists`].
    New,
    /// Empty it and make it owner-only too (`create` and `truncate`).
    Truncate,
}

/// Open `path` for writing as a file only this user can open: as `OpenOptions` with `.write(true)`,
/// `.mode(0o600)` and `.create_new(true)` ([`Create::New`]) or `.create(true).truncate(true)`
/// ([`Create::Truncate`]). A new file gets the owner-only DACL as it is created, so there is no
/// moment when another user could open it.
pub fn create_file(path: &Path, how: Create) -> io::Result<File> {
    let mut owner_only = OwnerOnly::new(false)?;
    let name = wide_path(path)?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).map_err(io::Error::other)?,
        lpSecurityDescriptor: owner_only.descriptor(),
        bInheritHandle: 0,
    };
    let disposition = match how {
        Create::New => CREATE_NEW,
        Create::Truncate => CREATE_ALWAYS,
    };
    // SAFETY: `name` is NUL-terminated; `attributes` and the descriptor and DACL it points to
    // live until the call returns; no template file.
    let h = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE | WRITE_DAC,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            &raw const attributes,
            disposition,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // CREATE_ALWAYS on an existing file succeeds with ERROR_ALREADY_EXISTS, and ignores the
    // security attributes: set the DACL on it as well.
    let existed = how == Create::Truncate
        && io::Error::last_os_error().raw_os_error() == i32::try_from(ERROR_ALREADY_EXISTS).ok();
    let handle = owned(h);
    if existed {
        let raw = std::os::windows::io::AsRawHandle::as_raw_handle(&handle);
        // SAFETY: `raw` is open with WRITE_DAC; the DACL lives in `owner_only`.
        let e = unsafe {
            SetSecurityInfo(
                raw,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                owner_only.acl(),
                ptr::null(),
            )
        };
        if e != 0 {
            return Err(error(e));
        }
    }
    Ok(File::from(handle))
}

/// Give the existing file or directory `path` the owner-only DACL (a directory's is inherited by
/// what is made in it, and is passed on to what is already there).
pub fn restrict(path: &Path) -> io::Result<()> {
    let dir = fs::metadata(path)?.is_dir();
    let owner_only = OwnerOnly::new(dir)?;
    let name = wide_path(path)?;
    // SAFETY: `name` is NUL-terminated; the DACL lives in `owner_only`; no owner, group or SACL.
    let e = unsafe {
        SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            owner_only.acl(),
            ptr::null(),
        )
    };
    if e == 0 { Ok(()) } else { Err(error(e)) }
}

/// Create `path` and the directories above it, as `fs::create_dir_all`; when `path` itself is
/// made here it gets the owner-only DACL, as `DirBuilder` with `.mode(0o700)` would make it. An
/// existing directory is left as it is. The directories made above it inherit from theirs.
pub fn create_dir_all(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(path)?;
    restrict(path)
}

/// Whether `path`'s DACL is the owner-only one: protected, with a single entry that allows this
/// user full access. For tests and checks.
pub fn is_owner_only(path: &Path) -> io::Result<bool> {
    let name = wide_path(path)?;
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `name` is NUL-terminated. On success the call allocates `sd` (freed by `Local`) and
    // points `dacl` into it.
    let e = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &raw mut dacl,
            ptr::null_mut(),
            &raw mut sd,
        )
    };
    if e != 0 {
        return Err(error(e));
    }
    let sd = Local(sd);
    let (mut control, mut revision) = (0u16, 0u32);
    // SAFETY: `sd.0` is the descriptor just returned.
    check(unsafe { GetSecurityDescriptorControl(sd.0, &raw mut control, &raw mut revision) })?;
    // SAFETY: a non-null `dacl` points into `sd`, alive here.
    if control & SE_DACL_PROTECTED == 0 || dacl.is_null() || unsafe { (*dacl).AceCount } != 1 {
        return Ok(false);
    }
    let mut ace: *mut core::ffi::c_void = ptr::null_mut();
    // SAFETY: entry 0 exists (AceCount is 1); the pointer written points into `sd`.
    check(unsafe { GetAce(dacl, 0, &raw mut ace) })?;
    let ace = ace.cast::<ACCESS_ALLOWED_ACE>();
    // SAFETY: every entry starts with an ACE_HEADER; this one is inside `sd`.
    let header = unsafe { (*ace).Header };
    if header.AceType != ACCESS_ALLOWED_ACE_TYPE {
        return Ok(false);
    }
    // SAFETY: an ACCESS_ALLOWED_ACE: the mask, then the SID from `SidStart` on.
    let mask = unsafe { (*ace).Mask };
    // SAFETY: as above; only the field's address is taken.
    let sid: PSID = unsafe { (&raw mut (*ace).SidStart).cast() };
    let me = User::current()?;
    // SAFETY: both SIDs are valid during the call (`sd` and `me` are alive).
    let same = unsafe { EqualSid(sid, me.sid()) } != 0;
    drop(sd);
    Ok(same && mask & FILE_ALL_ACCESS == FILE_ALL_ACCESS)
}

/// Whether `path`'s DACL lets users other than its owner read its contents: no DACL at all (which
/// grants everyone everything), or an entry that allows `Everyone`, `Authenticated Users` or the
/// `Users` group to read. What a file inherits in the user's own profile does not (only the user,
/// `SYSTEM` and the Administrators are on it); what is made under `C:\ProgramData` does. `Deny`
/// entries are not weighed. For the start-up warning about a configuration file that holds a
/// password.
pub fn readable_by_others(path: &Path) -> io::Result<bool> {
    let name = wide_path(path)?;
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `name` is NUL-terminated. On success the call allocates `sd` (freed by `Local`) and
    // points `dacl` into it.
    let e = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &raw mut dacl,
            ptr::null_mut(),
            &raw mut sd,
        )
    };
    if e != 0 {
        return Err(error(e));
    }
    let sd = Local(sd);
    if dacl.is_null() {
        return Ok(true);
    }
    // SAFETY: a non-null `dacl` points into `sd`, alive here.
    let count = unsafe { (*dacl).AceCount };
    for i in 0..u32::from(count) {
        let mut ace: *mut core::ffi::c_void = ptr::null_mut();
        // SAFETY: `i` is below the entry count; the pointer written points into `sd`.
        check(unsafe { GetAce(dacl, i, &raw mut ace) })?;
        let ace = ace.cast::<ACCESS_ALLOWED_ACE>();
        // SAFETY: every entry starts with an ACE_HEADER; this one is inside `sd`.
        let header = unsafe { (*ace).Header };
        if header.AceType != ACCESS_ALLOWED_ACE_TYPE || header.AceFlags & INHERIT_ONLY_ACE != 0 {
            continue;
        }
        // SAFETY: an ACCESS_ALLOWED_ACE: the mask, then the SID from `SidStart` on.
        let mask = unsafe { (*ace).Mask };
        if mask & READ_RIGHTS == 0 {
            continue;
        }
        // SAFETY: as above; only the field's address is taken.
        let sid: PSID = unsafe { (&raw mut (*ace).SidStart).cast() };
        let everyone = [WinWorldSid, WinAuthenticatedUserSid, WinBuiltinUsersSid]
            .into_iter()
            // SAFETY: `sid` is a valid SID inside `sd`, alive during the call.
            .any(|kind| unsafe { IsWellKnownSid(sid, kind) } != 0);
        if everyone {
            drop(sd);
            return Ok(true);
        }
    }
    drop(sd);
    Ok(false)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::io::Write;

    #[test]
    fn a_new_file_is_owner_only_and_not_made_twice() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("secret");
        let mut f = create_file(&p, Create::New).unwrap();
        f.write_all(b"x").unwrap();
        drop(f);
        assert!(is_owner_only(&p).unwrap());
        let e = create_file(&p, Create::New).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&p).unwrap(), b"x");
    }

    #[test]
    fn truncating_an_existing_file_makes_it_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("old");
        fs::write(&p, b"old contents").unwrap();
        assert!(!is_owner_only(&p).unwrap(), "a plain file inherits");
        let mut f = create_file(&p, Create::Truncate).unwrap();
        f.write_all(b"new").unwrap();
        drop(f);
        assert_eq!(fs::read(&p).unwrap(), b"new");
        assert!(is_owner_only(&p).unwrap());
    }

    #[test]
    fn a_private_directory_passes_its_dacl_on() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().join("a").join("b");
        create_dir_all(&d).unwrap();
        assert!(is_owner_only(&d).unwrap());
        fs::write(d.join("f"), b"").unwrap();
        // Inherited, so not protected: but its one entry is this user's.
        assert!(!is_owner_only(&d.join("f")).unwrap());
        restrict(&d.join("f")).unwrap();
        assert!(is_owner_only(&d.join("f")).unwrap());
    }

    /// `icacls path /grant *S-1-1-0:R`: Everyone may read it.
    fn grant_everyone_read(path: &Path) {
        let status = std::process::Command::new("icacls")
            .arg(path)
            .args(["/grant", "*S-1-1-0:R"])
            .output()
            .unwrap();
        assert!(status.status.success(), "{status:?}");
    }

    #[test]
    fn only_a_dacl_that_lets_everyone_or_users_read_counts_as_readable_by_others() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config");
        drop(create_file(&p, Create::New).unwrap());
        assert!(
            !readable_by_others(&p).unwrap(),
            "an owner-only file is not readable by others"
        );
        grant_everyone_read(&p);
        assert!(readable_by_others(&p).unwrap(), "Everyone may read it now");
        restrict(&p).unwrap();
        assert!(!readable_by_others(&p).unwrap(), "and not once restricted");
        assert!(readable_by_others(&dir.path().join("missing")).is_err());
    }
}
