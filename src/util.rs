//! Small helpers.

use windows::Win32::System::SystemInformation::GetLocalTime;

/// Local wall-clock time as `HH:MM:SS`.
pub fn local_hms() -> String {
    let t = unsafe { GetLocalTime() };
    format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond)
}

/// Logs how long a scope took when it was slower than `limit_ms`, to find what stalls a thread.
pub struct Slow(&'static str, u128, std::time::Instant);

impl Slow {
    pub fn new(what: &'static str, limit_ms: u128) -> Self {
        Self(what, limit_ms, std::time::Instant::now())
    }
}

impl Drop for Slow {
    fn drop(&mut self) {
        let ms = self.2.elapsed().as_millis();
        if ms > self.1 {
            crate::log::line(format!("slow: {} took {ms} ms", self.0));
        }
    }
}
