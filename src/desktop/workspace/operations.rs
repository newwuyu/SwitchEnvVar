use super::*;
use crate::domain::{EXPAND_STRING, STRING, invariant_uppercase};

impl Workspace {
    pub(super) fn group_id(&self) -> Option<String> {
        match &self.page {
            Page::Profile(id) => Some(id.clone()),
            _ => None,
        }
    }

    pub(super) fn dispatch(&mut self, ui: &mut Ui<'_>, action: Action, preserve: bool) {
        match action {
            Action::Rename(id) => self.open_profile_editor(ui, Some(&id)),
            Action::Duplicate(id) => match self
                .session
                .update_state(|state| state.duplicate_profile(&id))
            {
                Ok(id) => {
                    self.page = Page::Profile(id);
                    self.table.clear_selection();
                    self.status = "已复制配置组".into();
                }
                Err(error) => self.status = error.to_string(),
            },
            Action::RemoveProfile(id) => {
                if self
                    .session
                    .state
                    .active_profile_ids()
                    .any(|active| active == id)
                {
                    self.status = "请先停用此配置组，再删除它。".into();
                    return;
                }
                self.confirmation = Some(Confirmation::RemoveProfile(id));
                ui.open_dialog(CONFIRM);
            }
            _ => {
                let plan = self.plan(&action, preserve);
                if !preserve
                    && matches!(action, Action::Group(_, false) | Action::DisableAll)
                    && let Err(Error::Conflict(message)) = plan
                {
                    self.confirmation = Some(Confirmation::PreserveExternal(action, message));
                    ui.open_dialog(CONFIRM);
                } else {
                    self.open_preview(ui, plan);
                }
            }
        }
    }

    pub(super) fn ownership_filter(&mut self, ui: &mut Ui<'_>) {
        let mut options = vec![
            (OwnershipFilter::All, "全部方式".into()),
            (OwnershipFilter::Local, "本机值".into()),
            (OwnershipFilter::Managed, "配置组管理".into()),
        ];
        for id in self.session.state.active_profile_ids() {
            if let Ok(profile) = self.session.state.profile(id) {
                options.push((
                    OwnershipFilter::Group(id.into()),
                    format!("组 · {}", profile.name),
                ));
            }
        }
        if !options.iter().any(|(value, _)| *value == self.owner_filter) {
            self.owner_filter = OwnershipFilter::Managed;
        }
        ui.select(&mut self.owner_filter, &options)
            .w(152)
            .aria_label("应用方式或配置组");
    }

    pub(super) fn open_profile_editor(&mut self, ui: &mut Ui<'_>, id: Option<&str>) {
        let profile = id.and_then(|id| self.session.state.profile(id).ok());
        if id.is_some() && profile.is_none() {
            return;
        }
        self.profile_editor = Some(ProfileEditor::new(profile));
        ui.open_dialog(PROFILE_EDITOR);
    }

    pub(super) fn profile_dialog(&mut self, ui: &mut Ui<'_>) {
        if !ui.is_dialog_open(PROFILE_EDITOR) {
            self.profile_editor = None;
            return;
        }
        let Some(editor) = &mut self.profile_editor else {
            return;
        };
        if !editor.show(ui) {
            return;
        }
        if editor.name.trim().is_empty()
            || editor.name.encode_utf16().count() > 60
            || editor.note.encode_utf16().count() > 200
        {
            editor.error = "请填写配置组名称，最多 60 个字符。说明最多 200 个字符。".into();
            return;
        }
        let result = self.session.update_state(|state| {
            if let Some(id) = &editor.edit_id {
                state.rename_profile(id, &editor.name, &editor.note)?;
                Ok(id.clone())
            } else {
                state.create_profile(&editor.name, &editor.note)
            }
        });
        match result {
            Ok(id) => {
                self.page = Page::Profile(id);
                self.table.clear_selection();
                self.status = "已保存配置组".into();
                ui.close_dialog(PROFILE_EDITOR);
            }
            Err(error) => editor.error = error.to_string(),
        }
    }

    pub(super) fn open_entry_editor(&mut self, ui: &mut Ui<'_>, key: Option<(Scope, &str)>) {
        let group = self.group_id();
        let mut description_only = false;
        let entry = key.and_then(|(scope, name)| {
            let state = &self.session.state;
            if let Some(id) = &group {
                return state
                    .profile(id)
                    .ok()?
                    .entries
                    .iter()
                    .find(|entry| {
                        entry.scope == scope
                            && invariant_uppercase(&entry.name) == invariant_uppercase(name)
                    })
                    .cloned();
            }
            let value = self.session.snapshot.get(name, scope);
            if !value.exists {
                return None;
            }
            description_only = protected_name(&value.name)
                || !matches!(value.kind, STRING | EXPAND_STRING)
                || state.owners_of(value.scope, &value.name).next().is_some();
            let description = state.description(scope, name).map(str::to_owned);
            Some(Entry {
                name: value.name,
                value: value.value,
                scope: value.scope,
                kind: value.kind,
                mode: Mode::Set,
                description,
            })
        });
        if key.is_some() && entry.is_none() {
            self.status = "变量已不存在，请重新选择。".into();
            return;
        }
        self.variable_editor = Some(EntryEditor::new(group, entry, description_only));
        ui.open_dialog(VARIABLE_EDITOR);
    }

    pub(super) fn variable_dialog(&mut self, ui: &mut Ui<'_>) {
        if !ui.is_dialog_open(VARIABLE_EDITOR) {
            self.variable_editor = None;
            return;
        }
        let Some(editor) = &mut self.variable_editor else {
            return;
        };
        if !editor.show(ui) {
            return;
        }
        let mut value = editor.entry.clone();
        if value.mode == Mode::Delete {
            value.value.clear();
        }
        let result = if let Some(id) = &editor.group {
            let previous = editor
                .original
                .as_ref()
                .map(|old| (old.scope, old.name.as_str()));
            self.session
                .update_state(|state| state.save_profile_entry(id, previous, value))
                .map(|()| None)
        } else if editor.description_only
            || editor.original.as_ref().is_some_and(|old| {
                let old = Entry {
                    description: value.description.clone(),
                    ..old.clone()
                };
                old == value
            })
        {
            self.session
                .update_state(|state| {
                    state.set_description(value.scope, &value.name, value.description.as_deref());
                    Ok(())
                })
                .map(|()| None)
        } else {
            self.session
                .refresh()
                .and_then(|()| edit(&self.session.snapshot, &self.session.state, &value))
                .map(Some)
        };
        match result {
            Ok(plan) => {
                ui.close_dialog(VARIABLE_EDITOR);
                if let Some(plan) = plan {
                    self.show_preview(ui, plan, PreviewKind::Apply);
                } else {
                    self.status = "已保存变量".into();
                }
            }
            Err(error) => editor.error = error.to_string(),
        }
    }

    pub(super) fn open_move(&mut self, ui: &mut Ui<'_>, selected: Vec<(Scope, String)>) {
        if selected.is_empty() {
            return;
        }
        let source = self.group_id();
        let source_scope = selected[0].0;
        let target = match source.as_ref() {
            Some(id) => self
                .session
                .state
                .profiles
                .iter()
                .find(|profile| profile.id != *id)
                .map_or(MoveTarget::Local(source_scope), |profile| {
                    MoveTarget::Group(profile.id.clone())
                }),
            None => MoveTarget::Local(if source_scope == USER { SYSTEM } else { USER }),
        };
        self.movement = Some(MoveDraft {
            source,
            target,
            scope: None,
            variables: selected,
        });
        ui.open_dialog(MOVE);
    }

    pub(super) fn remove_entry(&mut self, ui: &mut Ui<'_>, scope: Scope, name: &str) {
        if let Some(id) = self.group_id() {
            self.confirmation = Some(Confirmation::RemoveGroupEntry(id, scope, name.into()));
            ui.open_dialog(CONFIRM);
            return;
        }
        let plan = self.session.refresh().and_then(|()| {
            let before = self.session.snapshot.get(name, scope);
            if !before.exists {
                return Err(conflict("变量已不存在，请重新选择。"));
            }
            edit(
                &self.session.snapshot,
                &self.session.state,
                &Entry {
                    name: before.name,
                    scope,
                    kind: before.kind,
                    value: String::new(),
                    description: None,
                    mode: Mode::Delete,
                },
            )
        });
        self.open_preview(ui, plan);
    }

    pub(super) fn confirm_dialog(&mut self, ui: &mut Ui<'_>) {
        if !ui.is_dialog_open(CONFIRM) {
            self.confirmation = None;
            return;
        }
        let Some(action) = &self.confirmation else {
            return;
        };
        let (title, message, button) = match action {
            Confirmation::RemoveProfile(id) => (
                "删除配置组",
                format!(
                    "删除配置组「{}」及其变量。",
                    self.session.state.profile(id).map_or("", |p| &p.name)
                ),
                "删除",
            ),
            Confirmation::RemoveGroupEntry(_, scope, name) => (
                "移除配置组变量",
                format!(
                    "将 {}（{}）从当前配置组移除。更新已启用配置组后会恢复该变量原值。",
                    name,
                    scope_name(*scope)
                ),
                "移除",
            ),
            Confirmation::PreserveExternal(_, reason) => {
                ("保留外部修改", reason.clone(), "保留外部修改并停用")
            }
            Confirmation::ExportSecrets => (
                "导出包含敏感值",
                "配置组的 JSON 导出会保存完整变量值。".into(),
                "继续导出",
            ),
            Confirmation::OverwriteExport(path) => {
                ("覆盖导出文件", format!("覆盖 {}？", path.display()), "覆盖")
            }
        };
        let confirmed = ui
            .dialog(CONFIRM)
            .title(title)
            .children(|ui| {
                ui.text(message);
                dialog_buttons(ui, CONFIRM, button)
            })
            .unwrap_or(false);
        if !confirmed {
            return;
        }
        match self.confirmation.take().expect("confirmed action") {
            Confirmation::RemoveProfile(id) => {
                match self.session.update_state(|state| state.remove_profile(&id)) {
                    Ok(()) => {
                        self.page = self
                            .session
                            .state
                            .profiles
                            .first()
                            .map_or(Page::Local, |profile| Page::Profile(profile.id.clone()));
                        self.table.clear_selection();
                        self.status = "已删除配置组".into();
                    }
                    Err(error) => self.status = error.to_string(),
                }
            }
            Confirmation::RemoveGroupEntry(id, scope, name) => {
                self.status = outcome(
                    self.session
                        .update_state(|state| state.remove_profile_entry(&id, scope, &name)),
                    "已移除配置组内的变量",
                );
            }
            Confirmation::PreserveExternal(action, _) => self.dispatch(ui, action, true),
            Confirmation::ExportSecrets => self.open_file_dialog(ui, FileOperation::Export),
            Confirmation::OverwriteExport(path) => self.export(&path),
        }
    }

    pub(super) fn preview_recovery(&mut self, ui: &mut Ui<'_>) {
        if let Err(error) = self.session.refresh() {
            self.status = error.to_string();
            return;
        }
        let Some(journal) = &self.session.pending else {
            return;
        };
        let mut plan = Plan {
            label: format!("恢复未完成的修改 · {}", journal.transaction.label),
            ..Plan::default()
        };
        for change in &journal.transaction.changes {
            let actual = self
                .session
                .snapshot
                .get(&change.after.name, change.after.scope);
            if actual.same_value(&change.after) {
                plan.changes.push(Change {
                    before: actual,
                    after: change.before.clone(),
                });
            } else if !actual.same_value(&change.before) {
                self.status = format!("{} 已被其他软件修改，恢复记录已保留。", change.after.name);
                return;
            }
        }
        self.show_preview(ui, plan, PreviewKind::Recover);
    }

    pub(super) fn begin_export(&mut self, ui: &mut Ui<'_>) {
        let contains_secrets = self
            .session
            .state
            .profiles
            .iter()
            .flat_map(|profile| &profile.entries)
            .any(|entry| is_secret(&entry.name, &entry.value));
        if contains_secrets {
            self.confirmation = Some(Confirmation::ExportSecrets);
            ui.open_dialog(CONFIRM);
        } else {
            self.open_file_dialog(ui, FileOperation::Export);
        }
    }

    pub(super) fn open_file_dialog(&mut self, ui: &mut Ui<'_>, operation: FileOperation) {
        let dialog = match operation {
            FileOperation::Import => FileDialog::open_file().title("导入配置组"),
            FileOperation::Export => FileDialog::save_file()
                .title("导出配置组")
                .file_name("switchenv-profiles.json"),
        };
        ui.show_file_dialog(JSON_CHOOSER, dialog.filter("SwitchEnvVar JSON", &["json"]));
        self.file_operation = Some(operation);
    }

    pub(super) fn file_dialog(&mut self, ui: &mut Ui<'_>) {
        let Some(operation) = self.file_operation else {
            return;
        };
        let Some(outcome) = ui.file_dialog_outcome(JSON_CHOOSER) else {
            return;
        };
        self.file_operation = None;
        match outcome {
            FileDialogOutcome::Chosen(paths) => {
                let Some(mut path) = paths.first().cloned() else {
                    return;
                };
                match operation {
                    FileOperation::Import => {
                        self.status = match self.session.import_profiles(&path) {
                            Ok(count) => format!("已导入 {count} 个配置组，尚未启用"),
                            Err(error) => error.to_string(),
                        };
                    }
                    FileOperation::Export => {
                        if path.extension().is_none() {
                            path.set_extension("json");
                            if path.exists() {
                                self.confirmation = Some(Confirmation::OverwriteExport(path));
                                ui.open_dialog(CONFIRM);
                                return;
                            }
                        }
                        self.export(&path);
                    }
                }
            }
            FileDialogOutcome::Unavailable => self.status = "无法打开系统文件对话框。".into(),
            _ => {}
        }
    }

    fn export(&mut self, path: &std::path::Path) {
        self.status = outcome(self.session.export_profiles(path), "已导出配置组");
    }

    pub(super) fn open_terminal(&mut self) {
        if self.session.demo {
            self.status = "演示环境使用模拟变量".into();
            return;
        }
        #[cfg(feature = "windows-integration")]
        {
            self.status = outcome(
                super::super::native::open_fresh_terminal(),
                "已打开使用最新环境的 PowerShell",
            );
        }
    }
}
