//! Classify the single, per-SID login task. Its name alone is not proof of
//! ownership. Never open an old program or use its command line for a new task.
use std::path::{Component, Path, Prefix};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
use windows_sys::Win32::UI::Shell::CommandLineToArgvW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_SETFOREGROUND, MB_YESNO, MessageBoxW,
};

use super::{Document, NAMESPACE, Startup, same_text, same_user, single, text, windows_path};
use crate::desktop::shell::wide;

pub(super) enum Target {
    Here,
    Earlier(Earlier),
}

pub(super) struct Earlier {
    executable: String,
    data: String,
    explicit_data: bool,
}

impl Earlier {
    pub(super) fn safe_to_repair(&self, data: &str) -> bool {
        if self.explicit_data && !same_text(&self.data, data) {
            return false;
        }
        let path = Path::new(&self.executable);
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return false;
        };
        let Prefix::Disk(letter) = prefix.kind() else {
            return false;
        };
        // Disconnected shares, removable drives, access denial and dangling
        // links must not silently transfer ownership of an existing login.
        let drive = [letter as u16, b':' as u16, b'\\' as u16, 0];
        const DRIVE_FIXED: u32 = 3;
        (unsafe { GetDriveTypeW(drive.as_ptr()) == DRIVE_FIXED })
            && std::fs::symlink_metadata(path)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    }

    pub(super) fn prompt(&self, exe: &str, data: &str) -> String {
        let mut message = format!(
            "登录 Windows 时只启动一份 SwitchEnvVar。\n\n原程序\n{}\n\n当前程序\n{exe}",
            self.executable
        );
        if !same_text(&self.data, data) {
            message.push_str(&format!(
                "\n\n原数据目录\n{}\n\n当前数据目录\n{data}",
                self.data
            ));
        }
        message.push_str("\n\n切换只会修改开机自启，不移动配置或删除旧程序。");
        message
    }
}

fn arguments(raw: &str) -> Option<Vec<String>> {
    if raw.contains(['\r', '\n', '\0']) {
        return None;
    }
    let mut count = 0;
    let result =
        unsafe { CommandLineToArgvW(wide(&format!("SwitchEnv.exe {raw}")).as_ptr(), &mut count) };
    if result.is_null() {
        return None;
    }
    // CommandLineToArgvW returns one allocation for the array and the strings.
    let args = unsafe { std::slice::from_raw_parts(result, count as usize) }
        .iter()
        .skip(1)
        .map(|&arg| unsafe { windows::core::PWSTR(arg).to_string() }.ok())
        .collect();
    unsafe { LocalFree(result.cast()) };
    args
}

impl Startup {
    pub(super) fn target(&self, xml: &str) -> Option<Target> {
        let doc = Document::parse(xml).ok()?;
        let task = doc.root_element();
        if !task.has_tag_name((NAMESPACE, "Task")) {
            return None;
        }
        let principal = single(task, "Principals", "Principal")?;
        let trigger = single(task, "Triggers", "LogonTrigger")?;
        let action = single(task, "Actions", "Exec")?;
        if !same_user(text(principal, "UserId"), &self.sid)
            || !same_user(text(trigger, "UserId"), &self.sid)
            || !matches!(
                text(principal, "RunLevel"),
                "LeastPrivilege" | "HighestAvailable" | ""
            )
            || text(principal, "LogonType") != "InteractiveToken"
            || !matches!(text(trigger, "Enabled"), "true" | "1" | "")
        {
            return None;
        }
        let args = arguments(text(action, "Arguments"))?;
        let (sid, custom) = match args.as_slice() {
            [startup, switch, sid] if startup == "--startup" && switch == "--expected-user-sid" => {
                (sid, None)
            }
            [startup, dir, path, switch, sid]
                if startup == "--startup"
                    && dir == "--data-dir"
                    && switch == "--expected-user-sid" =>
            {
                (sid, Some(path))
            }
            _ => return None,
        };
        if !sid.eq_ignore_ascii_case(&self.sid) {
            return None;
        }
        let command = text(action, "Command");
        let exe = Path::new(
            command
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(command),
        );
        if !exe.is_absolute()
            || !exe
                .extension()
                .is_some_and(|v| v.eq_ignore_ascii_case("exe"))
            || exe.components().any(|c| matches!(c, Component::ParentDir))
        {
            return None;
        }
        let directory = exe.parent()?;
        let working = Path::new(text(action, "WorkingDirectory"));
        if !working.is_absolute()
            || !same_text(&windows_path(working).ok()?, &windows_path(directory).ok()?)
        {
            return None;
        }
        let executable = windows_path(exe).ok()?;
        let data = match custom {
            Some(path) if Path::new(path).is_absolute() => windows_path(Path::new(path)).ok()?,
            Some(_) => return None,
            None => windows_path(&directory.join("data")).ok()?,
        };
        if same_text(&executable, &self.executable) && same_text(&data, &self.data) {
            return Some(Target::Here);
        }
        // Only the known Rust and C# descriptions authorize a change of target.
        let info = task
            .children()
            .find(|n| n.has_tag_name((NAMESPACE, "RegistrationInfo")))?;
        if !matches!(
            text(info, "Description"),
            "SwitchEnvVar 登录后驻留托盘，启动权限由应用设置决定。"
                | "SwitchEnv：当前账号登录后以管理员权限驻留托盘。"
        ) {
            return None;
        }
        Some(Target::Earlier(Earlier {
            executable,
            data,
            explicit_data: custom.is_some(),
        }))
    }
}

pub(super) fn confirm_installation(message: &str) -> bool {
    let question = wide(&format!("{message}\n\n将开机自启切换到当前安装吗？"));
    unsafe {
        MessageBoxW(
            null_mut(),
            question.as_ptr(),
            wide("SwitchEnvVar · 切换开机自启").as_ptr(),
            MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2 | MB_SETFOREGROUND,
        ) == IDYES
    }
}
