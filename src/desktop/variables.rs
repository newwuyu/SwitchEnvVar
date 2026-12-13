use std::collections::BTreeSet;

use cpui::{Sort, SortDirection, TableColumn, Ui};

use crate::domain::{Key, SYSTEM, Scope, invariant_uppercase};

pub(super) struct Row {
    pub name: String,
    pub value: String,
    pub scope: Scope,
    pub detail: String,
    pub description: String,
}

impl Row {
    pub fn key(&self) -> Key {
        Key::new(self.scope, &self.name)
    }
}

pub(super) fn scope_name(scope: Scope) -> &'static str {
    if scope == SYSTEM { "系统" } else { "用户" }
}

pub(super) fn is_secret(name: &str, value: &str) -> bool {
    let key = name.to_ascii_uppercase();
    ["PASSWORD", "PASSWD", "TOKEN", "SECRET", "KEY", "CREDENTIAL"]
        .iter()
        .any(|term| key.contains(term))
        || [
            "sk-",
            "ghp_",
            "github_pat_",
            "xoxb-",
            "xoxa-",
            "xoxp-",
            "xoxr-",
            "xoxs-",
            "glpat-",
        ]
        .iter()
        .any(|prefix| value.starts_with(prefix))
        || value.split_once("://").is_some_and(|(_, rest)| {
            rest.split('/')
                .next()
                .is_some_and(|host| host.contains('@'))
        })
}

pub(super) fn shown_value(name: &str, value: &str, reveal: bool) -> String {
    if value.is_empty() {
        "（空字符串）".into()
    } else if !reveal && is_secret(name, value) {
        "••••••••".into()
    } else {
        value.to_owned()
    }
}

pub(super) enum TableAction {
    Edit(Scope, String),
    Move,
}

#[derive(Default)]
pub(super) struct VariableTable {
    search: String,
    selected: BTreeSet<Key>,
    sort: Option<Sort>,
}

impl VariableTable {
    pub fn clear_selection(&mut self) {
        self.selected.clear();
    }

    pub fn selected<'a>(&self, rows: &'a [Row]) -> impl Iterator<Item = &'a Row> {
        rows.iter()
            .filter(|row| !self.selected.is_empty() && self.selected.contains(&row.key()))
    }

    pub fn search_box(&mut self, ui: &mut Ui<'_>) {
        ui.text_input(&mut self.search)
            .placeholder("查找变量…")
            .aria_label("查找变量")
            .w(150);
    }

    pub fn ui(
        &mut self,
        ui: &mut Ui<'_>,
        variables: &[Row],
        can_change: bool,
        empty_message: &str,
    ) -> Option<TableAction> {
        let query = self.search.trim().to_lowercase();
        let mut visible: Vec<_> = variables
            .iter()
            .filter(|row| {
                query.is_empty()
                    || [
                        row.name.as_str(),
                        row.value.as_str(),
                        row.description.as_str(),
                    ]
                    .iter()
                    .any(|part| part.to_lowercase().contains(&query))
            })
            .collect();
        if let Some(sort) = self.sort {
            visible.sort_by_cached_key(|row| invariant_uppercase(&row.name));
            if sort.direction == SortDirection::Descending {
                visible.reverse();
            }
        }
        let keys: Vec<_> = visible.iter().map(|row| row.key()).collect();
        let mut indices: BTreeSet<_> = keys
            .iter()
            .enumerate()
            .filter_map(|(index, key)| self.selected.contains(key).then_some(index))
            .collect();
        if indices.len() != self.selected.len() {
            self.selected = indices.iter().map(|&index| keys[index].clone()).collect();
            ui.request_repaint();
        }
        let mut all = !visible.is_empty() && self.selected.len() == visible.len();
        let mixed = !all && !self.selected.is_empty();
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .children(|ui| {
                if ui
                    .checkbox(&mut all, "全选当前结果")
                    .disabled(visible.is_empty())
                    .indeterminate(mixed)
                    .changed()
                {
                    self.selected.clear();
                    indices.clear();
                    if all {
                        self.selected.extend(keys.iter().cloned());
                        indices.extend(0..keys.len());
                    }
                    ui.request_repaint();
                }
                ui.text(format_args!(
                    "已选 {} 项 / 共 {} 项",
                    self.selected.len(),
                    visible.len()
                ))
                .muted();
            });
        if visible.is_empty() {
            ui.text(if query.is_empty() {
                empty_message
            } else {
                "没有匹配的变量，请调整搜索词或筛选条件。"
            })
            .muted();
            return None;
        }

        let compact = ui.window_size().0 < 1020.;
        let columns = [
            TableColumn::new("选择").w(44),
            TableColumn::new("变量")
                .w(if compact { 132 } else { 160 })
                .sortable(),
            TableColumn::new("值").w_fill(),
            TableColumn::new("范围").w(56),
            TableColumn::new(if compact {
                "来源"
            } else {
                "应用方式 / 来源"
            })
            .w(if compact { 80 } else { 124 }),
            TableColumn::new("描述").w(114),
        ];
        let columns = if compact { &columns[..5] } else { &columns[..] };
        let mut checkbox_change = None;
        let response = ui.key(&keys, |ui| {
            ui.table(columns, visible.len())
                .h_fill()
                .row_height(34)
                .sort(&mut self.sort)
                .selection(&mut indices)
                .show(|line, index| {
                    let row = visible[index];
                    line.cell(|ui| {
                        let mut checked = self.selected.contains(&keys[index]);
                        if ui
                            .checkbox(&mut checked, "")
                            .tab_stop(false)
                            .aria_label(format_args!("选择 {} {}", scope_name(row.scope), row.name))
                            .changed()
                        {
                            checkbox_change = Some((index, checked));
                        }
                    });
                    line.text(&row.name).mono();
                    line.text(&row.value);
                    line.text(scope_name(row.scope)).muted();
                    line.text(&row.detail);
                    if !compact {
                        line.text(&row.description).muted();
                    }
                    line.tooltip(format_args!(
                        "{}（{}）\n{}\n{}{}{}",
                        row.name,
                        scope_name(row.scope),
                        row.value,
                        row.detail,
                        if row.description.is_empty() { "" } else { "\n" },
                        row.description
                    ));
                })
        });

        if let Some((index, checked)) = checkbox_change {
            if checked {
                indices.insert(index);
            } else {
                indices.remove(&index);
            }
            ui.focus(&response.response());
        }
        if checkbox_change.is_some() || response.changed() || response.sort_changed() {
            self.selected = indices
                .into_iter()
                .filter_map(|index| keys.get(index).cloned())
                .collect();
            ui.request_repaint();
        }
        let can_move = can_change && !self.selected.is_empty();
        let requested_move = ui
            .context_menu(&response.response())
            .children(|ui| {
                ui.menu_item(if self.selected.len() > 1 {
                    "批量移动变量…"
                } else {
                    "移动变量…"
                })
                .disabled(!can_move)
                .clicked()
            })
            .unwrap_or(false);
        if requested_move {
            return Some(TableAction::Move);
        }
        if can_change
            && self.selected.len() == 1
            && let Some(row) = response.activated().and_then(|index| visible.get(index))
        {
            return Some(TableAction::Edit(row.scope, row.name.clone()));
        }
        None
    }
}
