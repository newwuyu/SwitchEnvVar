use super::{
    BTreeSet, CONFIRM, Confirmation, EXPORT, FileOperation, Profile, Ui, Workspace, is_secret,
};

impl Workspace {
    pub(super) fn begin_export(&mut self, ui: &mut Ui<'_>) {
        self.export_selection = Some(BTreeSet::new());
        ui.open_dialog(EXPORT);
    }

    pub(super) fn export_dialog(&mut self, ui: &mut Ui<'_>) {
        if !ui.is_dialog_open(EXPORT) {
            self.export_selection = None;
            return;
        }
        let Some(selected) = self.export_selection.as_mut() else {
            return;
        };
        let profiles = &self.session.state.profiles;
        let max_height = (ui.window_size().1 - 252.).clamp(110., 350.);
        let proceed = ui
            .dialog(EXPORT)
            .title("选择要导出的配置组")
            .children(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .children(|ui| {
                        let mut all = selected.len() == profiles.len();
                        let mixed = !all && !selected.is_empty();
                        if ui.checkbox(&mut all, "全选").indeterminate(mixed).changed() {
                            selected.clear();
                            if all {
                                selected.extend(profiles.iter().map(|p| p.id.clone()));
                            }
                            ui.request_repaint();
                        }
                        ui.text(format_args!(
                            "已选 {} / {} 组",
                            selected.len(),
                            profiles.len()
                        ))
                        .muted();
                    });
                ui.separator();
                ui.scroll().w_fill().max_h(max_height).children(|ui| {
                    ui.column().w_fill().gap(10).children(|ui| {
                        for profile in profiles {
                            ui.key(&profile.id, |ui| profile_row(ui, profile, selected));
                        }
                    });
                });
                ui.separator();
                ui.text("导出文件包含所选组的完整变量值，不含启用状态和历史记录。")
                    .w_fill()
                    .text_sm()
                    .muted();
                super::dialog_buttons_enabled(ui, EXPORT, "导出所选", !selected.is_empty())
            })
            .unwrap_or(false);
        if !proceed {
            return;
        }
        // Freeze exactly what the user chose, in source order. Every subsequent
        // prompt and the file writer receive this same subset, never live state.
        let profiles: Vec<Profile> = profiles
            .iter()
            .filter(|p| selected.contains(&p.id))
            .cloned()
            .collect();
        self.export_selection = None;
        if profiles.is_empty() {
            self.file_status = "没有选中可导出的配置组。".into();
        } else if profiles
            .iter()
            .flat_map(|p| &p.entries)
            .any(|e| is_secret(&e.name, &e.value))
        {
            self.confirmation = Some(Confirmation::ExportSecrets(profiles));
            ui.open_dialog(CONFIRM);
        } else {
            self.open_file_dialog(ui, FileOperation::Export(profiles));
        }
    }
}

fn profile_row(ui: &mut Ui<'_>, profile: &Profile, selected: &mut BTreeSet<String>) {
    ui.row()
        .w_fill()
        .items_center()
        .justify_between()
        .gap(10)
        .children(|ui| {
            // CPUI checkbox labels don't support width constraints. Keep the
            // hit target and the variable count inside the dialog for long names.
            let name = &profile.name;
            const LIMIT: usize = 22;
            let suffix = if name.chars().nth(LIMIT).is_some() {
                "…"
            } else {
                ""
            };
            let mut checked = selected.contains(&profile.id);
            if ui
                .checkbox(&mut checked, format_args!("{name:.LIMIT$}{suffix}"))
                .aria_label(format_args!("选择配置组 {name}"))
                .tooltip(name)
                .changed()
            {
                if checked {
                    selected.insert(profile.id.clone());
                } else {
                    selected.remove(&profile.id);
                }
                ui.request_repaint();
            }
            ui.text(format_args!("{} 个变量", profile.entries.len()))
                .text_sm()
                .muted();
        });
}
