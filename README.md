# SwitchEnvVar · Windows 环境变量管理与切换

**[直接下载 SwitchEnv.exe · Windows x64](https://github.com/newwuyu/SwitchEnvVar/releases/latest/download/SwitchEnv.exe)** · [便携 ZIP 和校验信息](https://github.com/newwuyu/SwitchEnvVar/releases/latest) · [使用说明](使用说明.md) · [版本记录](CHANGELOG.md)

把开发工具链、本地代理和项目变量分别存成配置组，按需组合启用。每次切换前都能预览哪些变量会变、由哪一组管理。比如同时启用「Java 工具链」和「本地代理」后，可以单独关闭代理，保留 Java 环境。

SwitchEnvVar is a Windows environment variable manager built with Rust and CPUI. Combine profiles, edit PATH, and preview changes before applying them.

![SwitchEnvVar 演示界面，Java 工具链和本地代理同时启用，变量表显示各项来源](docs/demo.png)

## 快速开始

1. 在 Windows 10 或 11 x64 上，[下载单文件版 SwitchEnv.exe](https://github.com/newwuyu/SwitchEnvVar/releases/latest/download/SwitchEnv.exe)，或解压发布页中以 `windows-x64-portable.zip` 结尾的便携包。两者包含同一份程序。要使用一键更新或登录自启，请将程序放在仅管理员可修改的固定目录。
2. 双击程序，默认使用普通权限。首次启动会创建「我的开发环境」配置组。旧版数据只读或首次在受保护目录创建数据时，可能需要用当前账号确认一次管理员权限。
3. 选中配置组，点击「添加变量」。保存后勾选该组，在「变更预览」里核对原值、新值和作用范围，再点「确认应用」。
4. 点击「新建终端」打开使用最新环境的 PowerShell。已打开的终端和应用可能需要重新启动。

想先试用，可以在可写目录解压便携包，打开 PowerShell 运行 `.\SwitchEnv.exe --demo`。演示模式使用独立的 `demo-data` 目录，无需管理员权限，不修改 Windows 环境变量。

<details>
<summary>查看启用 Java 工具链时的变更预览</summary>

![变更预览显示将新增 JAVA_TOOL_OPTIONS，并在用户 Path 前插入 JDK 的 bin 目录](docs/change-preview.png)

</details>

## 日常使用

| 想做什么 | 如何操作 |
| --- | --- |
| 查找和整理变量 | 在「本机环境」按名称、描述、范围或来源筛选。勾选多行可批量移动。 |
| 导入或导出配置组 | 打开「设置」→「配置组文件」，选择「导入」或「导出」。导入后不会自动启用。 |
| 编辑 `Path` | 逐项添加、删除或调整路径顺序。多个组前置或追加路径时，程序按优先级合并去重。 |
| 组合多个配置组 | 后启用的组默认优先级更高。同一范围内有多个组设置或删除同名变量时，以高优先级组为准。 |
| 修改已启用的组 | 保存编辑后，点击「应用配置组更新」。可以在组菜单中选择「提高到最高优先级」。 |
| 撤销上次修改 | 打开「切换记录」，选择「恢复上次状态」，核对恢复预览。若其他程序改过相关变量，先处理冲突。 |
| 驻留托盘和登录自启 | 关闭主窗口后，双击托盘图标或再次运行程序即可唤回。在「设置」里开启「开机自启」，登录后自动驻留托盘。 |

切换配置组时，当前页面和已选变量保持可见。操作耗时较长时，侧栏显示正在处理的配置组。等待期间可以继续浏览和筛选变量。

**退出程序会保留已生效的环境。** 要停止所有配置组，请右键托盘图标，选择「停用全部配置组」并确认预览。

## 启动与权限

左下角的「设置」汇总启动权限、版本更新和使用帮助，右上角显示当前进程的实际权限。从 v0.5.1 起，导入和导出也移到了「设置」中的「配置组文件」。

- 普通权限可查看用户和系统变量，管理配置组、编辑用户变量、预览变更和检查更新。
- 一次操作需要写入系统变量时，确认前会标明权限要求。即使同时修改多项用户和系统变量，也只请求一次管理员确认。取消后整批不写入，主窗口继续使用普通权限。
- 修改登录任务或安装到受保护的原目录时，按需请求当前账号确认。开机自启开关与管理员启动开关相互独立。
- 「始终以管理员身份运行」默认关闭。开启后，下次手动启动和登录自启均请求管理员权限。取消时本次不启动。再次打开已有实例只会唤回窗口。

<details>
<summary>查看普通权限下的设置页</summary>

![启动与权限、版本更新、配置组文件和使用帮助集中在设置页](docs/settings.png)

</details>

## 在原目录更新

从 **v0.5.2** 起，自动更新会保留正在运行的 EXE 的文件名，包括中文、空格和下载时附加的 `(1)`。程序升级、启动验证和回退都使用同一路径，已经指向该路径的登录自启任务继续有效。

主窗口左上角显示当前版本。程序会在后台检查 GitHub 正式版，也可以手动打开 **「设置」→「检查更新」→「下载并安装」**（v0.4.2 的入口在「使用帮助」）。安装完成后程序自动重启，保留原目录的 `data` 和登录自启任务。

- **权限**　从 v0.4.2 起，父目录允许普通用户写入也能原地更新，无需迁移或修改父目录权限。安装目录、程序及更新文件仍需管理员写入保护。若更新进程权限不足，下载验签后会请求当前账号的管理员确认，取消后原版本继续运行。
- **校验与回退**　程序验证更新清单的 Ed25519 签名，并核对版本、文件大小和 SHA-256。新版启动检查失败或未能确认就绪时，更新助手会尝试恢复上一版。

### 旧版提示「找不到可覆盖更新的 SwitchEnv.exe 安装目录」

v0.5.1 及更早版本只识别名为 `SwitchEnv.exe` 的主程序。如果你直接运行了 `SwitchEnvVar-update-windows-x64.exe`，或给程序改过名，旧版会在下载前拦截更新。请手动覆盖一次，**保留原来的文件名**，无需重新设置登录自启。

1. 在托盘菜单中退出旧版，备份整个 `data` 目录。
2. 将[新版 EXE](https://github.com/newwuyu/SwitchEnvVar/releases/latest/download/SwitchEnv.exe) 下载到临时目录。把新文件改成旧程序的完整文件名，再覆盖原位置的旧文件。例如原文件名为 `SwitchEnvVar-update-windows-x64.exe`，就用这个名字覆盖。
3. 从原路径打开程序，核对版本号和已启用的配置组。后续版本可直接在应用内更新。

没有更新入口的旧版、因父目录权限检查被拦截的 v0.4.1 及更早版本，也可以按以上步骤升级。发布页仍保留 `SwitchEnvVar-update-windows-x64.exe`、`.json` 和 `.sig` 的旧下载地址，供已有客户端自动更新。

## 从源码构建

安装 Rust 稳定版工具链和 Visual Studio Build Tools 的 C++ 工作负载后，在 Windows PowerShell 中进入仓库目录，运行以下命令。

```powershell
cargo build --locked --features windows-integration --target x86_64-pc-windows-msvc --bin SwitchEnv
.\target\x86_64-pc-windows-msvc\debug\SwitchEnv.exe --demo
```

运行 `cargo test --locked --features windows-integration --target x86_64-pc-windows-msvc --all-targets` 执行测试。使用 `.\package-rust-release.ps1` 生成便携包，输出位于 `dist\`。未嵌入正式发布公钥的本地构建只能检查版本和打开发布页。详情见 [Rust 迁移与发布说明](docs/cpui-rust-migration.md)。

## 参与开发

欢迎提交问题和改进。反馈问题时请使用演示数据，真实环境变量值可能包含凭据。参阅[贡献指南](CONTRIBUTING.md)和[版本记录](CHANGELOG.md)。

项目采用 [MIT 许可证](LICENSE)。界面的配置组组织方式参考了 [SwitchHosts](https://github.com/oldj/SwitchHosts)。
