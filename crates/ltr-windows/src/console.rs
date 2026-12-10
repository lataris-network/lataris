//! A line read from the console (`CONIN$`), not from standard input, which may carry a file: what
//! `/dev/tty` is on unix.

use std::fs::File;
use std::io::{self, Write};
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle};
use std::ptr;

use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Console::{
    CONSOLE_MODE, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT, GetConsoleMode,
    ReadConsoleW, SetConsoleMode,
};
use zeroize::Zeroizing;

use crate::sys::{check, owned, wide_str};

/// The longest line read, in UTF-16 units: the buffer never grows, so no copy of a password is
/// left behind in freed memory.
pub const MAX_LINE: usize = 1_024;
/// UTF-16 units read per call.
const CHUNK: usize = 128;

/// Open the console device `name` (`CONIN$` or `CONOUT$`) for reading and writing.
fn open(name: &str) -> io::Result<File> {
    let w = wide_str(name);
    // SAFETY: `w` is NUL-terminated; no security attributes, no template.
    let h = unsafe {
        CreateFileW(
            w.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(File::from(owned(h)))
}

/// The console input's mode, put back on drop (also when reading fails).
struct Mode<'a> {
    input: BorrowedHandle<'a>,
    saved: CONSOLE_MODE,
}

impl Drop for Mode<'_> {
    fn drop(&mut self) {
        // SAFETY: the handle is open for as long as `'a`.
        unsafe { SetConsoleMode(self.input.as_raw_handle(), self.saved) };
    }
}

/// Write `prompt` to the console and read one line from it, its line end removed: with echo off
/// (`echo` false) for a password, then a line end is written, since Enter is not echoed. A Ctrl-C at
/// the prompt ends the process before the mode is put back; the shell (`cmd`, `PowerShell`) sets the
/// console's mode again for its next command.
pub fn read_line(prompt: &str, echo: bool) -> io::Result<Zeroizing<String>> {
    let input = open("CONIN$")?;
    let mut output = open("CONOUT$")?;
    output.write_all(prompt.as_bytes())?;
    let mut saved: CONSOLE_MODE = 0;
    // SAFETY: `input` is an open console input handle; `saved` receives its mode.
    check(unsafe { GetConsoleMode(input.as_raw_handle(), &raw mut saved) })?;
    let line_mode = saved | ENABLE_LINE_INPUT | ENABLE_PROCESSED_INPUT;
    let mode = if echo {
        line_mode | ENABLE_ECHO_INPUT
    } else {
        line_mode & !ENABLE_ECHO_INPUT
    };
    let restore = Mode {
        input: input.as_handle(),
        saved,
    };
    // SAFETY: as above.
    check(unsafe { SetConsoleMode(input.as_raw_handle(), mode) })?;
    let mut line: Zeroizing<Vec<u16>> = Zeroizing::new(Vec::with_capacity(MAX_LINE));
    let mut chunk = Zeroizing::new([0u16; CHUNK]);
    let newline = u16::from(b'\n');
    loop {
        let mut got = 0u32;
        // SAFETY: `chunk` has room for CHUNK units; `got` receives how many were read.
        check(unsafe {
            ReadConsoleW(
                input.as_raw_handle(),
                chunk.as_mut_ptr().cast(),
                u32::try_from(CHUNK).map_err(io::Error::other)?,
                &raw mut got,
                ptr::null(),
            )
        })?;
        let got = usize::try_from(got).map_err(io::Error::other)?.min(CHUNK);
        let part = chunk.get(..got).unwrap_or_default();
        if part.is_empty() {
            break;
        }
        let end = part.iter().position(|&c| c == newline);
        let take = part.get(..end.unwrap_or(got)).unwrap_or_default();
        if line.len() + take.len() > MAX_LINE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("longer than {MAX_LINE} characters"),
            ));
        }
        line.extend_from_slice(take);
        if end.is_some() {
            break;
        }
    }
    drop(restore);
    if !echo {
        output.write_all(b"\r\n")?;
    }
    while line.last() == Some(&u16::from(b'\r')) {
        line.pop();
    }
    String::from_utf16(&line)
        .map(Zeroizing::new)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "the line is not valid text"))
}
