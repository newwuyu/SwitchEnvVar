//! Setup registers one exact executable. A copied EXE remains portable even
//! when the original machine installation is still present.
use super::registry::RegistryKey;
use crate::desktop::shell::wide;
use crate::domain::invariant_uppercase;
use std::io;
use std::path::Path;
use windows_sys::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, REG_SZ, RegSetKeyValueW,
};

const APPLICATION: &str = r"SOFTWARE\SwitchEnvVar";
const UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\SwitchEnvVar_is1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::desktop) enum Edition {
    Portable,
    Installed,
}

fn registered_value(key: &str, name: &str) -> Option<String> {
    let key = RegistryKey::open(HKEY_LOCAL_MACHINE, key, KEY_QUERY_VALUE).ok()??;
    match key.value(name).ok()?? {
        (REG_SZ, value) if !value.is_empty() => Some(value),
        _ => None,
    }
}

fn matches_registration(exe: &Path, program: &str, dir: &str) -> bool {
    let same = |a: &Path, b: &Path| {
        a.is_absolute()
            && b.is_absolute()
            && a.to_str().zip(b.to_str()).is_some_and(|(a, b)| {
                Path::new(&invariant_uppercase(a)) == Path::new(&invariant_uppercase(b))
            })
    };
    same(exe, Path::new(program)) && exe.parent().is_some_and(|p| same(p, Path::new(dir)))
}

impl Edition {
    pub(in crate::desktop) fn at(exe: &Path) -> Self {
        match (
            registered_value(APPLICATION, "Executable"),
            registered_value(UNINSTALL, "InstallLocation"),
        ) {
            (Some(program), Some(directory)) if matches_registration(exe, &program, &directory) => {
                Self::Installed
            }
            _ => Self::Portable,
        }
    }

    pub(in crate::desktop) fn current() -> Self {
        std::env::current_exe().map_or(Self::Portable, |p| Self::at(&p))
    }

    pub(in crate::desktop) fn label(self) -> &'static str {
        match self {
            Self::Portable => "便携版",
            Self::Installed => "安装版",
        }
    }
}

pub(in crate::desktop) fn require_installed(exe: &Path) -> io::Result<()> {
    if Edition::at(exe) != Edition::Installed {
        return Err(io::Error::other(
            "当前程序未登记为安装版。请手动下载便携包，或运行安装程序。",
        ));
    }
    Ok(())
}

// Update only the existing Windows Apps entry, after a successful handoff.
pub(in crate::desktop) fn record_version(exe: &Path, version: &str) -> io::Result<()> {
    require_installed(exe)?;
    let text = wide(version);
    let code = unsafe {
        RegSetKeyValueW(
            HKEY_LOCAL_MACHINE,
            wide(UNINSTALL).as_ptr(),
            wide("DisplayVersion").as_ptr(),
            REG_SZ,
            text.as_ptr().cast(),
            std::mem::size_of_val(text.as_slice()) as u32,
        )
    };
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registration_is_bound_to_the_machine_path_and_file_name() {
        let exe = Path::new(r"D:\Apps\环境工具\自定义 (1).exe");
        assert!(matches_registration(
            exe,
            r"d:\Apps\环境工具\自定义 (1).EXE",
            r"D:\Apps\环境工具\"
        ));
        assert!(!matches_registration(
            exe,
            r"D:\Apps\环境工具\SwitchEnv.exe",
            r"D:\Apps\环境工具"
        ));
        assert!(!matches_registration(
            exe,
            exe.to_str().unwrap(),
            r"C:\Apps\环境工具"
        ));
        assert!(!matches_registration(
            exe,
            "自定义 (1).exe",
            r"D:\Apps\环境工具"
        ));
        assert!(!matches_registration(exe, "", ""));
    }
}
