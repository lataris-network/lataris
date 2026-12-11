//! The desktop app's child programs: a job object so they end with the app however it ends (what
//! `PR_SET_PDEATHSIG` does on Linux), and Ctrl-Break to ask one to stop (what SIGTERM does).

use std::io;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::os::windows::process::ChildExt;
use std::process::Child;
use std::ptr;
use std::sync::{Mutex, PoisonError};

use windows_sys::Win32::System::Console::{
    AttachConsole, CTRL_BREAK_EVENT, FreeConsole, GenerateConsoleCtrlEvent, GetConsoleProcessList,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::ResumeThread;
pub use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_SUSPENDED,
};

use crate::sys::{check, owned};

/// A job whose processes the system ends when its last handle closes: when this process exits,
/// however it exits, since nothing else holds the handle.
#[derive(Debug)]
pub struct Job(OwnedHandle);

impl Job {
    /// A new, empty job with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
    pub fn kill_on_close() -> io::Result<Self> {
        // SAFETY: no security attributes, no name: a new anonymous job, or null.
        let h = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if h.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = Self(owned(h));
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let len = u32::try_from(size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())
            .map_err(io::Error::other)?;
        // SAFETY: `info` is the structure this information class takes, with its size.
        check(unsafe {
            SetInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                len,
            )
        })?;
        Ok(job)
    }

    /// Put `child`, started with [`CREATE_SUSPENDED`], in the job, then let it run. Started
    /// suspended, it cannot do anything (start a program of its own, say) before it is in the job.
    /// On an error the child may still be suspended: the caller kills it.
    pub fn adopt(&self, child: &Child) -> io::Result<()> {
        // SAFETY: both handles are open: the job's while `self` lives, the child's while `child`
        // does.
        check(unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), child.as_raw_handle()) })?;
        // SAFETY: the main thread's handle is open while `child` lives.
        if unsafe { ResumeThread(child.main_thread_handle().as_raw_handle()) } == u32::MAX {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// Whether this process is attached to a console: a development build (a console program) is, a
/// release build (a Windows program) is not. Not `GetConsoleWindow`, which is null for a console
/// with no window (a program started with `CREATE_NO_WINDOW`, as a CI runner starts its steps, or
/// a pseudo-console): such a process has a console all the same, and `AttachConsole` to another
/// one fails for it with "Access is denied".
pub fn has_console() -> bool {
    let mut one = 0u32;
    // SAFETY: the buffer holds the one process ID it says it does. The call returns the number of
    // processes attached to this process's console, or 0 when it has none.
    unsafe { GetConsoleProcessList(&raw mut one, 1) != 0 }
}

/// Only one thread at a time attaches to a child's console: a process has one console at most.
static CONSOLE: Mutex<()> = Mutex::new(());

/// Send Ctrl-Break to the process group `pid`: a child started with [`CREATE_NEW_PROCESS_GROUP`],
/// whose group has its PID. The child must be on this process's console (started without
/// [`CREATE_NO_WINDOW`] while [`has_console`]) or, when this process has none, have one of its own
/// (started with [`CREATE_NO_WINDOW`]): this process attaches to it for the call. Nothing else
/// gets the event: this process is not in the child's group.
pub fn send_ctrl_break(pid: u32) -> io::Result<()> {
    let _one = CONSOLE.lock().unwrap_or_else(PoisonError::into_inner);
    if has_console() {
        // SAFETY: plain values.
        return check(unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) });
    }
    // SAFETY: plain values; this process has no console (above), so it may attach to one.
    check(unsafe { AttachConsole(pid) })?;
    // SAFETY: plain values.
    let sent = check(unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) });
    // SAFETY: detaches from the console attached above.
    unsafe { FreeConsole() };
    sent
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    #[test]
    fn an_adopted_child_runs_and_dies_with_its_job() {
        let job = Job::kill_on_close().unwrap();
        let mut child = Command::new("cmd")
            .args(["/C", "ping -n 30 127.0.0.1 >NUL"])
            .stdout(Stdio::null())
            .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
            .spawn()
            .unwrap();
        job.adopt(&child).unwrap();
        assert!(child.try_wait().unwrap().is_none(), "it runs");
        drop(job);
        let end = Instant::now() + Duration::from_secs(10);
        while child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "the job's end did not end the child");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
