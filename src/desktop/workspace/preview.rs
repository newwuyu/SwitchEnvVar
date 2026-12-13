use super::*;
use crate::domain::{EXPAND_STRING, Key as VariableKey, Lease};
use std::collections::BTreeMap;

impl Workspace {
    pub(super) fn open_preview(&mut self, ui: &mut Ui<'_>, plan: Result<Plan>) {
        match plan {
            Ok(plan) if !plan.has_effect() => self.status = "当前配置已生效，无需重复应用。".into(),
            Ok(plan) => self.show_preview(ui, Preview::Apply(plan)),
            Err(error) => self.status = error.to_string(),
        }
    }

    pub(super) fn show_preview(&mut self, ui: &mut Ui<'_>, preview: Preview) {
        self.pending_preview = Some(preview);
        self.preview_reveal = false;
        ui.open_dialog(PREVIEW);
    }

    pub(super) fn preview_dialog(&mut self, ui: &mut Ui<'_>) {
        let Some(preview) = &self.pending_preview else {
            return;
        };
        if !ui.is_dialog_open(PREVIEW) {
            self.pending_preview = None;
            return;
        }
        let plan = preview.plan();
        let inspecting = matches!(preview, Preview::Inspect(_));
        let needs_admin = !self.session.demo
            && !super::admin_token()
            && plan
                .changes
                .iter()
                .any(|change| change.after.scope == SYSTEM);
        let details = preview_rows(plan, self.preview_reveal);
        let body_height = (ui.window_size().1 - 278.).clamp(160., 400.);
        let confirm = ui
            .dialog(PREVIEW)
            .title(if inspecting {
                "切换记录详情"
            } else {
                "变更预览"
            })
            .children(|ui| {
                ui.text(&plan.label)
                    .w_fill()
                    .truncate()
                    .font_semibold()
                    .tooltip(&plan.label);
                let system = plan
                    .changes
                    .iter()
                    .filter(|change| change.after.scope == SYSTEM)
                    .count();
                ui.row().w_fill().items_center().gap(6).children(|ui| {
                    ui.text(format_args!(
                        "涉及 {} 个变量 · {} 项本机改动",
                        details.len(),
                        plan.changes.len()
                    ))
                    .muted();
                    if system > 0 {
                        ui.badge(format_args!("系统 {} 项 · 影响所有账号", system))
                            .warning();
                    }
                });
                ui.scroll().w_fill().max_h(body_height).children(|ui| {
                    ui.column().w_fill().gap(8).children(|ui| {
                        if let Some(order) = order_change(&plan.before_groups, &plan.next_groups) {
                            ui.text(order);
                        }
                        if details.is_empty() && plan.before_groups == plan.next_groups {
                            ui.text("无需改写环境变量。").muted();
                        }
                        for (name, lines) in &details {
                            ui.separator();
                            ui.text(name).font_semibold().mono();
                            for text in lines {
                                ui.text(text);
                            }
                        }
                        if let Some(note) = &plan.composition_note {
                            ui.text(note).text_sm().muted();
                        }
                    });
                });
                ui.checkbox(&mut self.preview_reveal, "显示敏感值");
                if inspecting {
                    if ui.button("关闭").outline().clicked() {
                        ui.close_dialog(PREVIEW);
                    }
                    false
                } else {
                    dialog_buttons(
                        ui,
                        PREVIEW,
                        if needs_admin {
                            "确认应用（需要管理员权限）"
                        } else {
                            "确认应用"
                        },
                    )
                }
            })
            .unwrap_or(false);
        if confirm {
            let preview = self.pending_preview.take().expect("confirmed plan");
            let change = match preview {
                Preview::Apply(plan) => Commit::Apply(plan),
                Preview::Recover(recovery) => Commit::Recover(recovery),
                Preview::Inspect(_) => unreachable!("inspection has no apply button"),
            };
            self.status = self
                .session
                .submit(change, ui.waker())
                .unwrap_or_else(|error| error.to_string());
            ui.request_repaint();
        }
    }
}

fn order_change(before: &[Lease], after: &[Lease]) -> Option<String> {
    if before
        .iter()
        .map(|g| &g.profile_id)
        .eq(after.iter().map(|g| &g.profile_id))
    {
        return None;
    }
    let names = |groups: &[Lease]| {
        if groups.is_empty() {
            return "无".to_owned();
        }
        groups
            .iter()
            .map(|g| g.profile_name.as_str())
            .collect::<Vec<_>>()
            .join(" → ")
    };
    Some(format!(
        "优先级（从低到高）\n原先　{}\n现在　{}",
        names(before),
        names(after)
    ))
}

fn kind_label(kind: i32) -> &'static str {
    if kind == EXPAND_STRING {
        "REG_EXPAND_SZ"
    } else {
        "REG_SZ"
    }
}

fn operation(entry: &Entry, reveal: bool) -> String {
    let mode = match entry.mode {
        Mode::Set => "设置",
        Mode::Append => "追加",
        Mode::Prepend => "前置",
        Mode::Delete => return "删除变量".into(),
    };
    format!(
        "{mode} · {} · {}",
        kind_label(entry.kind),
        shown_value(&entry.name, &entry.value, reveal)
    )
}

fn entry_preview(entry: Option<&Entry>, reveal: bool) -> String {
    let Some(entry) = entry else {
        return "（无组定义）".into();
    };
    let mut result = operation(entry, reveal);
    if let Some(note) = &entry.description {
        result.push_str(&format!(" · {note}"));
    }
    result
}

fn preview_value(value: &Variable, reveal: bool) -> String {
    if !value.exists {
        return "（不存在）".into();
    }
    shown_value(&value.name, &value.value, reveal)
}

fn ownership(groups: &[Lease]) -> BTreeMap<VariableKey, Vec<(&Lease, &Entry)>> {
    let mut result = BTreeMap::<_, Vec<_>>::new();
    for group in groups {
        for entry in group.entries() {
            result
                .entry(VariableKey::new(entry.scope, &entry.name))
                .or_default()
                .push((group, entry));
        }
    }
    result
}

fn owner_label(entries: &[(&Lease, &Entry)]) -> String {
    if entries.is_empty() {
        return "本机".into();
    }
    entries
        .iter()
        .map(|(group, _)| group.profile_name.as_str())
        .collect::<Vec<_>>()
        .join(" → ")
}

fn preview_rows(plan: &Plan, reveal: bool) -> Vec<(String, Vec<String>)> {
    let mut rows: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    let mut add = |name: &str, line: String| {
        rows.entry(crate::domain::invariant_uppercase(name))
            .or_insert_with(|| (name.to_owned(), Vec::new()))
            .1
            .push(line);
    };
    for change in &plan.changes {
        let (before, after) = (&change.before, &change.after);
        let kind = if before.exists && after.exists && before.kind != after.kind {
            format!(
                " · {} → {}",
                kind_label(before.kind),
                kind_label(after.kind)
            )
        } else if after.exists && !before.exists {
            format!(" · {}", kind_label(after.kind))
        } else {
            String::new()
        };
        let scope = scope_name(after.scope);
        if before.exists && after.exists && before.value == after.value {
            add(&after.name, format!("{scope}{kind} · 值保持不变"));
        } else {
            let verb = if !after.exists {
                "移除"
            } else if before.exists {
                "替换"
            } else {
                "新增"
            };
            add(
                &after.name,
                format!(
                    "{scope} · {verb}{kind}\n{} → {}",
                    preview_value(before, reveal),
                    preview_value(after, reveal)
                ),
            );
        }
    }
    if !crate::domain::same_groups(&plan.before_groups, &plan.next_groups) {
        let old = ownership(&plan.before_groups);
        let new = ownership(&plan.next_groups);
        let keys: std::collections::BTreeSet<_> = old.keys().chain(new.keys()).collect();
        for key in keys {
            let before = old.get(key).map(Vec::as_slice).unwrap_or_default();
            let after = new.get(key).map(Vec::as_slice).unwrap_or_default();
            let &(_, entry) = after
                .first()
                .or_else(|| before.first())
                .expect("union of managed keys");
            let scope = scope_name(entry.scope);
            if !before
                .iter()
                .map(|(g, _)| &g.profile_id)
                .eq(after.iter().map(|(g, _)| &g.profile_id))
            {
                add(
                    &entry.name,
                    format!(
                        "{scope} · 管理方　{} → {}",
                        owner_label(before),
                        owner_label(after)
                    ),
                );
            }
            for (group, next) in after {
                if let Some((_, previous)) = before
                    .iter()
                    .find(|(old, _)| old.profile_id == group.profile_id)
                    && previous != next
                {
                    add(
                        &entry.name,
                        format!(
                            "{scope} · {} 的已应用定义\n{} → {}",
                            group.profile_name,
                            operation(previous, reveal),
                            operation(next, reveal)
                        ),
                    );
                }
            }
        }
    }
    for change in &plan.profile_changes {
        if let Some(entry) = change.after.as_ref().or(change.before.as_ref()) {
            add(
                &entry.name,
                format!(
                    "{} · {} 组定义\n{} → {}",
                    scope_name(entry.scope),
                    change.profile_name,
                    entry_preview(change.before.as_ref(), reveal),
                    entry_preview(change.after.as_ref(), reveal)
                ),
            );
        }
    }
    for change in &plan.description_changes {
        add(
            &change.name,
            format!(
                "{} · 描述　{} → {}",
                scope_name(change.scope),
                change.before.as_deref().unwrap_or("（无）"),
                change.after.as_deref().unwrap_or("（无）")
            ),
        );
    }
    rows.into_values().collect()
}
