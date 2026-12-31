//! What only the Windows app needs. It has no console, so that no black window opens with it.
use std::fs::File;
use std::os::windows::io::IntoRawHandle;
use windows_sys::Win32::System::Console::{
    AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE,
    STD_OUTPUT_HANDLE,
};

/// Writes to the terminal that started BillCraft, if one did. Output that goes to a file or to
/// another program stays there. Returns whether anybody can see errors.
pub fn use_terminal() -> bool {
    // SAFETY: These calls have no preconditions.
    let missing = |stream| unsafe { GetStdHandle(stream) }.is_null();
    let streams = [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(|stream| (stream, missing(stream)));
    // SAFETY: As above.
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } != 0 {
        for (stream, _) in streams.into_iter().filter(|(_, missing)| *missing) {
            if let Ok(console) = File::options().read(true).write(true).open("CONOUT$") {
                // SAFETY: The handle is valid, and it stays open until BillCraft ends.
                unsafe { SetStdHandle(stream, console.into_raw_handle()) };
            }
        }
    }
    !missing(STD_ERROR_HANDLE)
}

pub fn show_error(error: &anyhow::Error) {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("BillCraft could not start")
        .set_description(format!("{error:#}"))
        .show();
}
