use std::path::{Path, PathBuf};

use super::session::Session;
use crate::domain::{
    EXPAND_STRING, Entry, Mode, Result, STRING, SYSTEM, Scope, Snapshot, State, USER, Variable,
};
use crate::engine::{Environment, Store};
use crate::store::{FileStore, read_json, write_json};

pub(super) fn open(root: &Path) -> Result<Session> {
    let mut store = FileStore::open(root)?;
    let file = root.join("mock-environment.json");
    if !file.try_exists()? {
        let rows = [
            ("JAVA_HOME", r"D:\开发工具\jdk-21", USER, STRING),
            ("NODE_ENV", "development", USER, STRING),
            ("HTTP_PROXY", "http://127.0.0.1:7890", USER, STRING),
            ("Path", r"%USERPROFILE%\工具\bin", USER, EXPAND_STRING),
            ("Path", r"C:\Windows\System32;C:\Windows", SYSTEM, STRING),
            ("TEMP", r"%USERPROFILE%\临时目录", USER, EXPAND_STRING),
            ("PROJECT_ROOT", r"D:\项目\工作区", USER, STRING),
            ("LANG", "zh_CN.UTF-8", USER, STRING),
        ]
        .map(|(name, value, scope, kind)| Variable {
            name: name.into(),
            value: value.into(),
            scope,
            kind,
            exists: true,
        });
        write_json(&file, &rows)?;
    }
    if !root.join("state.json").try_exists()? {
        let mut state = State::default();
        state.set_description(USER, "JAVA_HOME", Some("Java 工具链"));
        state.set_description(USER, "LANG", Some("中文输入和显示"));
        let java = state.create_profile("Java 工具链", "示例配置组")?;
        state.save_profile_entry(
            &java,
            None,
            entry("Path", r"D:\开发工具\jdk-21\bin", USER, Mode::Prepend),
        )?;
        state.save_profile_entry(
            &java,
            None,
            entry(
                "JAVA_TOOL_OPTIONS",
                "-Dfile.encoding=UTF-8",
                USER,
                Mode::Set,
            ),
        )?;
        let proxy = state.create_profile("本地代理", "示例配置组")?;
        state.save_profile_entry(
            &proxy,
            None,
            entry("HTTPS_PROXY", "http://127.0.0.1:7890", USER, Mode::Set),
        )?;
        state.create_profile("项目配置", "可用作批量移动目标")?;
        store.save(&state)?;
    }
    Session::open(store, Box::new(DemoEnvironment(file)), true)
}

fn entry(name: &str, value: &str, scope: Scope, mode: Mode) -> Entry {
    Entry {
        name: name.into(),
        value: value.into(),
        scope,
        kind: STRING,
        mode,
        description: None,
    }
}

struct DemoEnvironment(PathBuf);

impl Environment for DemoEnvironment {
    fn read(&mut self) -> Result<Snapshot> {
        let values: Vec<Variable> =
            read_json(&self.0)?.ok_or_else(|| crate::domain::invalid("模拟环境文件不存在。"))?;
        let mut snapshot = Snapshot::default();
        for value in values {
            snapshot.put(value);
        }
        Ok(snapshot)
    }

    fn ensure_writable(&mut self, _: &[Scope]) -> Result<()> {
        Ok(())
    }

    fn write(&mut self, value: &Variable) -> Result<()> {
        let mut snapshot = self.read()?;
        snapshot.put(value.clone());
        write_json(&self.0, &snapshot.values().collect::<Vec<_>>())
    }

    fn notify(&mut self) {}
}
