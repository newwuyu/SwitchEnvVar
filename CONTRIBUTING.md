# 参与 SwitchEnvVar 开发

报告问题时，请说明 SwitchEnvVar 版本、Windows 版本和复现步骤。涉及变量写入、移动或配置组切换时，请提供使用模拟变量的例子，并说明期望结果和实际结果。请检查截图、日志和导出的配置，移除其中的凭据和本机路径。

Windows x64 开发使用稳定版 Rust 和 MSVC。提交前请运行以下检查。

```powershell
cargo fmt --all --check
cargo clippy --locked --features update-test --target x86_64-pc-windows-msvc --all-targets -- -D warnings
cargo clippy --locked --target x86_64-pc-windows-msvc --all-targets -- -D warnings
cargo test --locked --features windows-integration --target x86_64-pc-windows-msvc --all-targets
cargo test --locked --features windows-integration --target x86_64-pc-windows-msvc --lib safety_private_files -- --ignored
.\test-rust-store-compat.ps1
```

文件权限检查使用随机临时目录，需要 Windows 文件系统支持修改访问规则。发布前在可交互的 Windows 桌面用普通用户令牌执行 `.\test-rust-updater.ps1`，需要 PowerShell 7 和 OpenSSL 3，测试会创建并清理独立的登录任务。构建 `switchenv-preview` 后，运行 `.\test-cpui-preview.ps1 -CheckOverflow -MenuTrials 10` 检查每次首次右键的菜单位置、面板可见性和窗口唤回。添加 `-RestackOverflow` 可模拟面板在菜单出现后再次置顶。使用自定义构建目录时通过 `-Executable` 指定预览程序。

修改更新器时，请额外运行 `.\test-rust-updater.ps1 -ApplicationName 'SwitchEnvVar-update-windows-x64.exe'` 和 `.\test-rust-updater.ps1 -ApplicationName '开发环境 [Java] & 工具 (1).EXE'`。测试目录包含另一份相同的程序，覆盖和恢复都只能修改启动时的原文件。

修改 Windows 安装或分发时请阅读[安装包说明](installer/README.md)。构建不执行安装程序。真实安装、覆盖和卸载测试仅在一次性的 GitHub 托管 Windows 运行机上执行。

原 C# 版本仍可使用 `.\build.ps1` 和 `.\test.ps1` 验证，托盘唤回测试为 `.\test-reopen.ps1`。

如果改动涉及变量状态，请在描述中说明对用户变量和系统变量的影响，以及如何恢复原值。开发和验证细节见[开发指南](docs/development.md)。
