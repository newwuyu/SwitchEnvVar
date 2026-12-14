# SwitchEnvVar · Windows 环境变量管理与切换

**[下载安装版 · 推荐](https://github.com/newwuyu/SwitchEnvVar/releases/latest/download/SwitchEnvVar-Setup-x64.exe)** · [下载便携版](https://github.com/newwuyu/SwitchEnvVar/releases/latest/download/SwitchEnvVar-Portable-x64.zip) · [发布记录与校验值](https://github.com/newwuyu/SwitchEnvVar/releases/latest) · [使用说明](使用说明.md)

把开发工具链、本地代理和项目变量分别存成配置组，按需组合启用。每次切换前都能预览哪些变量会变、由哪一组管理。比如同时启用「Java 工具链」和「本地代理」后，可以单独关闭代理，保留 Java 环境。

SwitchEnvVar is a Windows environment variable manager built with Rust and CPUI. Combine profiles, edit PATH, and preview changes before applying them.

![SwitchEnvVar 演示界面，Java 工具链和本地代理同时启用，变量表显示各项来源](docs/demo.png)

## 快速开始

Windows 10 / 11 x64 可选两种分发方式。配置组、变更预览、按需提权、托盘和登录自启功能相同。

| 版本 | 适合谁 | 如何更新 |
| --- | --- | --- |
| [安装版](https://github.com/newwuyu/SwitchEnvVar/releases/latest/download/SwitchEnvVar-Setup-x64.exe) | 长期使用，可自选安装目录并从 Windows 的应用列表卸载 | 在「设置」里一键下载安装，自动验签，启动失败时尝试回退 |
| [便携版](https://github.com/newwuyu/SwitchEnvVar/releases/latest/download/SwitchEnvVar-Portable-x64.zip) | 免安装，解压即可使用 | 检查新版本，前往 GitHub 下载后手动覆盖 |

1. 安装版运行 `SwitchEnvVar-Setup-x64.exe`，在 Windows 提示时确认管理员权限。可选择 D 盘上的专用子目录。便携版解压到可写目录，运行 `SwitchEnv.exe`。
2. 默认以普通权限启动。首次启动会创建「我的开发环境」配置组。打开「设置 → 版本与更新」可以查看当前版本号和运行方式。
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
| 导出配置组 | 打开「设置」→「配置组文件」→「导出」，勾选一个或多个组，点击「导出所选」保存 JSON。需要全部时点「全选」。 |
| 导入配置组 | 在「设置」→「配置组文件」中点「导入」，选择 JSON 文件。导入后不会自动启用。 |
| 编辑 `Path` | 逐项添加、删除或调整路径顺序。多个组前置或追加路径时，程序按优先级合并去重。 |
| 组合多个配置组 | 后启用的组默认优先级更高。同一范围内有多个组设置或删除同名变量时，以高优先级组为准。 |
| 修改已启用的组 | 保存编辑后，点击「应用配置组更新」。可以在组菜单中选择「提高到最高优先级」。 |
| 撤销上次修改 | 打开「切换记录」，选择「恢复上次状态」，核对恢复预览。若其他程序改过相关变量，先处理冲突。 |
| 驻留托盘和登录自启 | 关闭主窗口后，双击托盘图标或再次运行程序即可唤回。在「设置」里开启「开机自启」，登录后自动驻留托盘。 |

<details>
<summary>查看按组导出示例</summary>

![导出窗口勾选了 Java 工具链和项目配置，未勾选本地代理](docs/export-profiles.png)

每次打开都从空选开始。导出的 JSON 只包含勾选组的定义和完整变量值，不含启用状态和切换记录。**变量值以明文保存，分享前请核对内容。**

</details>

切换配置组时，当前页面和已选变量保持可见。操作耗时较长时，侧栏显示正在处理的配置组。等待期间可以继续浏览和筛选变量。

**退出程序会保留已生效的环境。** 要停止所有配置组，请右键托盘图标，选择「停用全部配置组」并确认预览。

## 启动与权限

左下角的「设置」汇总启动权限、版本更新和使用帮助，右上角显示当前进程的实际权限。从 v0.5.1 起，导入和导出也移到了「设置」中的「配置组文件」。

- 普通权限可查看用户和系统变量，管理配置组、编辑用户变量、预览变更和检查更新。
- 一次操作需要写入系统变量时，确认前会标明权限要求。即使同时修改多项用户和系统变量，也只请求一次管理员确认。取消后整批不写入，主窗口继续使用普通权限。
- 修改登录任务或安装到受保护的原目录时，按需请求当前账号确认。开机自启开关与管理员启动开关相互独立。
- 「始终以管理员身份运行」默认关闭。开启后，下次手动启动和登录自启均请求管理员权限。取消时本次不启动。再次打开已有实例只会唤回窗口。

<details>
<summary>查看安装版与便携版的设置页</summary>

![安装版在设置页提供应用内更新](docs/settings.png)

![便携版在设置页提供手动更新和下载安装版入口](docs/portable.png)

</details>

## 开机自启指向旧程序时

从便携版改用安装版，或给 EXE 改名后，如果原自启任务仍指向旧文件，请打开「设置 → 开机自启」。

- 旧程序还在时，核对原程序、当前程序和数据目录，选择「切换到当前程序」。取消会保留原任务。
- 旧程序已从本地固定磁盘删除，且确认是本软件为当前账号创建的任务时，安装或开启自启会修复失效路径。无法核实归属时保留原任务。
- 切换只修改登录时启动的程序，原文件和配置不会被移动。要沿用原有配置，建议安装时选择原目录。

<details>
<summary>查看切换开机自启的确认窗口</summary>

![切换开机自启时核对两份程序的路径和数据目录](docs/startup-transfer.png)

</details>

## 升级与卸载

**从旧版或便携版转为安装版**　请先从托盘退出程序，备份整个 `data` 目录，运行[安装程序](https://github.com/newwuyu/SwitchEnvVar/releases/latest/download/SwitchEnvVar-Setup-x64.exe)，选择原程序所在的专用目录。安装程序会识别已有的主程序名，包括 `SwitchEnvVar-update-windows-x64.exe` 和自定义名称。原配置、备份和指向该路径的登录任务都会保留。安装程序会保护应用目录及程序文件，无需修改磁盘根目录或父目录权限。

**安装版更新**　打开「设置 → 检查更新 → 下载并安装」。程序验证 Ed25519 清单签名、Windows 平台、版本、大小与 SHA-256，再按需请求管理员确认。取消后当前程序继续运行。

**便携版更新**　点击「前往下载」，退出托盘程序，只用新版 EXE 覆盖原文件。保留原目录、原文件名和 `data`，尤其是已开启自启时。也可以点「下载安装版」转换为安装版。旧版应用内更新只会替换 EXE，单独下载 EXE 或使用旧版自动更新升级到 v0.6.0 后，未运行安装程序的副本均为便携版。

**卸载安装版**　先从托盘退出，再从 Windows「设置 → 应用」卸载 SwitchEnvVar。默认保留配置、启动偏好、历史和备份，可以选择删除这些数据。卸载会移除对应的登录任务。若希望恢复启用配置组前的环境变量，请先在程序中停用相关组。

旧版更新附件仍保留在发布页，供旧客户端读取。新用户请选择页面顶部的安装版或便携版。

## 从源码构建

安装 Rust 稳定版工具链和 Visual Studio Build Tools 的 C++ 工作负载后，在 Windows PowerShell 中进入仓库目录，运行以下命令。

```powershell
cargo build --locked --features windows-integration --target x86_64-pc-windows-msvc --bin SwitchEnv
.\target\x86_64-pc-windows-msvc\debug\SwitchEnv.exe --demo
```

运行 `cargo test --locked --features windows-integration --target x86_64-pc-windows-msvc --all-targets` 执行测试。使用 PowerShell 7 运行 `.\package-rust-release.ps1`，在 `dist\` 生成安装包和便携 ZIP。首次打包会下载并验证固定版本的 Inno Setup 构建工具和简体中文语言文件。未嵌入正式发布公钥的本地构建只能检查版本和打开发布页。详情见 [Rust 迁移与发布说明](docs/cpui-rust-migration.md)。

## 参与开发

欢迎提交问题和改进。反馈问题时请使用演示数据，真实环境变量值可能包含凭据。参阅[贡献指南](CONTRIBUTING.md)和[版本记录](CHANGELOG.md)。

项目采用 [MIT 许可证](LICENSE)。界面的配置组组织方式参考了 [SwitchHosts](https://github.com/oldj/SwitchHosts)。
