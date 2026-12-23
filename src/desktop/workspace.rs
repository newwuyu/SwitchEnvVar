use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

use cpui::{FileDialog, FileDialogOutcome, Key, Shortcut, TableColumn, Ui};

use super::session::{Commit, Session};
use super::shell::TrayGroup;
use super::variables::{Row, TableAction, VariableTable, is_secret, scope_name, shown_value};
use crate::domain::{
    Entry, Error, Location, Mode, MoveRequest, Plan, Profile, Result, SYSTEM, Scope, USER,
    Variable, conflict, disable_all, edit, invalid, move_batch, prioritize, protected_name,
    set_enabled, undo,
};

mod editors;
mod export;
mod operations;
mod preview;
mod settings;
use settings::admin_token;
#[cfg(test)]
mod tests;
use editors::{EntryEditor, PROFILE_EDITOR, ProfileEditor, VARIABLE_EDITOR};

const PREVIEW: &str = "change-preview";
const MOVE: &str = "move-variables";
const CONFIRM: &str = "confirm-action";
const HELP: &str = "help";
const EXPORT: &str = "export-profiles";
const JSON_CHOOSER: &str = "profiles-json";
const PROGRESS_DELAY: Duration = Duration::from_millis(180);

#[derive(Clone, Default, PartialEq)]
enum Page {
    #[default]
    Local,
    Profile(String),
    History,
    Settings,
}

struct MoveDraft {
    source: Option<String>,
    target: MoveTarget,
    scope: Option<Scope>,
    variables: Vec<(Scope, String)>,
}

#[derive(Clone, PartialEq)]
enum MoveTarget {
    Local(Scope),
    Group(String),
}

enum Action {
    Group(String, bool),
    DisableAll,
    Prioritize(String),
    Undo,
    Rename(String),
    Duplicate(String),
    RemoveProfile(String),
}

enum Confirmation {
    #[cfg(feature = "windows-integration")]
    SwitchStartup(super::native::LoginChange),
    RemoveProfile(String),
    RemoveGroupEntry(String, Scope, String),
    PreserveExternal(Action, String),
    ExportSecrets(Vec<Profile>),
    OverwriteExport(PathBuf, Vec<Profile>),
}

#[derive(Default, PartialEq, Clone)]
enum OwnershipFilter {
    #[default]
    All,
    Local,
    Managed,
    Group(String),
}

enum Preview {
    Apply(Plan),
    Inspect(Plan),
    Recover(Box<crate::engine::Recovery>),
}

impl Preview {
    fn plan(&self) -> &Plan {
        match self {
            Self::Apply(plan) | Self::Inspect(plan) => plan,
            Self::Recover(recovery) => recovery.plan(),
        }
    }
}

enum FileOperation {
    Import,
    Export(Vec<Profile>),
}

pub(super) struct Workspace {
    session: Session,
    page: Page,
    profile_search: String,
    table: VariableTable,
    pending_preview: Option<Preview>,
    preview_reveal: bool,
    movement: Option<MoveDraft>,
    status: String,
    profile_editor: Option<ProfileEditor>,
    variable_editor: Option<EntryEditor>,
    confirmation: Option<Confirmation>,
    export_selection: Option<BTreeSet<String>>,
    file_operation: Option<FileOperation>,
    file_status: String,
    scope_filter: Option<Scope>,
    owner_filter: OwnershipFilter,
    reveal: bool,
    tray_action: Option<Action>,
    #[cfg(feature = "windows-integration")]
    login_startup: Option<(super::native::Startup, Option<bool>)>,
    #[cfg(feature = "windows-integration")]
    updates: Option<super::updates::UpdateCheck>,
    #[cfg(feature = "windows-integration")]
    update_data: Option<PathBuf>,
    #[cfg(feature = "windows-integration")]
    pub(super) ready_marker: Option<PathBuf>,
    #[cfg(feature = "windows-integration")]
    pub(super) ordinary_ready: Option<std::os::windows::io::OwnedHandle>,
    pub(super) always_admin: bool,
    settings_status: String,
}

impl Workspace {
    pub fn new(session: Session) -> Self {
        Self {
            session,
            page: Page::Local,
            profile_search: String::new(),
            table: VariableTable::default(),
            pending_preview: None,
            preview_reveal: false,
            movement: None,
            status: String::new(),
            profile_editor: None,
            variable_editor: None,
            confirmation: None,
            export_selection: None,
            file_operation: None,
            file_status: String::new(),
            scope_filter: None,
            owner_filter: OwnershipFilter::All,
            reveal: false,
            tray_action: None,
            #[cfg(feature = "windows-integration")]
            login_startup: None,
            #[cfg(feature = "windows-integration")]
            updates: None,
            #[cfg(feature = "windows-integration")]
            update_data: None,
            #[cfg(feature = "windows-integration")]
            ready_marker: None,
            #[cfg(feature = "windows-integration")]
            ordinary_ready: None,
            always_admin: false,
            settings_status: String::new(),
        }
    }

    pub(super) fn tray_groups(&self) -> Vec<TrayGroup> {
        let state = &self.session.state;
        state
            .profiles
            .iter()
            .map(|profile| TrayGroup {
                id: profile.id.clone(),
                name: profile.name.clone(),
                enabled: state.active_profile_ids().any(|id| id == profile.id),
            })
            .collect()
    }

    pub(super) fn request_tray_change(&mut self, group: Option<String>) {
        if self.busy() {
            return;
        }
        self.tray_action = Some(match group {
            Some(id) => {
                let enable = !self
                    .session
                    .state
                    .active_profile_ids()
                    .any(|item| item == id);
                Action::Group(id, enable)
            }
            None => Action::DisableAll,
        });
    }

    pub(super) fn busy(&self) -> bool {
        self.session.busy()
    }

    fn can_edit(&self) -> bool {
        !self.busy() && self.session.pending.is_none()
    }

    fn group_status(&self, ui: &mut Ui<'_>, active: usize) {
        // Keep a stable row above the search box. Fast commits need no spinner.
        if let Some((message, started)) = self.session.progress() {
            let remaining = PROGRESS_DELAY.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                ui.spinner().size(14);
                ui.text(message)
                    .text_sm()
                    .w_fill()
                    .truncate()
                    .tooltip(message);
                return;
            }
            ui.request_repaint_after(remaining);
        }
        ui.text(format_args!("已启用 {active} 组"))
            .text_sm()
            .muted();
    }

    pub(super) fn poll_commit(&mut self) {
        if let Some(result) = self.session.poll() {
            self.status = result.unwrap_or_else(|error| error.to_string());
        }
    }

    #[cfg(feature = "windows-integration")]
    pub fn enable_startup_controls(
        &mut self,
        startup: super::native::Startup,
        migration: Result<()>,
    ) {
        if let Err(error) = migration {
            self.settings_status = error.to_string();
            self.status = self.settings_status.clone();
        }
        let enabled = match startup.enabled() {
            Ok(enabled) => Some(enabled),
            Err(error) => {
                self.status = error.to_string();
                None
            }
        };
        self.login_startup = Some((startup, enabled));
    }

    #[cfg(feature = "windows-integration")]
    pub(super) fn enable_updates(&mut self, data: PathBuf) {
        self.update_data = Some(data);
    }

    #[cfg(feature = "windows-integration")]
    pub(super) fn start_update_checks(&mut self, waker: cpui::Waker) {
        if self.update_data.is_some() {
            self.updates = Some(super::updates::UpdateCheck::start(waker));
        }
    }

    #[cfg(feature = "windows-integration")]
    pub(super) fn receive_update_result(&mut self) -> bool {
        if self.busy()
            || self.variable_editor.is_some()
            || self.profile_editor.is_some()
            || self.movement.is_some()
            || self.pending_preview.is_some()
            || self.confirmation.is_some()
            || self.export_selection.is_some()
            || self.file_operation.is_some()
        {
            return false;
        }
        let Some(updates) = &mut self.updates else {
            return false;
        };
        updates.receive(self.update_data.as_deref());
        self.update_data
            .as_ref()
            .is_some_and(|data| updates.install_ready(data))
    }

    pub fn ui(&mut self, ui: &mut Ui<'_>, tray_available: bool) {
        // Render the last committed snapshot even while the worker owns the
        // backend. Reading, searching and scrolling do not need its lock.
        let dialog_open = [
            PROFILE_EDITOR,
            VARIABLE_EDITOR,
            MOVE,
            PREVIEW,
            CONFIRM,
            EXPORT,
            HELP,
        ]
        .iter()
        .any(|&key| ui.is_dialog_open(key));
        if !dialog_open && !self.busy() {
            if ui.take_key(Key::F5) {
                self.reload();
            }
            if self.can_edit() && ui.shortcut_pressed(Shortcut::command('n')) {
                self.open_profile_editor(ui, None);
            }
        }
        let can_edit = self.can_edit();
        let previous_page = self.page.clone();
        let mut action = if can_edit && !dialog_open {
            self.tray_action.take()
        } else {
            None
        };
        let (width, height) = ui.window_size();
        let compact = width < 1020. || height < 580.;
        ui.row().fill().children(|ui| {
            ui.column()
                .w(if compact { 210 } else { 230 })
                .h_fill()
                .bg_surface()
                .bordered()
                .p(if compact { 12 } else { 16 })
                .gap(if compact { 5 } else { 9 })
                .children(|ui| {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .children(|ui| {
                            ui.heading("SwitchEnvVar");
                            ui.text(format_args!("v{}", super::VERSION))
                                .text_sm()
                                .muted();
                        });
                    ui.sidebar_item(&mut self.page, Page::Local, "本机环境");
                    ui.separator();
                    let active: Vec<_> = self.session.state.active_profile_ids().collect();
                    ui.row()
                        .w_fill()
                        .items_center()
                        .gap(6)
                        .justify_between()
                        .children(|ui| {
                            ui.text("配置组").font_semibold();
                            self.group_status(ui, active.len());
                        });
                    ui.text_input(&mut self.profile_search)
                        .placeholder("搜索配置组…")
                        .aria_label("搜索配置组")
                        .w_fill();
                    let query = self.profile_search.trim().to_lowercase();
                    ui.scroll().w_fill().h_fill().children(|ui| {
                        ui.column().w_fill().gap(3).children(|ui| {
                            for profile in self.session.state.profiles.iter().filter(|profile| {
                                query.is_empty() || profile.name.to_lowercase().contains(&query)
                            }) {
                                ui.key(&profile.id, |ui| {
                                    ui.row().w_fill().items_center().gap(3).children(|ui| {
                                        let priority =
                                            active.iter().position(|id| **id == profile.id);
                                        let item = ui
                                            .sidebar_item(
                                                &mut self.page,
                                                Page::Profile(profile.id.clone()),
                                                &profile.name,
                                            )
                                            .tooltip(&profile.name);
                                        if let Some(index) = priority {
                                            item.badge(format_args!("#{}", index + 1)).response();
                                        } else {
                                            item.response();
                                        }
                                        let mut enabled = priority.is_some();
                                        let verb = if enabled { "停用" } else { "启用" };
                                        if ui
                                            .checkbox(&mut enabled, "")
                                            .disabled(!can_edit)
                                            .aria_label(format_args!("{} {}", verb, profile.name))
                                            .changed()
                                        {
                                            action =
                                                Some(Action::Group(profile.id.clone(), enabled));
                                        }
                                    });
                                    if self.session.state.needs_apply(profile) {
                                        ui.badge("已修改未发布")
                                            .warning()
                                            .tooltip("选择该组，点击「应用配置组更新」使修改生效");
                                    }
                                });
                            }
                        });
                    });
                    ui.separator();
                    let create = ui
                        .button("新建配置组")
                        .primary()
                        .w_fill()
                        .disabled(!can_edit)
                        .clicked();
                    ui.sidebar_item(&mut self.page, Page::History, "切换记录");
                    if create {
                        self.open_profile_editor(ui, None);
                    }
                    ui.separator();
                    let label = self.settings_label();
                    ui.sidebar_item(&mut self.page, Page::Settings, label);
                });
            if self.page != previous_page {
                self.table.clear_selection();
                self.status.clear();
                self.file_status.clear();
            }
            ui.column()
                .fill()
                .p(if compact { 14 } else { 22 })
                .gap(if compact { 8 } else { 12 })
                .children(|ui| {
                    if self.page == Page::Settings {
                        self.settings_page(ui);
                    } else {
                        self.page_content(ui, &mut action, tray_available);
                    }
                });
        });
        if let Some(action) = action {
            self.dispatch(ui, action, false);
        }
        self.profile_dialog(ui);
        self.variable_dialog(ui);
        self.confirm_dialog(ui);
        self.export_dialog(ui);
        self.move_dialog(ui);
        self.preview_dialog(ui);
        self.file_dialog(ui);
        self.help_dialog(ui);
    }

    fn settings_label(&self) -> &'static str {
        #[cfg(feature = "windows-integration")]
        if self
            .updates
            .as_ref()
            .is_some_and(|updates| updates.available())
        {
            return "设置 · 有新版本";
        }
        "设置"
    }

    fn help_dialog(&mut self, ui: &mut Ui<'_>) {
        let help_height = (ui.window_size().1 - 160.).clamp(250., 480.);
        ui.dialog(HELP)
            .title("SwitchEnvVar 使用帮助")
            .children(|ui| {
                ui.scroll().w_fill().max_h(help_height).children(|ui| {
                    ui.column().w_fill().gap(10).children(|ui| {
                        ui.text("多个配置组可以同时启用，编号越大优先级越高。修改已启用的组后，点击「应用配置组更新」。");
                        ui.text("本机编辑、启停和移动会先预览。切换记录支持查看详情和恢复上次状态。退出后保留已生效的配置。");
                        ui.text("Ctrl+N 新建配置组 · F5 刷新 · Ctrl+A 全选当前结果");
                    });
                });
                ui.row().w_fill().justify_end().children(|ui| {
                    if ui.button("关闭").primary().clicked() {
                        ui.close_dialog(HELP);
                    }
                });
            });
    }

    fn page_content(&mut self, ui: &mut Ui<'_>, action: &mut Option<Action>, tray_available: bool) {
        let title = match &self.page {
            Page::Local => "本机环境",
            Page::History => "切换记录",
            Page::Settings => return,
            Page::Profile(id) => self
                .session
                .state
                .profile(id)
                .map_or("配置组", |profile| profile.name.as_str()),
        }
        .to_owned();
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .children(|ui| {
                ui.heading(&title).w_fill().truncate().tooltip(&title);
                self.page_actions(ui, action);
            });
        if !tray_available {
            ui.text("托盘图标暂不可用，再次运行仍可打开窗口。").muted();
        }
        let state = &self.session.state;
        if let Page::Profile(id) = &self.page
            && let Ok(profile) = state.profile(id)
        {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                if let Some(index) = state.active_profile_ids().position(|active| active == id) {
                    ui.badge(format_args!("已启用 · 优先级 {}", index + 1))
                        .success();
                    if state.needs_apply(profile) {
                        ui.badge("有待应用的修改").warning();
                    }
                } else {
                    ui.text("尚未启用").muted();
                }
                if !profile.note.is_empty() {
                    ui.text(&profile.note)
                        .w_fill()
                        .truncate()
                        .muted()
                        .tooltip(&profile.note);
                }
            });
        }
        if self.page == Page::Local {
            let changed = state.external_changes(&self.session.snapshot);
            if changed > 0 {
                ui.badge(format_args!("{} 项受管理变量被外部修改", changed))
                    .warning();
            }
        }
        if self.session.pending.is_some() {
            ui.row().items_center().gap(8).children(|ui| {
                ui.text("有未完成的修改。");
                if ui
                    .button("恢复未完成的修改")
                    .outline()
                    .disabled(self.busy())
                    .clicked()
                {
                    self.preview_recovery(ui);
                }
            });
        }

        if self.page == Page::History {
            if !self.status.is_empty() {
                ui.text(&self.status).muted();
            }
            self.history(ui);
            return;
        }

        let allowed = self.can_edit();
        ui.row().w_fill().items_center().gap(8).children(|ui| {
            self.table.search_box(ui);
            let scopes = [
                (None, "全部范围"),
                (Some(USER), "用户变量"),
                (Some(SYSTEM), "系统变量"),
            ];
            ui.select(&mut self.scope_filter, &scopes)
                .w(112)
                .aria_label("作用范围");
            if self.page == Page::Local {
                self.ownership_filter(ui);
            }
            ui.checkbox(&mut self.reveal, "显示敏感值");
        });
        let rows = self.rows();
        let selected: Vec<_> = self
            .table
            .selected(&rows)
            .map(|row| (row.scope, row.name.clone()))
            .collect();
        let toolbar = ui.row().w_fill().items_center().justify_end().gap(8);
        toolbar.children(|ui| {
            if !self.status.is_empty() {
                ui.text(&self.status).w_fill().muted();
            }
            if ui
                .button("编辑")
                .outline()
                .disabled(!allowed || selected.len() != 1)
                .clicked()
            {
                self.open_entry_editor(
                    ui,
                    selected
                        .first()
                        .map(|(scope, name)| (*scope, name.as_str())),
                );
            }
            if ui
                .button(if selected.len() > 1 {
                    "批量移动"
                } else {
                    "移动"
                })
                .outline()
                .disabled(!allowed || selected.is_empty())
                .clicked()
            {
                self.open_move(ui, selected.clone());
            }
            if ui
                .button("删除")
                .outline()
                .disabled(!allowed || selected.len() != 1)
                .clicked()
                && let Some((scope, name)) = selected.first()
            {
                self.remove_entry(ui, *scope, name);
            }
            if ui.button("添加变量").outline().disabled(!allowed).clicked() {
                self.open_entry_editor(ui, None);
            }
        });
        let empty = match &self.page {
            Page::Local
                if matches!(self.owner_filter, OwnershipFilter::Managed)
                    && self.session.state.active_profile_ids().next().is_none() =>
            {
                "启用配置组后，可在这里查看它管理的变量。"
            }
            Page::Profile(id)
                if self
                    .session
                    .state
                    .profile(id)
                    .is_ok_and(|p| p.entries.is_empty()) =>
            {
                "配置组暂无变量，点击「添加变量」开始配置。"
            }
            _ => "没有匹配的变量，请调整筛选条件。",
        };
        if let Some(event) = self.table.ui(ui, &rows, allowed, empty) {
            match event {
                TableAction::Edit(scope, name) => self.open_entry_editor(ui, Some((scope, &name))),
                TableAction::Move => {
                    let selected = self
                        .table
                        .selected(&rows)
                        .map(|row| (row.scope, row.name.clone()))
                        .collect();
                    self.open_move(ui, selected);
                }
            }
        }
    }

    fn reload(&mut self) {
        self.status = outcome(self.session.reload(), "已重新读取配置和环境变量");
        if let Page::Profile(id) = &self.page
            && self.session.state.profile(id).is_err()
        {
            self.page = Page::Local;
            self.table.clear_selection();
        }
    }

    fn page_actions(&mut self, ui: &mut Ui<'_>, action: &mut Option<Action>) {
        let allowed = self.can_edit();
        ui.row().gap(8).children(|ui| {
            if ui.button("刷新").ghost().disabled(self.busy()).clicked() {
                self.reload();
            }
            if ui
                .button("新建终端")
                .outline()
                .disabled(self.busy())
                .clicked()
            {
                self.open_terminal();
            }
            match &self.page {
                Page::Local | Page::Settings => {}
                Page::History => {
                    if ui
                        .button("恢复上次状态")
                        .primary()
                        .disabled(!allowed || self.session.state.latest_change().is_none())
                        .clicked()
                    {
                        *action = Some(Action::Undo);
                    }
                }
                Page::Profile(id) => {
                    let state = &self.session.state;
                    let enabled = state.active_profile_ids().any(|active| active == id);
                    let can_prioritize =
                        enabled && state.active_profile_ids().last() != Some(id.as_str());
                    let applicable = state.profile(id).is_ok_and(|profile| {
                        if enabled {
                            state.needs_apply(profile)
                        } else {
                            !profile.entries.is_empty()
                        }
                    });
                    if enabled && ui.button("停用此组").outline().disabled(!allowed).clicked() {
                        *action = Some(Action::Group(id.clone(), false));
                    }
                    if ui
                        .button(if enabled {
                            "应用配置组更新"
                        } else {
                            "启用配置组"
                        })
                        .primary()
                        .disabled(!allowed || !applicable)
                        .clicked()
                    {
                        *action = Some(Action::Group(id.clone(), true));
                    }
                    let menu = ui
                        .button("•••")
                        .ghost()
                        .disabled(!allowed)
                        .aria_label("配置组设置")
                        .tooltip("配置组设置")
                        .response();
                    ui.dropdown_menu(&menu).children(|ui| {
                        if ui.menu_item("名称与说明").disabled(!allowed).clicked() {
                            *action = Some(Action::Rename(id.clone()));
                        }
                        if can_prioritize
                            && ui
                                .menu_item("提高到最高优先级")
                                .disabled(!allowed)
                                .clicked()
                        {
                            *action = Some(Action::Prioritize(id.clone()));
                        }
                        if ui.menu_item("复制配置组").disabled(!allowed).clicked() {
                            *action = Some(Action::Duplicate(id.clone()));
                        }
                        ui.menu_separator();
                        if ui.menu_item("删除配置组").disabled(!allowed).clicked() {
                            *action = Some(Action::RemoveProfile(id.clone()));
                        }
                    });
                }
            }
        });
    }

    fn rows(&self) -> Vec<Row> {
        let state = &self.session.state;
        if let Page::Profile(id) = &self.page {
            return state
                .profile(id)
                .ok()
                .into_iter()
                .flat_map(|profile| &profile.entries)
                .filter(|entry| self.scope_filter.is_none_or(|scope| scope == entry.scope))
                .map(|entry| Row {
                    name: entry.name.clone(),
                    value: if entry.mode == Mode::Delete {
                        "（删除）".into()
                    } else {
                        shown_value(&entry.name, &entry.value, self.reveal)
                    },
                    scope: entry.scope,
                    detail: match entry.mode {
                        Mode::Set => "设置",
                        Mode::Append => "追加",
                        Mode::Prepend => "前置",
                        Mode::Delete => "删除",
                    }
                    .into(),
                    description: entry.description.clone().unwrap_or_default(),
                })
                .collect();
        }
        let mut rows: Vec<_> = self
            .session
            .snapshot
            .values()
            .filter(|variable| {
                self.scope_filter
                    .is_none_or(|scope| scope == variable.scope)
            })
            .filter_map(|variable| {
                let ids: Vec<_> = state.owners_of(variable.scope, &variable.name).collect();
                let matches = match &self.owner_filter {
                    OwnershipFilter::All => true,
                    OwnershipFilter::Local => ids.is_empty(),
                    OwnershipFilter::Managed => !ids.is_empty(),
                    OwnershipFilter::Group(id) => ids.contains(&id.as_str()),
                };
                if !matches {
                    return None;
                }
                let owners: Vec<_> = ids
                    .into_iter()
                    .filter_map(|id| state.profile(id).ok())
                    .map(|p| p.name.as_str())
                    .collect();
                Some(Row {
                    name: variable.name.clone(),
                    value: shown_value(&variable.name, &variable.value, self.reveal),
                    scope: variable.scope,
                    detail: if owners.is_empty() {
                        "本机值".into()
                    } else {
                        owners.join(" → ")
                    },
                    description: state
                        .description(variable.scope, &variable.name)
                        .unwrap_or_default()
                        .into(),
                })
            })
            .collect();
        rows.sort_by_cached_key(|row| (crate::domain::invariant_uppercase(&row.name), row.scope));
        rows
    }

    fn plan(&mut self, action: &Action, preserve: bool) -> Result<Plan> {
        self.session.refresh()?;
        let (snapshot, state) = (&self.session.snapshot, &self.session.state);
        match action {
            Action::Group(id, enabled) => set_enabled(snapshot, state, id, *enabled, preserve),
            Action::DisableAll => disable_all(snapshot, state, preserve),
            Action::Prioritize(id) => prioritize(snapshot, state, id),
            Action::Undo => undo(
                snapshot,
                state,
                state
                    .latest_change()
                    .ok_or_else(|| invalid("没有可恢复的操作。"))?,
            ),
            _ => unreachable!("group management actions do not produce plans"),
        }
    }

    fn history(&mut self, ui: &mut Ui<'_>) {
        let columns = [
            TableColumn::new("时间").w(155),
            TableColumn::new("操作").w_fill(),
            TableColumn::new("变更").w(70),
        ];
        let list = &self.session.state.history;
        let response = ui.table(&columns, list.len()).h_fill().show(|row, index| {
            let item = &list[index];
            row.text(&item.time);
            row.text(&item.label);
            let count = item.changes.len()
                + item.profile_changes.as_ref().map_or(0, Vec::len)
                + item.description_changes.as_ref().map_or(0, Vec::len);
            if count == 0
                && !crate::domain::same_groups(
                    item.before_groups.as_deref().unwrap_or_default(),
                    item.after_groups.as_deref().unwrap_or_default(),
                )
            {
                row.text("组状态");
            } else {
                row.text(count);
            }
        });
        if let Some(item) = response.activated().and_then(|i| list.get(i)) {
            let view = Plan {
                label: item.label.clone(),
                changes: item.changes.clone(),
                before_groups: item.before_groups.clone().unwrap_or_default(),
                next_groups: item.after_groups.clone().unwrap_or_default(),
                profile_changes: item.profile_changes.clone().unwrap_or_default(),
                description_changes: item.description_changes.clone().unwrap_or_default(),
                composition_note: item.composition_note.clone(),
                ..Plan::default()
            };
            self.show_preview(ui, Preview::Inspect(view));
        }
    }

    fn move_dialog(&mut self, ui: &mut Ui<'_>) {
        let Some(draft) = &mut self.movement else {
            return;
        };
        if !ui.is_dialog_open(MOVE) {
            self.movement = None;
            return;
        }
        let mut destinations = vec![
            (MoveTarget::Local(USER), "本机环境 · 用户变量".to_owned()),
            (MoveTarget::Local(SYSTEM), "本机环境 · 系统变量".to_owned()),
        ];
        destinations.extend(self.session.state.profiles.iter().map(|p| {
            (
                MoveTarget::Group(p.id.clone()),
                format!(
                    "配置组 · {}{}",
                    p.name,
                    if self.session.state.active_profile_ids().any(|id| id == p.id) {
                        "（已启用）"
                    } else {
                        ""
                    }
                ),
            )
        }));
        let scopes = [
            (None, "保留原范围"),
            (Some(USER), "用户变量"),
            (Some(SYSTEM), "系统变量"),
        ];
        let submitted = ui
            .dialog(MOVE)
            .title(if draft.variables.len() == 1 {
                "移动变量"
            } else {
                "批量移动变量"
            })
            .children(|ui| {
                ui.text(format_args!("已选 {} 项", draft.variables.len()));
                ui.scroll()
                    .w_fill()
                    .h((draft.variables.len() as f32 * 24.).min(120.))
                    .children(|ui| {
                        ui.column().w_fill().children(|ui| {
                            for (scope, name) in &draft.variables {
                                ui.text(format_args!("{}（{}）", name, scope_name(*scope)))
                                    .muted();
                            }
                        });
                    });
                ui.field("目标位置").children(|ui| {
                    ui.select(&mut draft.target, &destinations).w_fill();
                });
                if matches!(draft.target, MoveTarget::Group(_)) {
                    ui.field("配置组中的作用范围").children(|ui| {
                        ui.select(&mut draft.scope, &scopes).w_fill();
                    });
                }
                dialog_buttons(ui, MOVE, "预览移动")
            })
            .unwrap_or(false);
        if submitted {
            let draft = self.movement.take().expect("submitted move draft");
            let requests: Vec<_> = draft
                .variables
                .into_iter()
                .map(|(scope, name)| MoveRequest {
                    name,
                    source: Location {
                        profile_id: draft.source.clone(),
                        scope,
                    },
                    target: match &draft.target {
                        MoveTarget::Local(scope) => Location {
                            profile_id: None,
                            scope: *scope,
                        },
                        MoveTarget::Group(id) => Location {
                            profile_id: Some(id.clone()),
                            scope: draft.scope.unwrap_or(scope),
                        },
                    },
                })
                .collect();
            let plan = self
                .session
                .refresh()
                .and_then(|()| move_batch(&self.session.snapshot, &self.session.state, &requests));
            self.open_preview(ui, plan);
        }
    }
}

fn dialog_buttons(ui: &mut Ui<'_>, id: &str, label: &str) -> bool {
    dialog_buttons_enabled(ui, id, label, true)
}

fn dialog_buttons_enabled(ui: &mut Ui<'_>, id: &str, label: &str, enabled: bool) -> bool {
    ui.row().w_fill().gap(8).justify_end().children(|ui| {
        let cancelled = ui.button("取消").outline().clicked();
        let confirmed = ui.button(label).primary().disabled(!enabled).clicked();
        if cancelled || confirmed {
            ui.close_dialog(id);
        }
        confirmed
    })
}

fn outcome(result: Result<()>, success: &str) -> String {
    result.map_or_else(|error| error.to_string(), |()| success.to_owned())
}
