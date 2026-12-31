//! What only Windows needs.
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::sync::OnceLock;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

#[cfg(feature = "desktop")]
pub use terminal::{leave_terminal, show_error, use_terminal};

/// Makes Windows stop a program when BillCraft ends, also after a crash or when the installer
/// closes BillCraft. A browser that keeps running would block its profile folder.
pub fn stop_with_billcraft(process: RawHandle) {
    static JOB: OnceLock<Option<OwnedHandle>> = OnceLock::new();
    let job = JOB.get_or_init(|| {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: The arguments are valid, and the new handle belongs to nobody else.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let job = OwnedHandle::from_raw_handle(job);
            let set = SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            );
            (set != 0).then_some(job)
        }
    });
    if let Some(job) = job {
        // SAFETY: Both handles are open. Without the job, the program only runs on after a crash.
        unsafe { AssignProcessToJobObject(job.as_raw_handle(), process) };
    }
}

/// The desktop app has no console, so that no black window opens with it.
#[cfg(feature = "desktop")]
mod terminal {
    use std::fs::File;
    use std::os::windows::io::IntoRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_CHAR, FILE_TYPE_UNKNOWN};
    use windows_sys::Win32::System::Console::{
        AttachConsole, FreeConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS,
        STD_ERROR_HANDLE, STD_HANDLE, STD_OUTPUT_HANDLE,
    };
    use windows_sys::Win32::System::Threading::CreateMutexW;

    const STREAMS: [STD_HANDLE; 2] = [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];

    fn kind(stream: STD_HANDLE) -> u32 {
        // SAFETY: Both calls accept any value.
        unsafe { GetFileType(GetStdHandle(stream)) }
    }

    /// Writes to the terminal that started BillCraft, if one did. Output that goes to a file or to
    /// another program stays there.
    pub fn use_terminal() {
        let missing = STREAMS.map(|stream| kind(stream) == FILE_TYPE_UNKNOWN);
        // SAFETY: The call has no preconditions.
        if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } == 0 {
            return;
        }
        for (stream, _) in STREAMS.into_iter().zip(missing).filter(|(_, m)| *m) {
            if let Ok(console) = File::options().read(true).write(true).open("CONOUT$") {
                // SAFETY: The handle is valid, and it stays open until BillCraft ends.
                unsafe { SetStdHandle(stream, console.into_raw_handle()) };
            }
        }
    }

    /// The window does not belong to the terminal: closing the terminal, or Ctrl+C for a later
    /// command, must not close it.
    pub fn leave_terminal() {
        for stream in STREAMS {
            if kind(stream) == FILE_TYPE_CHAR {
                // SAFETY: Rust ignores output to a missing stream.
                unsafe { SetStdHandle(stream, std::ptr::null_mut()) };
            }
        }
        // SAFETY: Nothing uses the console any more. The mutex stays until BillCraft ends. The
        // uninstaller looks for it.
        unsafe {
            FreeConsole();
            let name: Vec<u16> = "BillCraftWindow\0".encode_utf16().collect();
            CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        }
    }

    /// Says why no window opens, because nobody sees the error output.
    pub fn show_error(error: &anyhow::Error) {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("BillCraft could not start")
            .set_description(format!("{error:#}"))
            .show();
    }
}
