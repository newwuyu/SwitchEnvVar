use cpui::{TableColumn, Ui};

use super::dialog_buttons;
use crate::domain::{EXPAND_STRING, Entry, Mode, Profile, STRING, SYSTEM, USER, merge_path};

pub(super) const PROFILE_EDITOR: &str = "profile-editor";
pub(super) const VARIABLE_EDITOR: &str = "variable-editor";
const PATH_EDITOR: &str = "path-editor";

pub(super) struct ProfileEditor {
    pub edit_id: Option<String>,
    pub name: String,
    pub note: String,
    pub error: String,
}

impl ProfileEditor {
    pub fn new(profile: Option<&Profile>) -> Self {
        Self {
            edit_id: profile.map(|profile| profile.id.clone()),
            name: profile.map_or_else(|| "新配置组".into(), |p| p.name.clone()),
            note: profile.map_or_else(String::new, |p| p.note.clone()),
            error: String::new(),
        }
    }

    pub fn show(&mut self, ui: &mut Ui<'_>) -> bool {
        let editing = self.edit_id.is_some();
        ui.dialog(PROFILE_EDITOR)
            .title(if editing {
                "配置组设置"
            } else {
                "新建配置组"
            })
            .children(|ui| {
                ui.field("配置组名称").children(|ui| {
                    ui.text_input(&mut self.name).autofocus().w_fill();
                });
                ui.field("说明（可选）").children(|ui| {
                    ui.text_input(&mut self.note).w_fill();
                });
                if !self.error.is_empty() {
                    ui.text(&self.error);
                }
                editor_buttons(
                    ui,
                    PROFILE_EDITOR,
                    if editing { "保存" } else { "创建配置组" },
                )
            })
            .unwrap_or(false)
    }
}

pub(super) struct EntryEditor {
    pub group: Option<String>,
    pub original: Option<Entry>,
    pub entry: Entry,
    pub description_only: bool,
    pub error: String,
    path: Option<PathEditor>,
}

impl EntryEditor {
    pub fn new(group: Option<String>, original: Option<Entry>, description_only: bool) -> Self {
        let entry = original.clone().unwrap_or_else(|| Entry {
            name: String::new(),
            value: String::new(),
            description: None,
            scope: USER,
            mode: Mode::Set,
            kind: STRING,
        });
        Self {
            group,
            original,
            entry,
            description_only,
            error: String::new(),
            path: None,
        }
    }

    pub fn show(&mut self, ui: &mut Ui<'_>) -> bool {
        let fixed_key = self.group.is_none() && self.original.is_some();
        let title = if self.description_only {
            "编辑变量描述"
        } else if self.original.is_some() {
            "编辑变量"
        } else {
            "添加变量"
        };
        let mut description = self.entry.description.clone().unwrap_or_default();
        let available_height = ui.window_size().1 - if self.error.is_empty() { 165. } else { 205. };
        let desired_height = if self.description_only {
            99.
        } else if self.group.is_some() {
            444.
        } else {
            372.
        };
        let body_height = available_height.min(desired_height).max(96.);
        let submit = ui
            .dialog(VARIABLE_EDITOR)
            .title(title)
            .children(|ui| {
                ui.scroll().w_fill().h(body_height).children(|ui| {
                    ui.column().w_fill().gap(12).children(|ui| {
                        if self.description_only {
                            ui.text(format_args!(
                                "{} · {}",
                                self.entry.name,
                                super::scope_name(self.entry.scope)
                            ));
                        } else {
                            ui.field("变量名称").children(|ui| {
                                let input = ui
                                    .text_input(&mut self.entry.name)
                                    .w_fill()
                                    .mono()
                                    .autofocus();
                                if fixed_key {
                                    input.read_only();
                                } else {
                                    input.response();
                                }
                            });
                            let scopes = [
                                (USER, "用户变量 · 当前账号"),
                                (SYSTEM, "系统变量 · 所有账号"),
                            ];
                            ui.field("作用范围").children(|ui| {
                                ui.select(&mut self.entry.scope, &scopes)
                                    .w_fill()
                                    .disabled(fixed_key);
                            });
                            if self.group.is_some() {
                                let modes = [
                                    (Mode::Set, "设置值"),
                                    (Mode::Prepend, "前置列表"),
                                    (Mode::Append, "追加列表"),
                                    (Mode::Delete, "删除变量"),
                                ];
                                ui.field("应用方式").children(|ui| {
                                    ui.select(&mut self.entry.mode, &modes).w_fill();
                                });
                            }
                            if self.entry.mode != Mode::Delete {
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .justify_between()
                                    .children(|ui| {
                                        ui.text("变量值");
                                        if ui.button("逐项编辑列表").ghost().clicked() {
                                            self.path = Some(PathEditor::new(&self.entry.value));
                                            ui.open_dialog(PATH_EDITOR);
                                        }
                                    });
                                ui.text_input(&mut self.entry.value)
                                    .multiline(3)
                                    .mono()
                                    .aria_label("变量值")
                                    .w_fill();
                                let mut expanded = self.entry.kind == EXPAND_STRING;
                                if ui
                                    .checkbox(&mut expanded, "展开 %变量名% 引用（REG_EXPAND_SZ）")
                                    .changed()
                                {
                                    self.entry.kind = if expanded { EXPAND_STRING } else { STRING };
                                }
                            }
                        }
                        ui.field("变量描述（可选）").children(|ui| {
                            ui.text_input(&mut description).w_fill();
                        });
                    });
                });
                if !self.error.is_empty() {
                    ui.text(&self.error)
                        .w_fill()
                        .truncate()
                        .tooltip(&self.error);
                }
                editor_buttons(ui, VARIABLE_EDITOR, "保存")
            })
            .unwrap_or(false);
        self.entry.description = if submit {
            (!description.trim().is_empty()).then(|| description.trim().to_owned())
        } else {
            (!description.is_empty()).then_some(description)
        };
        if let Some(path) = &mut self.path {
            if let Some(value) = path.show(ui) {
                self.entry.value = value;
            }
            if !ui.is_dialog_open(PATH_EDITOR) {
                self.path = None;
            }
        }
        submit
    }
}

fn editor_buttons(ui: &mut Ui<'_>, key: &str, label: &str) -> bool {
    ui.row().w_fill().gap(8).justify_end().children(|ui| {
        if ui.button("取消").outline().clicked() {
            ui.close_dialog(key);
        }
        ui.button(label).primary().clicked()
    })
}

struct PathEditor {
    paths: Vec<String>,
    selected: Option<usize>,
    input: String,
}

impl PathEditor {
    fn new(value: &str) -> Self {
        Self {
            paths: parts(value).map(str::to_owned).collect(),
            selected: None,
            input: String::new(),
        }
    }

    fn show(&mut self, ui: &mut Ui<'_>) -> Option<String> {
        ui.dialog(PATH_EDITOR)
            .title("逐项整理 PATH")
            .children(|ui| {
                let columns = [TableColumn::new("目录").w_fill()];
                let table = ui
                    .table(&columns, self.paths.len())
                    .h(168)
                    .selected(&mut self.selected)
                    .show(|row, i| {
                        row.text(&self.paths[i]).mono();
                    });
                if table.changed()
                    && let Some(index) = self.selected
                {
                    self.input.clone_from(&self.paths[index]);
                }
                ui.row().gap(6).children(|ui| {
                    let can_up = self.selected.is_some_and(|i| i > 0);
                    let can_down = self.selected.is_some_and(|i| i + 1 < self.paths.len());
                    if ui.button("上移").outline().disabled(!can_up).clicked()
                        && let Some(i) = self.selected
                    {
                        self.paths.swap(i, i - 1);
                        self.selected = Some(i - 1);
                    }
                    if ui.button("下移").outline().disabled(!can_down).clicked()
                        && let Some(i) = self.selected
                    {
                        self.paths.swap(i, i + 1);
                        self.selected = Some(i + 1);
                    }
                    if ui
                        .button("移除")
                        .outline()
                        .disabled(self.selected.is_none())
                        .clicked()
                        && let Some(i) = self.selected.take()
                    {
                        self.paths.remove(i);
                        self.input.clear();
                    }
                    if ui.button("保序去重").outline().clicked() {
                        self.paths = parts(&merge_path("", &self.paths.join(";"), false))
                            .map(str::to_owned)
                            .collect();
                        self.selected = None;
                        self.input.clear();
                    }
                });
                ui.text_input(&mut self.input)
                    .placeholder("输入目录或粘贴分号分隔的列表")
                    .mono()
                    .autofocus()
                    .w_fill();
                ui.row().gap(6).children(|ui| {
                    if ui
                        .button("添加")
                        .outline()
                        .disabled(self.input.trim().is_empty())
                        .clicked()
                    {
                        self.paths.extend(parts(&self.input).map(str::to_owned));
                        self.input.clear();
                        self.selected = None;
                    }
                    let editable = self.selected.is_some() && parts(&self.input).count() == 1;
                    if ui
                        .button("更新选中项")
                        .outline()
                        .disabled(!editable)
                        .clicked()
                        && let Some(i) = self.selected
                    {
                        self.paths[i] = self.input.trim().to_owned();
                    }
                });
                dialog_buttons(ui, PATH_EDITOR, "保存列表").then(|| self.paths.join(";"))
            })
            .flatten()
    }
}

fn parts(value: &str) -> impl Iterator<Item = &str> {
    value
        .split([';', '\r', '\n'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
}
