use std::mem::ManuallyDrop;
use std::path::Path;

use roxmltree::{Document, Node};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::System::TaskScheduler::{
    ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN, TaskScheduler,
};
use windows::Win32::System::Variant::{VARIANT, VT_BSTR, VariantClear};
use windows::core::BSTR;
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ,
};

use super::bootstrap::{elevated, quote, same_user};
use super::registry::{LEGACY_RUN, RegistryKey};
use crate::domain::{Result, invalid, invariant_uppercase};

const NAMESPACE: &str = "http://schemas.microsoft.com/windows/2004/02/mit/task";

pub(in crate::desktop) struct Startup {
    sid: String,
    name: String,
    executable: String,
    working_directory: String,
    args: String,
    legacy_command: String,
    data: String,
}

impl Startup {
    pub(super) fn new(executable: &Path, data: &Path, sid: String) -> Result<Self> {
        let directory = executable
            .parent()
            .ok_or_else(|| invalid("找不到程序目录。"))?;
        let working_directory = windows_path(directory)?;
        let program = windows_path(executable)?;
        let data = windows_path(data)?;
        let adjacent = windows_path(&directory.join("data"))?;
        let mut legacy_args = "--startup".to_owned();
        if !same_text(&adjacent, &data) {
            legacy_args.push_str(&format!(" --data-dir {}", quote(&data)?));
        }
        Ok(Self {
            name: format!("SwitchEnv.Startup.{sid}"),
            args: format!("{legacy_args} --expected-user-sid {}", quote(&sid)?),
            data,
            legacy_command: format!("{} {legacy_args}", quote(&program)?),
            sid,
            executable: program,
            working_directory,
        })
    }

    pub(in crate::desktop) fn enabled(&self) -> Result<bool> {
        let (_apartment, folder) = open_folder()?;
        Ok(read(&folder, &self.name)?.is_some_and(|(enabled, xml)| enabled && self.matches(&xml)))
    }

    pub(in crate::desktop) fn set_enabled(&self, enabled: bool) -> Result<()> {
        if !elevated() {
            super::bootstrap::run_action(
                &std::env::current_exe()?,
                &[
                    "--manage-login".into(),
                    self.sid.clone(),
                    self.data.clone(),
                    enabled.to_string(),
                ],
                "未能修改登录任务，请检查当前账号和程序路径。",
            )?;
            if self.enabled()? != enabled {
                return Err(invalid("登录任务状态与请求不符。"));
            }
            return Ok(());
        }
        let (_apartment, folder) = open_folder()?;
        let previous = read(&folder, &self.name)?;
        if previous.as_ref().is_some_and(|(_, xml)| !self.matches(xml)) {
            return Err(invalid("已有登录任务不属于当前安装，请先核对原程序路径。"));
        }
        if enabled {
            self.register(&folder, &self.xml())?;
        } else if previous.is_some() {
            delete(&folder, &self.name)?;
        }
        if let Err(error) = self.remove_legacy() {
            let restored = match previous {
                Some((_, xml)) => self.register(&folder, &xml),
                None if enabled => delete(&folder, &self.name),
                None => Ok(()),
            };
            if let Err(rollback) = restored {
                return Err(invalid(format!(
                    "清理旧登录项失败，恢复任务也失败。请核对 {}。\n{error}\n{rollback}",
                    self.name
                )));
            }
            return Err(error);
        }
        Ok(())
    }

    /// Changing an existing login task is part of the in-place handoff. If
    /// Explorer cannot start the ordinary desktop, retain the old task for rollback.
    pub(super) fn migrate_and_launch(&self, launch: impl FnOnce() -> Result<()>) -> Result<()> {
        let (_apartment, folder) = open_folder()?;
        let old = read(&folder, &self.name)?.and_then(|(enabled, xml)| {
            (enabled && self.matches(&xml) && xml.contains("HighestAvailable")).then_some(xml)
        });
        self.migrate_legacy()?;
        let result = launch();
        if result.is_err()
            && let Some(xml) = old
            && let Some((true, current)) = read(&folder, &self.name)?
            && self.matches(&current)
            && !current.contains("HighestAvailable")
        {
            self.register(&folder, &xml)?;
        }
        result
    }

    pub(super) fn migrate_legacy(&self) -> Result<()> {
        let (_apartment, folder) = open_folder()?;
        if let Some((true, xml)) = read(&folder, &self.name)?
            && self.matches(&xml)
            && xml.contains("HighestAvailable")
        {
            if !elevated() {
                return Err(invalid(
                    "旧登录任务仍以管理员身份启动，请在设置中重新设置开机自启。",
                ));
            }
            return self.set_enabled(true);
        }
        let Some(key) = RegistryKey::open(HKEY_CURRENT_USER, LEGACY_RUN, KEY_QUERY_VALUE)? else {
            return Ok(());
        };
        if !self.owns_legacy(&key)? {
            return Ok(());
        }
        let (_apartment, folder) = open_folder()?;
        if read(&folder, &self.name)?.is_some_and(|(_, xml)| !self.matches(&xml)) {
            return Err(invalid("旧 Run 登录项仍保留，已有登录任务属于其他目录。"));
        }
        if !elevated() {
            return Err(invalid(
                "检测到旧登录项，请在设置中开启开机自启以完成升级。",
            ));
        }
        self.set_enabled(true)
    }

    fn owns_legacy(&self, key: &RegistryKey) -> Result<bool> {
        Ok(key.value("SwitchEnv")?.is_some_and(|(kind, value)| {
            matches!(kind, REG_SZ | REG_EXPAND_SZ) && same_text(&value, &self.legacy_command)
        }))
    }

    fn remove_legacy(&self) -> Result<()> {
        let Some(read) = RegistryKey::open(HKEY_CURRENT_USER, LEGACY_RUN, KEY_QUERY_VALUE)? else {
            return Ok(());
        };
        if self.owns_legacy(&read)?
            && let Some(write) = RegistryKey::open(
                HKEY_CURRENT_USER,
                LEGACY_RUN,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
            )?
            && self.owns_legacy(&write)?
        {
            write.delete("SwitchEnv")?;
        }
        Ok(())
    }

    fn register(&self, folder: &ITaskFolder, xml: &str) -> Result<()> {
        let account = StringVariant::new(&self.sid);
        let permissions = StringVariant::new(&format!(
            "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;{})",
            self.sid
        ));
        unsafe {
            folder.RegisterTask(
                &BSTR::from(self.name.as_str()),
                &BSTR::from(xml),
                TASK_CREATE_OR_UPDATE.0,
                &account.0,
                &VARIANT::default(),
                TASK_LOGON_INTERACTIVE_TOKEN,
                &permissions.0,
            )
        }
        .map_err(com_error)?;
        Ok(())
    }

    fn matches(&self, xml: &str) -> bool {
        let Ok(doc) = Document::parse(xml) else {
            return false;
        };
        let task = doc.root_element();
        let Some(principal) = single(task, "Principals", "Principal") else {
            return false;
        };
        let Some(trigger) = single(task, "Triggers", "LogonTrigger") else {
            return false;
        };
        let Some(action) = single(task, "Actions", "Exec") else {
            return false;
        };
        same_user(text(principal, "UserId"), &self.sid)
            && same_user(text(trigger, "UserId"), &self.sid)
            && matches!(
                text(principal, "RunLevel"),
                "LeastPrivilege" | "HighestAvailable" | ""
            )
            && text(principal, "LogonType") == "InteractiveToken"
            && text(trigger, "Enabled") != "false"
            && same_text(text(action, "Command"), &self.executable)
            && same_text(text(action, "Arguments"), &self.args)
            && same_text(text(action, "WorkingDirectory"), &self.working_directory)
    }

    fn xml(&self) -> String {
        let sid = escape(&self.sid);
        let executable = escape(&self.executable);
        let args = escape(&self.args);
        let cwd = escape(&self.working_directory);
        format!(
            concat!(
                r#"<Task version="1.2" xmlns="{ns}">"#,
                "<RegistrationInfo><Description>SwitchEnvVar 登录后驻留托盘，启动权限由应用设置决定。</Description></RegistrationInfo>",
                "<Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{sid}</UserId><Delay>PT5S</Delay></LogonTrigger></Triggers>",
                r#"<Principals><Principal id="Owner"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>"#,
                "<Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>",
                "<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><StartWhenAvailable>true</StartWhenAvailable>",
                "<AllowStartOnDemand>true</AllowStartOnDemand><Enabled>true</Enabled><ExecutionTimeLimit>PT0S</ExecutionTimeLimit></Settings>",
                r#"<Actions Context="Owner"><Exec><Command>{exe}</Command><Arguments>{args}</Arguments><WorkingDirectory>{cwd}</WorkingDirectory></Exec></Actions></Task>"#
            ),
            ns = NAMESPACE,
            sid = sid,
            exe = executable,
            args = args,
            cwd = cwd
        )
    }
}

fn windows_path(path: &Path) -> Result<String> {
    let normal: std::path::PathBuf = std::path::absolute(path)?.components().collect();
    let text = normal
        .to_str()
        .ok_or_else(|| invalid("自启路径包含无效 Unicode。"))?;
    if text.contains(['"', '\0', '\r', '\n']) {
        return Err(invalid("自启路径包含无效字符。"));
    }
    Ok(text.into())
}

fn same_text(a: &str, b: &str) -> bool {
    invariant_uppercase(a) == invariant_uppercase(b)
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn single<'a, 'i>(parent: Node<'a, 'i>, container: &str, child: &str) -> Option<Node<'a, 'i>> {
    let mut nodes = parent
        .children()
        .find(|node| node.has_tag_name((NAMESPACE, container)))?
        .children()
        .filter(Node::is_element);
    let node = nodes.next()?;
    (nodes.next().is_none() && node.has_tag_name((NAMESPACE, child))).then_some(node)
}

fn text<'a>(parent: Node<'a, '_>, name: &str) -> &'a str {
    parent
        .children()
        .find(|node| node.has_tag_name((NAMESPACE, name)))
        .and_then(|node| node.text())
        .unwrap_or_default()
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn open_folder() -> Result<(Apartment, ITaskFolder)> {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .map_err(com_error)?;
    let apartment = Apartment;
    let service: ITaskService =
        unsafe { CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER) }
            .map_err(com_error)?;
    let empty = VARIANT::default();
    unsafe { service.Connect(&empty, &empty, &empty, &empty) }.map_err(com_error)?;
    let folder = unsafe { service.GetFolder(&BSTR::from("\\")) }.map_err(com_error)?;
    Ok((apartment, folder))
}

fn com_error(error: windows::core::Error) -> crate::domain::Error {
    invalid(format!("任务计划程序：{error}"))
}

fn missing(error: &windows::core::Error) -> bool {
    matches!(error.code().0 as u32, 0x80070002 | 0x80070003)
}

fn read(folder: &ITaskFolder, name: &str) -> Result<Option<(bool, String)>> {
    let task = match unsafe { folder.GetTask(&BSTR::from(name)) } {
        Ok(task) => task,
        Err(error) if missing(&error) => return Ok(None),
        Err(error) => return Err(com_error(error)),
    };
    Ok(Some((
        unsafe { task.Enabled() }.map_err(com_error)?.0 != 0,
        unsafe { task.Xml() }.map_err(com_error)?.to_string(),
    )))
}

fn delete(folder: &ITaskFolder, name: &str) -> Result<()> {
    match unsafe { folder.DeleteTask(&BSTR::from(name), 0) } {
        Ok(()) => Ok(()),
        Err(error) if missing(&error) => Ok(()),
        Err(error) => Err(com_error(error)),
    }
}

struct StringVariant(VARIANT);

impl StringVariant {
    fn new(value: &str) -> Self {
        let mut data = VARIANT::default();
        unsafe {
            let inner = &mut *data.Anonymous.Anonymous;
            inner.vt = VT_BSTR;
            inner.Anonymous.bstrVal = ManuallyDrop::new(BSTR::from(value));
        }
        Self(data)
    }
}

impl Drop for StringVariant {
    fn drop(&mut self) {
        let _ = unsafe { VariantClear(&mut self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_login_task_follows_the_actual_executable_path() -> Result<()> {
        let root = Path::new(r"C:\Apps\工具");
        let task =
            |name: &str| Startup::new(&root.join(name), &root.join("data"), "S-1-5-21-123".into());
        let standard = task("SwitchEnv.exe")?;
        for name in [
            "SwitchEnvVar-update-windows-x64.exe",
            "开发工具 & Java (1).EXE",
        ] {
            let original = task(name)?;
            let xml = original.xml();
            assert!(task(name)?.matches(&xml));
            assert!(!standard.matches(&xml));
        }
        Ok(())
    }

    #[test]
    fn task_xml_uses_the_legacy_launch_contract_including_unicode_and_root_paths() -> Result<()> {
        let task = Startup::new(
            Path::new(r"C:\App & 工具\SwitchEnv.exe"),
            Path::new(r"D:\"),
            "S-1-5-21-123".into(),
        )?;
        assert_eq!(task.name, "SwitchEnv.Startup.S-1-5-21-123");
        assert_eq!(
            task.args,
            r#"--startup --data-dir "D:\\" --expected-user-sid "S-1-5-21-123""#
        );
        assert!(task.matches(&task.xml()));
        assert!(task.xml().contains("<RunLevel>LeastPrivilege</RunLevel>"));
        assert!(task.matches(&task.xml().replace("LeastPrivilege", "HighestAvailable")));
        assert!(!task.matches(&task.xml().replace("LeastPrivilege", "Unknown")));
        assert!(!task.matches(&task.xml().replace("SwitchEnv.exe", "elsewhere.exe")));
        assert!(task.xml().contains("<Delay>PT5S</Delay>"));
        let adjacent = Startup::new(
            Path::new(r"C:\App & 工具\SwitchEnv.exe"),
            Path::new(r"C:\App & 工具\data"),
            task.sid,
        )?;
        assert_eq!(
            adjacent.args,
            r#"--startup --expected-user-sid "S-1-5-21-123""#
        );
        Ok(())
    }
}
