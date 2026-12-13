use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::process::Command;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::Security::{TOKEN_DUPLICATE, TOKEN_QUERY};
use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

pub(in crate::desktop) fn open_fresh_terminal() -> crate::domain::Result<()> {
    let mut system = vec![0u16; 32768];
    let length = unsafe { GetSystemDirectoryW(system.as_mut_ptr(), system.len() as u32) } as usize;
    if length == 0 || length >= system.len() {
        return Err(io::Error::last_os_error().into());
    }
    let executable = PathBuf::from(OsString::from_wide(&system[..length]))
        .join(r"WindowsPowerShell\v1.0\powershell.exe");
    let mut token = null_mut();
    if unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_DUPLICATE,
            &mut token,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    let mut block = null_mut();
    let created = unsafe { CreateEnvironmentBlock(&mut block, token, 0) };
    let error = (created == 0).then(io::Error::last_os_error);
    unsafe { CloseHandle(token) };
    if let Some(error) = error {
        return Err(error.into());
    }

    let mut environment = Vec::new();
    let mut index = 0;
    let start = block.cast::<u16>();
    unsafe {
        // The Windows environment block is a list of NUL-terminated entries followed by an empty entry.
        while *start.add(index) != 0 {
            let entry_start = index;
            while *start.add(index) != 0 {
                index += 1;
            }
            let entry = std::slice::from_raw_parts(start.add(entry_start), index - entry_start);
            if let Some(split) = entry.iter().position(|&unit| unit == u16::from(b'='))
                && split != 0
            {
                environment.push((
                    OsString::from_wide(&entry[..split]),
                    OsString::from_wide(&entry[split + 1..]),
                ));
            }
            index += 1;
        }
        DestroyEnvironmentBlock(block);
    }
    Command::new(executable)
        .args(["-NoLogo", "-NoExit"])
        .env_clear()
        .envs(environment)
        .spawn()?;
    Ok(())
}
