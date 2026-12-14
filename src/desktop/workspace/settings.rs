use super::{FileOperation, HELP, Workspace};
use cpui::Ui;

pub(super) fn admin_token() -> bool {
    #[cfg(feature = "windows-integration")]
    {
        crate::desktop::native::is_elevated()
    }
    #[cfg(not(feature = "windows-integration"))]
    {
        false
    }
}

fn launch_summary(login: Option<bool>, admin: bool) -> &'static str {
    match (login, admin) {
        (Some(true), true) => "下次启动和登录自启均请求管理员权限，取消则本次不启动。",
        (Some(true), false) => "下次启动使用普通权限，登录 Windows 后自动驻留托盘。",
        (Some(false), true) => "下次启动请求管理员权限，取消则本次不启动。登录后不自启。",
        (Some(false), false) => "下次启动使用普通权限，登录后不自启。",
        (None, _) => "无法读取登录任务，请检查 Windows 任务计划程序。",
    }
}

impl Workspace {
    pub(super) fn settings_page(&mut self, ui: &mut Ui<'_>) {
        let demo = self.session.demo;
        let high = !demo && admin_token();
        let busy = self.busy();
        let compact = ui.window_size().1 < 580.;
        let padding = if compact { 9 } else { 14 };
        let gap = if compact { 7 } else { 12 };
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .children(|ui| {
                ui.heading("设置");
                if demo {
                    ui.badge("模拟环境");
                } else if high {
                    ui.badge("当前为管理员权限").warning();
                } else {
                    ui.badge("当前为普通权限").success();
                }
            });
        // A tray action can finish on any page, including Settings.
        if !self.status.is_empty() {
            ui.text(&self.status).muted();
        }
        ui.scroll().fill().children(|ui| {
            ui.column().w_fill().gap(gap).children(|ui| {
                ui.text("启动与权限").font_semibold();
                ui.column()
                    .w_fill()
                    .bordered()
                    .disabled(busy)
                    .p(padding)
                    .gap(10)
                    .children(|ui| {
                        let login = self.startup_toggle(ui, high);
                        ui.separator();
                        let mut enabled = self.always_admin;
                        let changed = toggle(
                            ui,
                            "始终以管理员身份运行",
                            "下次启动生效。关闭时，仅在操作需要权限时请求确认。",
                            &mut enabled,
                            demo,
                        );
                        #[cfg(feature = "windows-integration")]
                        if changed && !demo {
                            match self
                                .session
                                .set_admin_preference(self.always_admin, enabled)
                            {
                                Ok(()) => {
                                    self.always_admin = enabled;
                                    self.settings_status = "启动设置已保存，下次启动生效。".into();
                                }
                                Err(error) => self.settings_status = error.to_string(),
                            }
                        }
                        #[cfg(not(feature = "windows-integration"))]
                        let _ = changed;
                        ui.text(if demo {
                            "演示模式不更改启动设置。"
                        } else {
                            launch_summary(login, self.always_admin)
                        })
                        .text_sm()
                        .muted();
                    });
                if !self.settings_status.is_empty() {
                    ui.text(&self.settings_status);
                }
                ui.text("版本与更新").font_semibold();
                ui.column()
                    .w_fill()
                    .bordered()
                    .disabled(busy)
                    .p(padding)
                    .gap(8)
                    .children(|ui| {
                        #[cfg(feature = "windows-integration")]
                        if let Some(updates) = &mut self.updates {
                            updates.ui(ui, self.update_data.as_deref());
                            return;
                        }
                        ui.text(format!("当前版本 v{}", crate::desktop::VERSION));
                        ui.text("演示模式不检查或安装更新。").muted();
                    });
                ui.text("配置组文件").font_semibold();
                ui.row()
                    .w_fill()
                    .items_center()
                    .bordered()
                    .p(padding)
                    .gap(8)
                    .children(|ui| {
                        ui.text("导入后不会自动启用。可勾选配置组导出为 JSON。")
                            .w_fill()
                            .text_sm()
                            .muted();
                        if ui
                            .button("导入")
                            .outline()
                            .disabled(!self.can_edit())
                            .clicked()
                        {
                            self.file_status.clear();
                            self.open_file_dialog(ui, FileOperation::Import);
                        }
                        let empty = self.session.state.profiles.is_empty();
                        if ui
                            .button("导出")
                            .outline()
                            .disabled(busy || empty)
                            .clicked()
                        {
                            self.file_status.clear();
                            self.begin_export(ui);
                        }
                    });
                if !self.file_status.is_empty() {
                    ui.text(&self.file_status).muted();
                }
                ui.row().w_fill().gap(10).items_center().children(|ui| {
                    if ui.button("使用帮助").outline().clicked() {
                        ui.open_dialog(HELP);
                    }
                    #[cfg(feature = "windows-integration")]
                    for (name, path) in [("GitHub 项目", ""), ("版本记录", "/releases")] {
                        if ui.button(name).ghost().clicked()
                            && crate::desktop::updates::shell_open(
                                &format!("https://github.com/newwuyu/SwitchEnvVar{path}"),
                                "",
                            )
                            .is_err()
                        {
                            self.settings_status = "无法打开浏览器，请检查默认浏览器设置。".into();
                        }
                    }
                });
                ui.text("Ctrl+N 新建配置组 · F5 刷新 · Ctrl+A 全选当前结果")
                    .text_sm()
                    .muted();
            });
        });
    }

    #[cfg(feature = "windows-integration")]
    pub(super) fn apply_startup(&mut self, change: crate::desktop::native::LoginChange) {
        let Some((startup, state)) = &mut self.login_startup else {
            return;
        };
        let result = startup.apply(&change);
        *state = startup.enabled().ok();
        self.settings_status = match result {
            Ok(()) if *state == Some(change.enabled) => {
                if change.repair {
                    "已修复失效的开机自启任务。"
                } else if change.question.is_some() {
                    "开机自启已切换到当前程序。"
                } else if change.enabled {
                    "已开启登录自启。"
                } else {
                    "已关闭登录自启。"
                }
            }
            .into(),
            Ok(()) => "登录任务变更后未能核实，请重新检查。".into(),
            Err(error) => error.to_string(),
        };
    }

    fn startup_toggle(&mut self, ui: &mut Ui<'_>, high: bool) -> Option<bool> {
        #[cfg(feature = "windows-integration")]
        if let Some((startup, state)) = &mut self.login_startup {
            let mut enabled = state.unwrap_or(false);
            let note = if high {
                "登录 Windows 后自动驻留托盘。"
            } else {
                "登录 Windows 后自动驻留托盘。修改登录任务需要管理员确认。"
            };
            if toggle(ui, "开机自启", note, &mut enabled, state.is_none()) {
                self.settings_status.clear();
                match startup.propose(enabled) {
                    Ok(change) if change.question.is_some() => {
                        self.settings_status = "尚未切换，原有登录任务保持不变。".into();
                        self.confirmation = Some(super::Confirmation::SwitchStartup(change));
                        ui.open_dialog(super::CONFIRM);
                    }
                    Ok(change) => self.apply_startup(change),
                    Err(error) => {
                        *state = startup.enabled().ok();
                        self.settings_status = error.to_string();
                    }
                }
            }
            return self.login_startup.as_ref().and_then(|(_, state)| *state);
        }
        let _ = high;
        toggle(
            ui,
            "开机自启",
            "登录 Windows 后自动驻留托盘。",
            &mut false,
            true,
        );
        None
    }
}

fn toggle(ui: &mut Ui<'_>, title: &str, note: &str, enabled: &mut bool, disabled: bool) -> bool {
    let mut changed = false;
    ui.row().w_fill().gap(12).items_center().children(|ui| {
        ui.column().w_fill().gap(2).children(|ui| {
            ui.text(title);
            ui.text(note).text_sm().muted();
        });
        changed = ui
            .switch(enabled, "")
            .aria_label(title)
            .disabled(disabled)
            .changed();
    });
    changed
}

#[test]
fn launch_summary_covers_both_independent_preferences() {
    for login in [false, true] {
        for admin in [false, true] {
            let message = launch_summary(Some(login), admin);
            assert_eq!(message.contains("请求管理员权限"), admin);
            assert_eq!(message.contains("登录后不自启"), !login);
        }
    }
    assert!(launch_summary(None, false).contains("无法读取"));
}
