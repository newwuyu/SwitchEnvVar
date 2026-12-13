# SwitchEnvVar · Windows 环境变量管理与切换

SwitchEnvVar 是一个使用 Rust 和 CPUI 编写的 Windows 环境变量管理器。把开发工具链、代理和项目变量分别保存为配置组，需要时可以同时启用多个组。

SwitchEnvVar manages and switches Windows environment variables with composable profiles, a PATH editor, and change previews.

![SwitchEnvVar 演示界面，显示本机环境和变量描述](docs/demo.png)

## 功能

- 管理当前账号和系统级变量。支持从本机移入配置组、在组间移动，以及批量移动。
- 同时启用多个配置组。配置重叠时按启用顺序计算，也可手动提高指定组的优先级。
- 逐项编辑 `PATH`，预览修改，查看操作记录，恢复上次状态。
- 给变量添加描述，按描述或配置组来源查找变量。
- 从托盘打开窗口，或再次运行程序唤回已有窗口。可选登录自启。
- 在「使用帮助」里检查更新并安装签名的 Windows x64 正式版。新版启动失败时恢复上一版。

## 快速体验

从 [GitHub Releases](https://github.com/newwuyu/SwitchEnvVar/releases) 下载 Windows 10 或 11 x64 便携包。打开 `SwitchEnv.exe` 会请求当前账号的管理员权限。用 `SwitchEnv.exe --demo` 可体验模拟环境。

从 SwitchEnv 升级时，退出旧版，然后覆盖原目录中的程序文件并保留 `data`。新版沿用 `SwitchEnv.exe` 和原有登录任务，可继续使用已有数据和开机自启设置。

登录自启以管理员权限运行。请保护安装目录和程序文件，仅允许受信任的管理员修改。自 0.4.2 起，即使上级目录允许普通用户写入，也可以在受保护的原安装目录更新。设置步骤见[使用说明](使用说明.md)。

## 从源码构建

安装 Rust 稳定版工具链和 Visual Studio Build Tools 的 C++ 工作负载后，在 Windows PowerShell 中进入仓库目录，运行以下命令。

```powershell
cargo build --locked --features windows-integration --target x86_64-pc-windows-msvc --bin SwitchEnv
.\target\x86_64-pc-windows-msvc\debug\SwitchEnv.exe --demo
```

运行 `cargo test --locked --features windows-integration --target x86_64-pc-windows-msvc --all-targets` 验证 Rust 版。使用 `./package-rust-release.ps1` 生成便携包，输出位于 `dist\`。详情见 [Rust 迁移与发布说明](docs/cpui-rust-migration.md)。

## 参与开发

欢迎提交问题和改进。反馈问题时请使用演示数据，真实环境变量值可能包含凭据。参阅[贡献指南](CONTRIBUTING.md)和[版本记录](CHANGELOG.md)。

项目采用 [MIT 许可证](LICENSE)。界面的配置组组织方式参考了 [SwitchHosts](https://github.com/oldj/SwitchHosts)。
