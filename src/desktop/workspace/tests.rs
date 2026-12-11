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
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

#[cfg(feature = "windows-integration")]
#[test]
fn help_checks_for_updates_and_surfaces_a_release_without_opening_it() {
    let mut harness = Harness::new();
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
    ));
    harness.button("使用帮助");
    harness.frame();
    harness.button("检查更新");
    completion
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    harness.app.0.receive_update_result();
    harness.frame();
    assert!(harness.has_control(Role::Button, "打开 GitHub 发布页"));
    assert!(harness.has_control(Role::Button, "下载并安装"));
    harness.button("关闭");
    harness.frame();
    assert!(harness.has_control(Role::Button, "使用帮助 · 有新版本"));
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
    let destination = h.directory.join("export.json");
    let save = h.button("导出");
    h.choose_file(save, &destination);
    assert!(destination.is_file());

    let open = h.button("导入");
    h.choose_file(open, &destination);
    let state = h.persisted();
    assert_eq!(state.profiles.len(), 6);
    assert!(state.profiles[3].name.ends_with("（导入）"));
    assert_ne!(state.profiles[0].id, state.profiles[3].id);
    assert_eq!(state.active_profile_ids().count(), 0);
    assert!(state.history.is_empty());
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
