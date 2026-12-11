use std::io;
use std::mem::{size_of, zeroed};
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, LocalFree};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{
    GetTokenInformation, LookupAccountNameW, PSID, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::{
    IsUserAnAdmin, SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use super::super::shell::wide;
use crate::domain::{Result, invalid};

pub(super) fn elevated() -> bool {
    unsafe { IsUserAnAdmin() != 0 }
}

pub(super) fn current_sid() -> io::Result<String> {
    let mut token = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let result = (|| {
        let mut bytes = 0;
        unsafe { GetTokenInformation(token, TokenUser, null_mut(), 0, &mut bytes) };
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buffer = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
        if unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                bytes,
                &mut bytes,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
        sid_string(user.User.Sid)
    })();
    unsafe { CloseHandle(token) };
    result
}

fn sid_string(sid: PSID) -> io::Result<String> {
    let mut converted = null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut converted) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let length = (0..)
        .take_while(|&i| unsafe { *converted.add(i) } != 0)
        .count();
    let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(converted, length) });
    unsafe { LocalFree(converted.cast()) };
    Ok(text)
}

pub(super) fn same_user(value: &str, sid: &str) -> bool {
    if value.eq_ignore_ascii_case(sid) {
        return true;
    }
    let account = wide(value);
    let (mut sid_bytes, mut domain_chars, mut use_kind) = (0, 0, 0);
    unsafe {
        LookupAccountNameW(
            null(),
            account.as_ptr(),
            null_mut(),
            &mut sid_bytes,
            null_mut(),
            &mut domain_chars,
            &mut use_kind,
        )
    };
    if sid_bytes == 0 {
        return false;
    }
    let mut domain = vec![0u16; domain_chars as usize];
    let mut resolved = vec![0usize; (sid_bytes as usize).div_ceil(size_of::<usize>())];
    let resolved_ok = unsafe {
        LookupAccountNameW(
            null(),
            account.as_ptr(),
            resolved.as_mut_ptr().cast(),
            &mut sid_bytes,
            domain.as_mut_ptr(),
            &mut domain_chars,
            &mut use_kind,
        ) != 0
    };
    resolved_ok && sid_string(resolved.as_mut_ptr().cast()).is_ok_and(|actual| actual == sid)
}

pub(super) fn quote(value: &str) -> Result<String> {
    if value.contains('\0') {
        return Err(invalid("Windows 启动参数包含空字符。"));
    }
    let mut result = String::from("\"");
    let mut slashes = 0;
    for character in value.chars() {
        if character == '\\' {
            slashes += 1;
            continue;
        }
        result.extend(std::iter::repeat_n('\\', slashes));
        if character == '"' {
            result.extend(std::iter::repeat_n('\\', slashes + 1));
        }
        result.push(character);
        slashes = 0;
    }
    result.extend(std::iter::repeat_n('\\', slashes * 2));
    result.push('"');
    Ok(result)
}

pub(super) fn request_elevation(
    executable: &Path,
    directory: &Path,
    arguments: &[String],
) -> Result<()> {
    let quoted = arguments
        .iter()
        .map(|arg| quote(arg))
        .collect::<Result<Vec<_>>>()?
        .join(" ");
    let (file, working, parameters, verb) = (
        wide(&executable.to_string_lossy()),
        wide(&directory.to_string_lossy()),
        wide(&quoted),
        wide("runas"),
    );
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: parameters.as_ptr(),
        lpDirectory: working.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..unsafe { zeroed() }
    };
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_CANCELLED as i32) {
            return Err(error.into());
        }
    }
    Ok(())
}
