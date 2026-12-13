use super::{bootstrap::quote, path_argument};
use crate::desktop::{
    shell::wide,
    updates::{install, shell_open},
};
use crate::domain::invalid;
use std::error::Error;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::time::{Duration, Instant};
use uuid::Uuid;
use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::Storage::FileSystem::SYNCHRONIZE;
use windows_sys::Win32::System::Threading::{CreateEventW, OpenEventW, WaitForSingleObject};

fn event(id: Uuid) -> Vec<u16> {
    wide(&format!(r"Local\SwitchEnvVar-ordinary-{id}"))
}

pub(super) fn signal(id: Uuid) -> io::Result<OwnedHandle> {
    let handle = unsafe { CreateEventW(null(), 1, 0, event(id).as_ptr()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

pub(super) fn ordinary(
    executable: &Path,
    root: &Path,
    sid: &str,
    hidden: bool,
    marker: Option<PathBuf>,
) -> Result<(), Box<dyn Error>> {
    let id = Uuid::new_v4();
    let parameters = format!(
        "--ordinary-ready {id} --expected-user-sid {} --data-dir {}{}",
        quote(sid)?,
        quote(&path_argument(root)?)?,
        if hidden { " --startup" } else { "" }
    );
    shell_open(&path_argument(executable)?, &parameters)?;
    let start = Instant::now();
    loop {
        if start.elapsed() > Duration::from_secs(14) {
            return Err(invalid("普通权限窗口未确认就绪，请检查 Windows 桌面会话。").into());
        }
        let handle = unsafe { OpenEventW(SYNCHRONIZE, 0, event(id).as_ptr()) };
        if !handle.is_null() {
            let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
            if unsafe { WaitForSingleObject(handle.as_raw_handle(), 100) } == WAIT_OBJECT_0 {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    // v0.4.2's runner requires its own child's PID until the journal is
    // committed. Only acknowledge it after the ordinary tray actually exists.
    if let Some(marker) = marker {
        std::fs::write(marker, std::process::id().to_string())?;
        install::wait_for_completion(executable, false)?;
    }
    Ok(())
}
