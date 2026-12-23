use std::fs;
use std::path::{Path, PathBuf};

use cpui::accesskit::Role;
use cpui::{App, Context, FrameOutput, Offscreen, Shortcut, Theme};

use super::*;
use crate::engine::Store;
use crate::store::FileStore;

struct TestApp(Workspace);

impl App for TestApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.0.ui(ui, true);
    }
}

struct Harness {
    directory: PathBuf,
    app: TestApp,
    context: Context,
    target: Offscreen,
}

impl Harness {
    fn new() -> Self {
        let directory =
            std::env::temp_dir().join(format!("switchenv-workflow-{}", uuid::Uuid::new_v4()));
        let workspace = Workspace::new(super::super::demo::open(&directory).unwrap());
        let mut harness = Self {
            directory,
            app: TestApp(workspace),
            context: Context::new(Theme {
                motion: 0.0,
                ..Theme::light()
            }),
            target: Offscreen::new(1080., 630., 1.).unwrap(),
        };
        harness.frame();
        harness
    }

    fn frame(&mut self) -> FrameOutput {
        self.context.frame(&mut self.target, &mut self.app)
    }

    fn button(&mut self, title: &str) -> FrameOutput {
        self.click(title, |role| matches!(role, Role::Button | Role::MenuItem))
    }

    fn click(&mut self, title: &str, accepts: impl Fn(Role) -> bool) -> FrameOutput {
        let nodes = self.context.accessibility().nodes;
        let bounds = nodes
            .iter()
            .map(|(_, node)| node)
            .find(|node| accepts(node.role()) && node.label() == Some(title))
            .unwrap_or_else(|| {
                panic!(
                    "No button {title}. Buttons: {:?}",
                    nodes
                        .iter()
                        .filter(|(_, node)| node.role() == Role::Button)
                        .map(|(_, node)| node.label())
                        .collect::<Vec<_>>()
                )
            })
            .bounds()
            .unwrap();
        self.context.input.pointer = Some((
            ((bounds.x0 + bounds.x1) / 2.) as f32,
            ((bounds.y0 + bounds.y1) / 2.) as f32,
        ));
        (self.context.input.pressed, self.context.input.down) = (true, true);
        self.frame();
        (self.context.input.released, self.context.input.down) = (true, false);
        self.frame()
    }

    fn type_text(&mut self, text: &str) {
        self.context.input.text.push_str(text);
        self.frame();
    }

    fn choose_file(&mut self, outcome: FrameOutput, path: &Path) {
        let (id, _) = outcome.file_dialog.expect("native chooser request");
        self.context.input.file_dialog = Some((id, vec![path.to_owned()]));
        self.frame();
    }

    fn choose_export(&mut self, labels: &[&str]) -> FrameOutput {
        let open = self.button("导出");
        assert!(open.file_dialog.is_none());
        self.frame();
        assert!(self.disabled(Role::Button, "导出所选"));
        for label in labels {
            self.click(label, |role| role == Role::CheckBox);
            self.frame();
        }
        assert!(!self.disabled(Role::Button, "导出所选"));
        self.button("导出所选")
    }

    fn persisted(&self) -> crate::domain::State {
        FileStore::open(&self.directory).unwrap().load().unwrap()
    }

    fn has_control(&self, role: Role, label: &str) -> bool {
        self.context
            .accessibility()
            .nodes
            .iter()
            .any(|(_, node)| node.role() == role && node.label() == Some(label))
    }

    fn disabled(&self, role: Role, label: &str) -> bool {
        self.context
            .accessibility()
            .nodes
            .iter()
            .find(|(_, node)| node.role() == role && node.label() == Some(label))
            .unwrap_or_else(|| panic!("Missing {label}"))
            .1
            .is_disabled()
    }

    fn finish_commit(&mut self) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while self.app.0.busy() {
            assert!(std::time::Instant::now() < deadline, "commit timed out");
            self.app.0.poll_commit();
            std::thread::yield_now();
        }
        self.frame();
    }

    fn displays(&self, text: &str) -> bool {
        self.context.accessibility().nodes.iter().any(|(_, node)| {
            node.label()
                .into_iter()
                .chain(node.value())
                .any(|label| label.contains(text))
        })
    }

    fn assert_button_visible(&self, label: &str) {
        let snapshot = self.target.snapshot();
        let bounds = self
            .context
            .accessibility()
            .nodes
            .into_iter()
            .find(|(_, node)| node.role() == Role::Button && node.label() == Some(label))
            .and_then(|(_, node)| node.bounds())
            .unwrap_or_else(|| panic!("Missing {label}"));
        assert!(
            bounds.x0 >= 0.
                && bounds.y0 >= 0.
                && bounds.x1 <= f64::from(snapshot.width)
                && bounds.y1 <= f64::from(snapshot.height)
                && bounds.width() > 0.
                && bounds.height() > 0.,
            "{label} {bounds:?}"
        );
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

#[cfg(feature = "windows-integration")]
#[test]
#[ignore = "requires disposable GitHub Windows runner and the installer's isolated task"]
fn hosted_startup_transfer_cancel_then_confirm() {
    use crate::desktop::native::{Startup, installation};
    assert_eq!(std::env::var("GITHUB_ACTIONS").unwrap(), "true");
    assert_eq!(
        std::env::var("RUNNER_ENVIRONMENT").unwrap(),
        "github-hosted"
    );
    assert!(super::admin_token());
    let base = PathBuf::from(std::env::var_os("RUNNER_TEMP").unwrap())
        .canonicalize()
        .unwrap();
    let root = PathBuf::from(std::env::var_os("SWITCHENV_TASK_TEST_ROOT").unwrap());
    assert_eq!(root.canonicalize().unwrap().parent(), Some(base.as_path()));
    assert!(
        root.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("SwitchEnvVar-QA-")
    );
    let dir = root.join("自定义位置").join("SwitchEnvVar");
    let exe = dir.join("开发环境 (1).exe");
    let old = root.join("portable").join("SwitchEnv.exe");
    installation::require_installed(&exe).unwrap();
    let sid = crate::desktop::windows_sid().unwrap();
    let portable = Startup::new(&old, &old.parent().unwrap().join("data"), sid.clone()).unwrap();
    let installed = Startup::new(&exe, &dir.join("data"), sid).unwrap();
    assert!(portable.enabled().unwrap());
    let mut h = Harness::new();
    h.target = Offscreen::new(880., 480., 1.).unwrap();
    h.app.0.session.demo = false;
    h.app.0.enable_startup_controls(installed, Ok(()));
    h.app.0.page = Page::Settings;
    h.frame();
    let before = h
        .app
        .0
        .login_startup
        .as_ref()
        .unwrap()
        .0
        .propose(true)
        .unwrap();
    for confirm in [false, true] {
        h.click("开机自启", |role| role == Role::Switch);
        h.frame();
        assert!(h.displays("切换开机自启"), "{}", h.app.0.settings_status);
        assert!(h.displays(&old.to_string_lossy()) && h.displays(&exe.to_string_lossy()));
        h.assert_button_visible("取消");
        h.assert_button_visible("切换到当前程序");
        h.button(if confirm {
            "切换到当前程序"
        } else {
            "取消"
        });
        h.frame();
        assert_eq!(portable.enabled().unwrap(), !confirm);
        assert_eq!(
            h.app.0.login_startup.as_ref().unwrap().1,
            Some(confirm),
            "{}",
            h.app.0.settings_status
        );
    }
    // Reusing the original confirmation after a change must be rejected.
    let installed = &h.app.0.login_startup.as_ref().unwrap().0;
    assert!(installed.apply(&before).is_err());
    assert!(installed.enabled().unwrap());
    assert!(old.is_file());
}

#[cfg(feature = "windows-integration")]
#[test]
fn settings_consolidate_startup_help_and_signed_updates() {
    let mut harness = Harness::new();
    harness.target = Offscreen::new(880., 480., 1.).unwrap();
    harness.frame();
    assert!(harness.displays(&format!("v{}", crate::desktop::VERSION)));
    assert!(!harness.has_control(Role::Button, "使用帮助"));
    harness.click("设置", |r| r == Role::Link);
    harness.frame();
    assert!(harness.displays("开机自启"));
    assert!(harness.displays("始终以管理员身份运行"));
    harness.button("使用帮助");
    harness.frame();
    assert!(!harness.has_control(Role::Button, "检查更新"));
    harness.button("关闭");
    harness.frame();

    let (wake, completion) = std::sync::mpsc::channel();
    harness.app.0.updates = Some(crate::desktop::updates::mock_available_check(
        cpui::Waker::new(move || {
            let _ = wake.send(());
        }),
        crate::desktop::native::installation::Edition::Installed,
    ));
    harness.frame();
    harness.button("检查更新");
    completion
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    harness.app.0.receive_update_result();
    harness.frame();
    assert!(harness.has_control(Role::Button, "打开 GitHub 发布页"));
    harness.assert_button_visible("下载并安装");
    assert!(harness.has_control(Role::Link, "设置 · 有新版本"));
}

#[cfg(feature = "windows-integration")]
#[test]
fn portable_shows_manual_downloads_without_preflight_or_install() {
    let mut h = Harness::new();
    h.target = Offscreen::new(880., 480., 1.).unwrap();
    let (wake, completion) = std::sync::mpsc::channel();
    h.app.0.enable_updates(h.directory.clone());
    h.app.0.updates = Some(crate::desktop::updates::mock_available_check(
        cpui::Waker::new(move || {
            let _ = wake.send(());
        }),
        crate::desktop::native::installation::Edition::Portable,
    ));
    h.frame();
    h.click("设置", |r| r == Role::Link);
    h.frame();
    assert!(h.displays("便携版"));
    h.button("检查更新");
    completion
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    assert!(!h.app.0.receive_update_result());
    h.frame();
    h.assert_button_visible("前往下载");
    h.assert_button_visible("下载安装版");
    assert!(!h.has_control(Role::Button, "下载并安装"));
    assert!(!h.displays("本机暂时无法自动安装"));
    assert!(!h.directory.join(".switchenv-update").exists());
}

#[test]
fn group_creation_and_path_editor_write_the_definition_before_applying_it() {
    let mut h = Harness::new();
    h.context.input.shortcuts.push(Shortcut::command('n'));
    h.frame();
    h.frame();
    h.button("创建配置组");
    h.frame();
    assert_eq!(h.persisted().profiles.last().unwrap().name, "新配置组");

    h.button("添加变量");
    h.frame();
    h.type_text("Path");
    h.button("逐项编辑列表");
    h.frame();
    h.type_text(r"C:\PathExample;D:\Tools;C:\pathexample\");
    h.button("添加");
    h.button("保序去重");
    h.button("保存列表");
    h.frame();
    h.button("保存");
    h.frame();
    let state = h.persisted();
    let definition = &state.profiles.last().unwrap().entries;
    assert_eq!(definition[0].name, "Path");
    assert_eq!(definition[0].value, r"C:\PathExample;D:\Tools");
    assert!(state.history.is_empty());
    assert_ne!(
        h.app.0.session.snapshot.get("Path", USER).value,
        definition[0].value
    );

    h.button("启用配置组");
    h.frame();
    h.button("确认应用");
    h.frame();
    assert_eq!(h.persisted().history.len(), 1);
    assert_eq!(
        h.app.0.session.snapshot.get("Path", USER).value,
        definition[0].value
    );
}

#[test]
fn import_and_export_controls_round_trip_definitions_through_the_file_chooser() {
    let mut h = Harness::new();
    h.target = Offscreen::new(880., 480., 1.).unwrap();
    h.frame();
    assert!(!h.has_control(Role::Button, "导入"));
    assert!(!h.has_control(Role::Button, "导出"));
    h.click("设置", |r| r == Role::Link);
    h.frame();
    h.assert_button_visible("导入");
    h.assert_button_visible("导出");
    let destination = h.directory.join("export.json");
    let save = h.choose_export(&["全选"]);
    h.choose_file(save, &destination);
    assert!(destination.is_file());
    h.frame();
    assert!(h.displays("已导出 3 个配置组"));

    let open = h.button("导入");
    h.choose_file(open, &destination);
    h.frame();
    assert!(h.displays("已导入 3 个配置组，尚未启用"));
    let state = h.persisted();
    assert_eq!(state.profiles.len(), 6);
    assert!(state.profiles[3].name.ends_with("（导入）"));
    assert_ne!(state.profiles[0].id, state.profiles[3].id);
    assert_eq!(state.active_profile_ids().count(), 0);
    assert!(state.history.is_empty());
}

#[test]
fn export_selection_omits_other_secrets_and_runtime_state_in_source_order() {
    let mut h = Harness::new();
    activate_java(&mut h);
    let before = h.persisted();
    let environment = h.directory.join("mock-environment.json");
    let variables = fs::read(&environment).unwrap();
    let state = &mut h.app.0.session.state;
    state.user_sid = Some("synthetic-owner".into());
    let skipped = &mut state.profiles[1];
    skipped.note = "private-note".into();
    skipped.entries[0].name = "API_TOKEN".into();
    skipped.entries[0].value = "private-unselected-value".into();
    assert!(!state.history.is_empty());
    h.click("搜索配置组", |_| true);
    h.type_text("本地代理");
    h.click("设置", |role| role == Role::Link);
    h.frame();
    let save = h.choose_export(&["选择配置组 项目配置", "选择配置组 Java 工具链"]);
    let path = h.directory.join("两组.json");
    h.choose_file(save, &path);
    h.frame();
    assert!(h.displays("已导出 2 个配置组"));
    let text = fs::read_to_string(&path).unwrap();
    for excluded in [
        "本地代理",
        "private-note",
        "API_TOKEN",
        "private-unselected-value",
        "synthetic-owner",
    ] {
        assert!(!text.contains(excluded));
    }
    let exported: crate::domain::State = serde_json::from_str(&text).unwrap();
    let mut expected = crate::domain::State::default();
    expected
        .profiles
        .extend([before.profiles[0].clone(), before.profiles[2].clone()]);
    assert_eq!(exported, expected);
    let imported = FileStore::open(&h.directory)
        .unwrap()
        .import_profiles(&path, &crate::domain::State::default())
        .unwrap();
    assert_eq!(imported.profiles.len(), 2);
    assert_ne!(imported.profiles[0].id, before.profiles[0].id);
    assert_eq!(imported.active_profile_ids().count(), 0);
    assert_eq!(h.persisted(), before);
    assert_eq!(fs::read(&environment).unwrap(), variables);
}

#[test]
fn export_keeps_the_confirmed_selection_through_secret_and_overwrite_prompts() {
    let mut h = Harness::new();
    let path = h.directory.join("selected.json");
    fs::write(&path, "previous").unwrap();
    let selected = &mut h.app.0.session.state.profiles[0];
    selected.entries[0].name = "API_TOKEN".into();
    let expected = selected.clone();
    h.click("设置", |role| role == Role::Link);
    h.frame();
    assert!(
        h.choose_export(&["选择配置组 Java 工具链"])
            .file_dialog
            .is_none()
    );
    h.frame();
    assert!(h.displays("导出包含敏感值"));
    let save = h.button("继续导出");
    h.app.0.session.state.profiles[0].entries[0].value = "later-secret".into();
    h.choose_file(save, &path.with_extension(""));
    h.frame();
    assert!(h.displays("覆盖导出文件"));
    assert_eq!(fs::read_to_string(&path).unwrap(), "previous");
    h.button("覆盖");
    h.frame();
    assert!(h.displays("已导出 1 个配置组"));
    let exported: crate::domain::State = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(exported.profiles, [expected]);
}

#[test]
fn export_picker_handles_empty_lists_mixed_selection_and_cancel_at_minimum_size() {
    let mut h = Harness::new();
    h.target = Offscreen::new(880., 480., 1.).unwrap();
    h.frame();
    h.click("设置", |role| role == Role::Link);
    h.app.0.session.state.profiles.clear();
    h.frame();
    assert!(h.disabled(Role::Button, "导出"));
    let path = h.directory.join("empty.json");
    let store = FileStore::open(&h.directory).unwrap();
    assert!(store.export_selection(&path, Vec::new()).is_err());
    assert!(!path.exists());
    let long_name = "中文开发环境".repeat(25);
    let state = &mut h.app.0.session.state;
    state.create_profile(&long_name, "").unwrap();
    for i in 1..=30 {
        state.create_profile(&format!("测试组 {i}"), "").unwrap();
    }
    h.frame();
    h.button("导出");
    h.frame();
    h.assert_button_visible("取消");
    h.assert_button_visible("导出所选");
    for (label, count) in [
        (format!("选择配置组 {long_name}"), 1),
        ("全选".into(), 31),
        ("全选".into(), 0),
        ("全选".into(), 31),
    ] {
        h.click(&label, |role| role == Role::CheckBox);
        h.frame();
        assert!(h.displays(&format!("已选 {count} / 31 组")));
        assert_eq!(h.disabled(Role::Button, "导出所选"), count == 0);
    }
    h.context.input.pointer = Some((320., 220.));
    h.context.input.scroll = 1200.;
    h.frame();
    h.frame();
    h.click("选择配置组 测试组 30", |role| {
        role == Role::CheckBox
    });
    h.frame();
    assert!(h.displays("已选 30 / 31 组"));
    h.assert_button_visible("导出所选");
    h.context.input.keys.push(Key::Escape);
    h.frame();
    h.frame();
    assert!(h.app.0.export_selection.is_none());
    let save = h.choose_export(&["全选"]);
    let (id, _) = save.file_dialog.unwrap();
    h.context.input.file_dialog = Some((id, Vec::new()));
    h.frame();
    assert!(h.app.0.file_operation.is_none());
    h.button("导出");
    h.frame();
    assert!(h.displays("已选 0 / 31 组"));
    assert!(h.button("取消").file_dialog.is_none());
    h.frame();
    assert!(h.app.0.export_selection.is_none());
}

#[test]
fn file_transfer_stays_in_settings_and_warns_before_exporting_secrets() {
    let mut h = Harness::new();
    h.app.0.session.state.profiles[0].entries[0].name = "API_TOKEN".into();
    h.click("设置", |r| r == Role::Link);
    h.frame();
    let first = h.choose_export(&["选择配置组 Java 工具链"]);
    assert!(first.file_dialog.is_none());
    h.frame();
    assert!(h.displays("导出包含敏感值"));
    h.button("取消");
    h.frame();
    assert!(h.app.0.file_operation.is_none());
    let bad = h.directory.join("bad.json");
    fs::write(&bad, "invalid").unwrap();
    let open = h.button("导入");
    h.choose_file(open, &bad);
    h.frame();
    assert!(h.app.0.page == Page::Settings);
    assert!(!h.app.0.file_status.is_empty());
    assert!(h.displays(&h.app.0.file_status));
    assert_eq!(h.persisted().profiles.len(), 3);
}

#[test]
fn profile_menu_duplicates_and_deletes_the_selected_definition() {
    let mut h = Harness::new();
    h.context.input.shortcuts.push(Shortcut::command('n'));
    h.frame();
    h.frame();
    h.button("创建配置组");
    h.frame();
    h.button("配置组设置");
    h.frame();
    h.button("复制配置组");
    h.frame();
    let duplicated = h.persisted();
    assert_eq!(duplicated.profiles.len(), 5);
    assert_eq!(duplicated.profiles[4].name, "新配置组（副本）");
    assert_ne!(duplicated.profiles[3].id, duplicated.profiles[4].id);

    h.button("配置组设置");
    h.frame();
    h.button("删除配置组");
    h.frame();
    h.button("删除");
    h.frame();
    assert_eq!(h.persisted().profiles.len(), 4);
    assert_eq!(h.persisted().profiles[3].name, "新配置组");
}

#[test]
fn local_edit_and_delete_wait_for_preview_then_restore_the_previous_value() {
    let mut h = Harness::new();
    h.click("选择 用户 JAVA_HOME", |role| role == Role::CheckBox);
    h.frame();
    h.button("编辑");
    h.frame();
    h.click("变量值", |_| true);
    h.context.input.keys.push(Key::SelectAll);
    h.frame();
    h.type_text(r"D:\NewJdk");
    h.button("保存");
    h.frame();
    assert_eq!(
        h.app.0.session.snapshot.get("JAVA_HOME", USER).value,
        r"D:\开发工具\jdk-21"
    );
    assert!(h.persisted().history.is_empty());
    h.button("确认应用");
    h.frame();
    assert_eq!(
        h.app.0.session.snapshot.get("JAVA_HOME", USER).value,
        r"D:\NewJdk"
    );

    h.button("删除");
    h.frame();
    h.button("确认应用");
    h.frame();
    assert!(!h.app.0.session.snapshot.get("JAVA_HOME", USER).exists);
    assert_eq!(h.persisted().history.len(), 2);

    h.app.0.page = Page::History;
    h.frame();
    h.button("恢复上次状态");
    h.frame();
    h.button("确认应用");
    h.frame();
    assert_eq!(
        h.app.0.session.snapshot.get("JAVA_HOME", USER).value,
        r"D:\NewJdk"
    );
}

#[test]
fn all_group_deactivation_uses_the_tray_path_and_priority_uses_the_profile_menu() {
    let mut h = Harness::new();
    let ids: Vec<_> = h
        .persisted()
        .profiles
        .iter()
        .take(2)
        .map(|profile| profile.id.clone())
        .collect();
    for id in &ids {
        h.app.0.request_tray_change(Some(id.clone()));
        h.frame();
        h.frame();
        h.button("确认应用");
        h.frame();
    }
    assert_eq!(h.persisted().active_profile_ids().count(), 2);
    for page in [Page::Local, Page::Profile(ids[0].clone()), Page::History] {
        h.app.0.page = page;
        h.frame();
        assert!(!h.has_control(Role::Button, "停用全部"));
        assert!(!h.has_control(Role::Button, "停用全部配置组"));
        assert!(!h.has_control(Role::Button, "隐藏到托盘"));
        assert!(!h.has_control(Role::Button, "提高优先级"));
        assert!(!h.has_control(Role::Button, "提高到最高优先级"));
    }

    h.app.0.page = Page::Profile(ids[0].clone());
    h.frame();
    assert!(h.has_control(Role::Button, "停用此组"));
    h.button("配置组设置");
    h.frame();
    h.button("提高到最高优先级");
    h.frame();
    h.button("取消");
    h.frame();

    h.app.0.request_tray_change(None);
    h.frame();
    h.frame();
    assert_eq!(h.persisted().active_profile_ids().count(), 2);
    h.button("确认应用");
    h.frame();
    assert_eq!(h.persisted().active_profile_ids().count(), 0);
}

#[test]
fn sidebar_search_filters_profile_links_without_changing_definitions() {
    let mut h = Harness::new();
    assert!(h.has_control(Role::Link, "Java 工具链"));
    h.click("搜索配置组", |_| true);
    h.type_text("本地代理");
    assert!(h.has_control(Role::Link, "本地代理"));
    assert!(!h.has_control(Role::Link, "Java 工具链"));
    assert_eq!(h.persisted().profiles.len(), 3);
}

fn activate_java(h: &mut Harness) {
    let id = h.app.0.session.state.profiles[0].id.clone();
    h.app.0.request_tray_change(Some(id));
    h.frame();
    h.frame();
    h.button("确认应用");
    h.frame();
    assert_eq!(
        h.persisted().active_profile_ids().count(),
        1,
        "{}",
        h.app.0.status
    );
}

#[test]
fn safety_export_cannot_overwrite_the_store_or_its_recovery_files() {
    let mut h = Harness::new();
    activate_java(&mut h);
    let before = h.persisted();
    let store = FileStore::open(&h.directory).unwrap();
    for name in [
        "state.json",
        "STATE.JSON",
        "state.json.bak",
        "state.json.tmp",
        "pending.json",
        "pending.json.bak",
        "backups/record.json",
        "nested/../state.json",
    ] {
        assert!(
            store
                .export_profiles(&h.directory.join(name), &before)
                .is_err(),
            "{name}"
        );
    }
    let target = h.directory.join("state.json");
    h.click("设置", |r| r == Role::Link);
    h.frame();
    let selection = h.choose_export(&["选择配置组 本地代理"]);
    h.choose_file(selection, &target);
    h.frame();
    assert!(!h.app.0.file_status.is_empty());
    assert!(h.displays(&h.app.0.file_status));
    assert_eq!(h.persisted(), before);
    assert!(!h.directory.join("pending.json").exists());
    assert!(!h.directory.join("backups/record.json").exists());
}

#[test]
fn safety_preview_rejects_a_concurrent_state_change_and_keeps_the_other_save() {
    let mut h = Harness::new();
    h.app.0.session.demo = false;
    let id = h.app.0.session.state.profiles[0].id.clone();
    h.app.0.request_tray_change(Some(id));
    h.frame();
    h.frame();
    let mut store = FileStore::open(&h.directory).unwrap();
    let mut other = store.load().unwrap();
    other.create_profile("另一处保存的配置组", "").unwrap();
    store.save(&other).unwrap();
    h.button("确认应用");
    h.frame();
    assert!(h.app.0.busy());
    assert!(h.has_control(Role::CheckBox, "选择 用户 JAVA_HOME"));
    h.finish_commit();
    assert!(h.displays("磁盘上的配置已变化"));
    assert!(!h.disabled(Role::Button, "刷新"));
    assert_eq!(h.persisted().profiles.len(), 4);
    assert_eq!(h.persisted(), other);
    assert!(
        !h.app
            .0
            .session
            .snapshot
            .get("JAVA_TOOL_OPTIONS", USER)
            .exists
    );
    assert!(!h.directory.join("pending.json").exists());
    h.button("刷新");
    h.frame();
    assert!(h.has_control(Role::Link, "另一处保存的配置组"));
}

#[test]
fn safety_recovery_rejects_a_change_to_a_key_omitted_from_preview() {
    use crate::domain::Pending;
    let mut h = Harness::new();
    let before = h.persisted();
    activate_java(&mut h);
    let transaction = h.persisted().history.remove(0);
    let mut store = FileStore::open(&h.directory).unwrap();
    store.save(&before).unwrap();
    store
        .save_pending(&Pending {
            transaction: transaction.clone(),
            before_state: before,
        })
        .unwrap();

    let file = h.directory.join("mock-environment.json");
    let after = fs::read(&file).unwrap();
    let mut partial: Vec<Variable> = serde_json::from_slice(&after).unwrap();
    let path = transaction
        .changes
        .iter()
        .find(|c| c.before.name == "Path")
        .unwrap();
    *partial
        .iter_mut()
        .find(|v| v.name == "Path" && v.scope == USER)
        .unwrap() = path.before.clone();
    fs::write(&file, serde_json::to_vec(&partial).unwrap()).unwrap();
    h.app.0 = Workspace::new(super::super::demo::open(&h.directory).unwrap());
    h.frame();
    h.click("设置", |r| r == Role::Link);
    h.frame();
    assert!(h.disabled(Role::Button, "导入"));
    assert!(!h.disabled(Role::Button, "导出"));
    h.click("本机环境", |r| r == Role::Link);
    h.frame();
    h.button("恢复未完成的修改");
    h.frame();
    assert_eq!(
        h.app
            .0
            .pending_preview
            .as_ref()
            .unwrap()
            .plan()
            .changes
            .len(),
        1
    );
    fs::write(&file, &after).unwrap();
    h.button("确认应用");
    h.frame();
    assert_eq!(h.app.0.session.snapshot.get("Path", USER), path.after);
    assert!(
        h.app
            .0
            .session
            .snapshot
            .get("JAVA_TOOL_OPTIONS", USER)
            .exists
    );
    assert!(store.load_pending().unwrap().is_some());
    h.button("恢复未完成的修改");
    h.frame();
    h.button("确认应用");
    h.frame();
    assert_eq!(h.app.0.session.snapshot.get("Path", USER), path.before);
    assert!(store.load_pending().unwrap().is_none());
}

#[test]
fn sidebar_warns_only_while_enabled_group_differs_from_applied_entries() {
    let mut h = Harness::new();
    activate_java(&mut h);
    h.app.0.page = Page::Local;
    h.frame();
    assert!(!h.displays("已修改未发布"));

    let entry = h.app.0.session.state.profiles[0].entries.pop().unwrap();
    h.frame();
    assert!(h.displays("已修改未发布"));

    h.app.0.session.state.profiles[0].entries.push(entry);
    h.frame();
    assert!(!h.displays("已修改未发布"));
}

#[test]
fn safety_identical_group_update_preserves_the_last_meaningful_undo() {
    let mut h = Harness::new();
    activate_java(&mut h);
    h.app.0.page = Page::Profile(h.persisted().profiles[0].id.clone());
    h.frame();
    h.button("应用配置组更新");
    h.frame();
    assert!(!h.has_control(Role::Button, "确认应用"));
    assert_eq!(h.persisted().history.len(), 1);
    h.app.0.page = Page::History;
    h.frame();
    h.button("恢复上次状态");
    h.frame();
    h.button("确认应用");
    h.frame();
    assert_eq!(h.persisted().active_profile_ids().count(), 0);
}

#[test]
fn group_commit_keeps_the_workspace_visible() {
    let mut h = Harness::new();
    // Use the normal worker with a file-backed demo. TestApp deliberately
    // waits to poll the completion, so even a fast write has a busy frame.
    h.app.0.session.demo = false;
    let selection = "选择 用户 JAVA_HOME";
    h.click(selection, |r| r == Role::CheckBox);
    h.frame();
    for (enable, verb) in [(true, "启用"), (false, "停用")] {
        let toggle = format!("{verb} Java 工具链");
        h.click(&toggle, |r| r == Role::CheckBox);
        h.frame();
        h.button("确认应用");
        h.frame();
        assert!(h.app.0.busy());
        assert!(h.app.0.page == Page::Local);
        assert!(
            h.displays("Java 工具链"),
            "group list vanished during commit"
        );
        assert!(h.has_control(Role::CheckBox, selection));
        assert!(h.disabled(Role::CheckBox, &toggle));
        for label in ["编辑", "新建配置组", "刷新", "添加变量"] {
            assert!(h.disabled(Role::Button, label), "{label} should be busy");
        }
        assert_eq!(h.app.0.table.selected(&h.app.0.rows()).count(), 1);
        h.app.0.request_tray_change(None);
        h.context.input.shortcuts.push(Shortcut::command('n'));
        h.context.input.keys.push(Key::F5);
        h.frame();
        assert!(h.app.0.tray_action.is_none() && h.app.0.profile_editor.is_none());
        assert!(h.app.0.status.is_empty());
        h.finish_commit();
        assert_eq!(
            h.app.0.session.state.active_profile_ids().count(),
            usize::from(enable)
        );
        assert!(!h.disabled(Role::Button, "编辑"));
        assert!(!h.disabled(Role::Button, "新建配置组"));
        assert!(h.displays(&format!("已保存 · {verb} · Java 工具链")));
    }
    assert_eq!(h.persisted().history.len(), 2);
}

#[test]
fn background_commit_serializes_writes_and_wakes_the_workspace() {
    let mut h = Harness::new();
    let session = &mut h.app.0.session;
    // Exercise the worker with the file-backed demo environment, never the registry.
    session.demo = false;
    let id = &session.state.profiles[0].id;
    let plan = set_enabled(&session.snapshot, &session.state, id, true, false).unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    let waker = cpui::Waker::new(move || {
        let _ = send.send(());
    });
    session
        .submit(Commit::Apply(plan.clone()), waker.clone())
        .unwrap();
    assert!(session.busy());
    assert!(session.submit(Commit::Apply(plan), waker).is_err());
    receive
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    // The worker has finished and no dialog opened. The previous snapshot
    // remains visible until the desktop consumes the result.
    std::thread::sleep(PROGRESS_DELAY);
    h.frame();
    assert!(
        h.displays("Java 工具链"),
        "no group list after worker signalled"
    );
    assert!(h.displays("正在启用 · Java 工具链"));
    h.click("设置", |r| r == Role::Link);
    h.frame();
    assert!(h.disabled(Role::Button, "导入"));
    assert!(h.disabled(Role::Button, "导出"));
    assert!(h.displays("正在启用 · Java 工具链"));
    h.app.0.poll_commit();
    h.frame();
    assert!(!h.displays("正在启用"));
    assert!(h.app.0.file_status.is_empty());
    assert!(h.displays("已保存 · 启用 · Java 工具链"));
    assert!(!h.disabled(Role::Button, "导入"));
    assert!(!h.app.0.busy());
    assert_eq!(h.app.0.session.state.active_profile_ids().count(), 1);
    assert_eq!(h.persisted().history.len(), 1);
}

#[test]
fn row_selection_survives_a_case_change_but_not_a_scope_change() {
    let mut h = Harness::new();
    h.click("选择 用户 JAVA_HOME", |role| role == Role::CheckBox);
    let mut value = h.app.0.session.snapshot.get("JAVA_HOME", USER);
    value.name = "java_home".into();
    h.app.0.session.snapshot.put(value.clone());
    h.frame();
    assert_eq!(h.app.0.table.selected(&h.app.0.rows()).count(), 1);
    h.app
        .0
        .session
        .snapshot
        .put(Variable::missing("JAVA_HOME", USER));
    value.scope = SYSTEM;
    h.app.0.session.snapshot.put(value);
    h.frame();
    assert_eq!(h.app.0.table.selected(&h.app.0.rows()).count(), 0);
}

#[test]
fn minimum_size_keeps_editor_and_preview_actions_in_view() {
    for scale in [1., 1.5] {
        let mut h = Harness::new();
        h.target = Offscreen::new(880., 480., scale).unwrap();
        h.app.0.page = Page::Profile(h.app.0.session.state.profiles[0].id.clone());
        h.frame();
        h.frame();
        h.button("添加变量");
        h.frame();
        h.assert_button_visible("取消");
        h.assert_button_visible("保存");
        h.button("取消");
        h.frame();
        h.button("启用配置组");
        h.frame();
        h.assert_button_visible("确认应用");
        h.assert_button_visible("取消");
    }
}

#[test]
fn preview_explains_type_only_and_management_only_changes() {
    let mut h = Harness::new();
    h.click("选择 用户 JAVA_HOME", |role| role == Role::CheckBox);
    h.frame();
    h.button("编辑");
    h.frame();
    h.click("展开 %变量名% 引用（REG_EXPAND_SZ）", |role| {
        role == Role::CheckBox
    });
    h.frame();
    h.button("保存");
    h.frame();
    assert!(h.displays("REG_SZ → REG_EXPAND_SZ"));
    h.button("取消");
    h.frame();
    let variable = h.app.0.session.snapshot.get("LANG", USER);
    h.app
        .0
        .session
        .update_state(|state| {
            state.profiles[0].entries = vec![Entry {
                scope: USER,
                name: variable.name,
                value: variable.value,
                kind: variable.kind,
                mode: Mode::Set,
                description: None,
            }];
            Ok(())
        })
        .unwrap();
    h.app
        .0
        .request_tray_change(Some(h.persisted().profiles[0].id.clone()));
    h.frame();
    h.frame();
    assert!(h.displays("本机 → Java 工具链"));
    assert!(h.displays("涉及 1 个变量"));
}
