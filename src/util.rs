//! Small helpers.

use windows::Win32::System::SystemInformation::GetLocalTime;

/// Local wall-clock time as `HH:MM:SS`.
pub fn local_hms() -> String {
    let t = unsafe { GetLocalTime() };
    format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond)
}
