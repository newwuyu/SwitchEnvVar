use std::io;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ,
    REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegEnumValueW,
    RegFlushKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
};

use super::super::shell::wide;
use crate::domain::{Result, SYSTEM, Scope, Snapshot, USER, Variable, invalid};
use crate::engine::Environment;

pub(super) const LEGACY_RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

pub(super) struct RegistryKey(HKEY);

fn check(status: u32) -> io::Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

impl RegistryKey {
    pub(super) fn open(parent: HKEY, path: &str, access: u32) -> io::Result<Option<Self>> {
        let mut key = null_mut();
        let status = unsafe { RegOpenKeyExW(parent, wide(path).as_ptr(), 0, access, &mut key) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        check(status)?;
        Ok(Some(Self(key)))
    }

    fn create(parent: HKEY, path: &str) -> io::Result<Self> {
        let mut key = null_mut();
        check(unsafe {
            RegCreateKeyExW(
                parent,
                wide(path).as_ptr(),
                0,
                null(),
                REG_OPTION_NON_VOLATILE,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                null(),
                &mut key,
                null_mut(),
            )
        })?;
        Ok(Self(key))
    }

    pub(super) fn value(&self, name: &str) -> io::Result<Option<(u32, String)>> {
        let name = wide(name);
        let mut length = 0;
        let mut kind = 0;
        let mut status = unsafe {
            RegQueryValueExW(
                self.0,
                name.as_ptr(),
                null(),
                &mut kind,
                null_mut(),
                &mut length,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        check(status)?;
        if !matches!(kind, REG_SZ | REG_EXPAND_SZ) {
            return Ok(Some((kind, String::new())));
        }
        for _ in 0..4 {
            let mut buffer = vec![0u16; (length as usize).div_ceil(2) + 1];
            let mut bytes = (buffer.len() * 2) as u32;
            status = unsafe {
                RegQueryValueExW(
                    self.0,
                    name.as_ptr(),
                    null(),
                    &mut kind,
                    buffer.as_mut_ptr().cast(),
                    &mut bytes,
                )
            };
            if status == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if status == ERROR_MORE_DATA {
                length = bytes;
                continue;
            }
            check(status)?;
            if !matches!(kind, REG_SZ | REG_EXPAND_SZ) {
                return Ok(Some((kind, String::new())));
            }
            let units = &buffer[..bytes as usize / 2];
            let value =
                String::from_utf16(units.strip_suffix(&[0]).unwrap_or(units)).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "注册表环境值包含无效 UTF-16。")
                })?;
            return Ok(Some((kind, value)));
        }
        Err(io::Error::other("注册表值正在变动，请刷新。"))
    }

    fn names(&self) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        let mut buffer = vec![0u16; 16_384];
        for index in 0.. {
            let mut size = buffer.len() as u32;
            let status = unsafe {
                RegEnumValueW(
                    self.0,
                    index,
                    buffer.as_mut_ptr(),
                    &mut size,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            if status == ERROR_NO_MORE_ITEMS {
                break;
            }
            check(status)?;
            if size != 0 {
                names.push(String::from_utf16_lossy(&buffer[..size as usize]));
            }
        }
        Ok(names)
    }

    pub(super) fn delete(&self, name: &str) -> io::Result<()> {
        let status = unsafe { RegDeleteValueW(self.0, wide(name).as_ptr()) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        check(status)
    }
}

impl Drop for RegistryKey {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

pub(super) struct RegistryEnvironment;

fn key_for(scope: Scope) -> Result<(HKEY, &'static str)> {
    match scope {
        USER => Ok((HKEY_CURRENT_USER, "Environment")),
        SYSTEM => Ok((
            HKEY_LOCAL_MACHINE,
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
        )),
        _ => Err(invalid("无效的环境变量范围。")),
    }
}

impl Environment for RegistryEnvironment {
    fn for_commit(
        &self,
        changes: &[crate::domain::Change],
    ) -> Result<Option<Box<dyn Environment>>> {
        super::system_batch::delegate(changes)
    }

    fn read_value(&mut self, name: &str, scope: Scope) -> Result<Variable> {
        let (parent, path) = key_for(scope)?;
        if let Some(key) = RegistryKey::open(parent, path, KEY_QUERY_VALUE)?
            && let Some((kind, value)) = key.value(name)?
        {
            return Ok(Variable {
                name: name.to_owned(),
                scope,
                value,
                kind: kind as i32,
                exists: true,
            });
        }
        Ok(Variable::missing(name, scope))
    }

    fn read(&mut self) -> Result<Snapshot> {
        let mut snapshot = Snapshot::default();
        for scope in [USER, SYSTEM] {
            let (parent, path) = key_for(scope)?;
            let Some(key) = RegistryKey::open(parent, path, KEY_QUERY_VALUE)? else {
                continue;
            };
            for name in key.names()? {
                if let Some((kind, value)) = key.value(&name)? {
                    snapshot.put(Variable {
                        name,
                        value,
                        scope,
                        kind: kind as i32,
                        exists: true,
                    });
                }
            }
        }
        Ok(snapshot)
    }

    fn ensure_writable(&mut self, scopes: &[Scope]) -> Result<()> {
        for &scope in scopes {
            let (parent, path) = key_for(scope)?;
            if RegistryKey::open(parent, path, KEY_QUERY_VALUE | KEY_SET_VALUE)?.is_none()
                && scope == SYSTEM
            {
                return Err(invalid("找不到系统环境变量注册表项。"));
            }
        }
        Ok(())
    }

    fn write(&mut self, value: &Variable) -> Result<()> {
        let (parent, path) = key_for(value.scope)?;
        let existing = RegistryKey::open(parent, path, KEY_QUERY_VALUE | KEY_SET_VALUE)?;
        if existing.is_none() && !value.exists {
            return Ok(());
        }
        let key = match existing {
            Some(key) => key,
            None if value.scope == USER => RegistryKey::create(parent, path)?,
            None => return Err(invalid("找不到系统环境变量注册表项。")),
        };
        if value.exists {
            if !matches!(value.kind as u32, REG_SZ | REG_EXPAND_SZ) || value.value.contains('\0') {
                return Err(invalid("无法写入非字符串环境值。"));
            }
            let data = wide(&value.value);
            check(unsafe {
                RegSetValueExW(
                    key.0,
                    wide(&value.name).as_ptr(),
                    0,
                    value.kind as u32,
                    data.as_ptr().cast(),
                    (data.len() * 2) as u32,
                )
            })?;
        } else {
            key.delete(&value.name)?;
        }
        Ok(())
    }

    fn flush(&mut self, scopes: &[Scope]) -> Result<()> {
        for scope in scopes {
            let (parent, path) = key_for(*scope)?;
            if let Some(key) = RegistryKey::open(parent, path, KEY_QUERY_VALUE)? {
                check(unsafe { RegFlushKey(key.0) })?;
            }
        }
        Ok(())
    }

    fn notify(&mut self) {
        let message = wide("Environment");
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                message.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                1500,
                null_mut(),
            )
        };
    }
}
