use std::mem::ManuallyDrop;
use std::path::Path;

use roxmltree::{Document, Node};
use sha2::{Digest, Sha256};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::System::TaskScheduler::{
    ITaskFolder, ITaskService, TASK_CREATE, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN,
    TASK_UPDATE, TaskScheduler,
};
use windows::Win32::System::Variant::{VARIANT, VT_BSTR, VariantClear};
use windows::core::BSTR;
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ,
};

use super::bootstrap::{elevated, quote, same_user};
use super::registry::{LEGACY_RUN, RegistryKey};
use crate::domain::{Result, invalid, invariant_uppercase};

mod ownership;
use ownership::Target;

const NAMESPACE: &str = "http://schemas.microsoft.com/windows/2004/02/mit/task";

pub(in crate::desktop) struct LoginChange {
    pub enabled: bool,
    pub question: Option<String>,
    pub repair: bool,
    revision: String,
}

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
    pub(in crate::desktop) fn new(executable: &Path, data: &Path, sid: String) -> Result<Self> {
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

    fn plan(&self, previous: Option<&(bool, String)>, enabled: bool) -> Result<LoginChange> {
        let mut question = None;
        let mut repair = false;
        if let Some((_, xml)) = previous {
            match self.target(xml) {
                Some(Target::Here) => {}
                Some(Target::Earlier(old)) if enabled => {
                    if old.safe_to_repair(&self.data) {
                        repair = true;
                    } else {
                        question = Some(old.prompt(&self.executable, &self.data));
                    }
                }
                Some(Target::Earlier(_)) => {
                    return Err(invalid("自启指向另一份程序，原任务已保留。"));
                }
                None => {
                    return Err(invalid(
                        "无法确认同名登录任务属于当前账号的 SwitchEnvVar，已保留原任务。请在任务计划程序中核对操作和登录账号。",
                    ));
                }
            }
        }
        // Do not carry the old task definition over the UAC boundary. Re-read
        // and compare it (including file availability) before changing anything.
        let revision = hex::encode(Sha256::digest(serde_json::to_vec(&(
            &self.executable,
            &self.data,
            enabled,
            previous,
            repair,
            &question,
        ))?));
        Ok(LoginChange {
            enabled,
            question,
            repair,
            revision,
        })
    }

    pub(in crate::desktop) fn propose(&self, enabled: bool) -> Result<LoginChange> {
        let (_apartment, folder) = open_folder()?;
        self.plan(read(&folder, &self.name)?.as_ref(), enabled)
    }

    pub(in crate::desktop) fn apply(&self, change: &LoginChange) -> Result<()> {
        if elevated() {
            return self.apply_verified(change.enabled, &change.revision);
        }
        super::bootstrap::run_action(
            &std::env::current_exe()?,
            &[
                "--manage-login".into(),
                self.sid.clone(),
                self.data.clone(),
                change.enabled.to_string(),
                change.revision.clone(),
            ],
            "未能修改登录任务。原任务或程序路径可能已变化，请刷新后重试。",
        )?;
        if self.enabled()? != change.enabled {
            return Err(invalid("登录任务状态与请求不符。"));
        }
        Ok(())
    }

    pub(super) fn apply_verified(&self, enabled: bool, revision: &str) -> Result<()> {
        if !elevated() {
            return Err(invalid("修改登录任务需要管理员权限。"));
        }
        let (_apartment, folder) = open_folder()?;
        let previous = read(&folder, &self.name)?;
        if self.plan(previous.as_ref(), enabled)?.revision != revision {
            return Err(invalid(
                "登录任务或程序位置已变化，已取消本次操作。请重新确认。",
            ));
        }
        if enabled {
            let mode = if previous.is_some() {
                TASK_UPDATE.0
            } else {
                TASK_CREATE.0
            };
            self.register_mode(&folder, &self.xml(), mode)?;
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

    // Setup is non-interactive unless the wizard explicitly allows a question.
    // A disabled task, another product's task or a different user is left alone.
    pub(super) fn reconcile_installation(&self, interactive: bool) -> Result<()> {
        let (_apartment, folder) = open_folder()?;
        let previous = read(&folder, &self.name)?;
        if previous.is_none() {
            // Only the exact legacy Run command owned by this copy can be migrated.
            return self.migrate(None).map(drop);
        }
        let Some((true, xml)) = &previous else {
            return Ok(());
        };
        if self.matches(xml) {
            return Ok(());
        }
        let Ok(change) = self.plan(previous.as_ref(), true) else {
            return Ok(());
        };
        if let Some(message) = &change.question
            && (!interactive || !ownership::confirm_installation(message))
        {
            return Ok(());
        }
        self.apply(&change)
    }

    /// Changing an existing login task is part of the in-place handoff. If
    /// Explorer cannot start the ordinary desktop, retain the old task for rollback.
    pub(super) fn migrate_and_launch(&self, launch: impl FnOnce() -> Result<()>) -> Result<()> {
        let (_apartment, folder) = open_folder()?;
        let old = read(&folder, &self.name)?;
        let migrated = self.migrate(old.as_ref())?;
        let installed = if migrated {
            read(&folder, &self.name)?
        } else {
            None
        };
        let result = launch();
        if result.is_err()
            && let Some((true, xml)) = old
            && let Some((true, ref current)) = installed
            && self.matches(current)
            && read(&folder, &self.name)? == installed
        {
            self.register_mode(&folder, &xml, TASK_UPDATE.0)?;
        }
        result
    }

    pub(super) fn migrate_legacy(&self) -> Result<()> {
        let (_apartment, folder) = open_folder()?;
        self.migrate(read(&folder, &self.name)?.as_ref()).map(drop)
    }

    fn migrate(&self, previous: Option<&(bool, String)>) -> Result<bool> {
        // An ordinary launch never prompts or takes over a live second copy.
        if matches!(previous, Some((false, _))) {
            return Ok(false);
        }
        if elevated()
            && matches!(previous, Some((true, _)))
            && super::installation::Edition::at(Path::new(&self.executable))
                == super::installation::Edition::Installed
            && let Ok(change) = self.plan(previous, true)
            && change.repair
        {
            self.apply(&change)?;
            return Ok(true);
        }
        if let Some((true, xml)) = previous
            && self.matches(xml)
            && xml.contains("HighestAvailable")
        {
            if !elevated() {
                return Err(invalid(
                    "旧登录任务仍以管理员身份启动，请在设置中重新设置开机自启。",
                ));
            }
            self.apply(&self.plan(previous, true)?)?;
            return Ok(true);
        }
        let Some(key) = RegistryKey::open(HKEY_CURRENT_USER, LEGACY_RUN, KEY_QUERY_VALUE)? else {
            return Ok(false);
        };
        if !self.owns_legacy(&key)? {
            return Ok(false);
        }
        if previous.is_some_and(|(_, xml)| !self.matches(xml)) {
            return Err(invalid("旧 Run 登录项仍保留，已有登录任务属于其他目录。"));
        }
        if !elevated() {
            return Err(invalid(
                "检测到旧登录项，请在设置中开启开机自启以完成升级。",
            ));
        }
        self.apply(&self.plan(previous, true)?)?;
        Ok(true)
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
        self.register_mode(folder, xml, TASK_CREATE_OR_UPDATE.0)
    }

    fn register_mode(&self, folder: &ITaskFolder, xml: &str, mode: i32) -> Result<()> {
        let account = StringVariant::new(&self.sid);
        let permissions = StringVariant::new(&format!(
            "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;{})",
            self.sid
        ));
        unsafe {
            folder.RegisterTask(
                &BSTR::from(self.name.as_str()),
                &BSTR::from(xml),
                mode,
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
        matches!(self.target(xml), Some(Target::Here))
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
    let mut groups = parent
        .children()
        .filter(|node| node.has_tag_name((NAMESPACE, container)));
    let group = groups.next()?;
    if groups.next().is_some() {
        return None;
    }
    let mut nodes = group.children().filter(Node::is_element);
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
    fn ownership_requires_the_original_task_contract() -> Result<()> {
        let sid = "S-1-5-21-123".to_owned();
        let current = Startup::new(
            Path::new(r"C:\Now\SwitchEnv.exe"),
            Path::new(r"C:\Now\data"),
            sid.clone(),
        )?;
        let old = Startup::new(
            Path::new(r"C:\Old\旧程序.exe"),
            Path::new(r"C:\Old\data"),
            sid,
        )?;
        let xml = old.xml();
        let legacy = xml
            .replace(
                "SwitchEnvVar 登录后驻留托盘，启动权限由应用设置决定。",
                "SwitchEnv：当前账号登录后以管理员权限驻留托盘。",
            )
            .replace("LeastPrivilege", "HighestAvailable");
        assert!(matches!(current.target(&legacy), Some(Target::Earlier(_))));
        assert!(current.matches(&current.xml().replace("\"S-1-5-21-123\"", "S-1-5-21-123")));
        for bad in [
            xml.replace("SwitchEnvVar 登录后", "Unknown "),
            xml.replace("--startup", "--startup --hidden-payload"),
            xml.replace("--expected-user-sid", "--different-owner"),
            xml.replace("S-1-5-21-123", "S-1-5-21-124"),
            xml.replace("InteractiveToken", "Password"),
            xml.replace(
                "</Actions>",
                "<Exec><Command>other.exe</Command></Exec></Actions>",
            ),
            xml.replace("</Triggers>", "<TimeTrigger/></Triggers>"),
            xml.replace("<WorkingDirectory>C:", "<WorkingDirectory>D:"),
            xml.replace(
                "<Enabled>true</Enabled><UserId>",
                "<Enabled>false</Enabled><UserId>",
            ),
            xml.replace("旧程序.exe", "other.cmd"),
            String::from("invalid"),
        ] {
            assert!(current.plan(Some(&(true, bad)), true).is_err());
        }
        Ok(())
    }

    #[test]
    fn different_explicit_data_directory_always_needs_confirmation() -> Result<()> {
        let sid = "S-1-5-21-123".to_owned();
        let exe = Path::new(r"C:\Old\SwitchEnv.exe");
        let current = Startup::new(exe, Path::new(r"C:\Old\data"), sid.clone())?;
        let old = Startup::new(exe, Path::new(r"D:\自定义目录"), sid)?;
        let stored = (true, old.xml());
        let change = current.plan(Some(&stored), true)?;
        assert!(!change.repair);
        let question = change.question.unwrap();
        assert!(question.contains(&old.data) && question.contains(&current.data));
        assert!(!current.migrate(Some(&(false, old.xml())))?);
        Ok(())
    }

    #[test]
    fn old_startup_uses_both_paths_until_the_old_executable_is_removed() -> Result<()> {
        let root = std::env::temp_dir().join(format!("switchenv-login-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root)?;
        let old_path = root.join("便携版 (1).exe");
        let new_path = root.join("安装版").join("SwitchEnv.exe");
        let sid = "S-1-5-21-123".to_owned();
        let old = Startup::new(&old_path, &root.join("data"), sid.clone())?;
        let current = Startup::new(&new_path, &root.join("安装版\\data"), sid)?;
        let task = (true, old.xml());
        assert!(!current.matches(&task.1));
        std::fs::write(&old_path, b"fixture")?;
        let prompt = current.plan(Some(&task), true)?;
        let message = prompt.question.as_ref().unwrap();
        assert!(message.contains(&old.executable) && message.contains(&current.executable));
        assert!(current.plan(Some(&task), false).is_err());
        std::fs::remove_file(&old_path)?;
        let repair = current.plan(Some(&task), true)?;
        assert!(repair.question.is_none() && repair.repair);
        assert_ne!(prompt.revision, repair.revision);
        std::fs::remove_dir(root)?;
        Ok(())
    }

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
