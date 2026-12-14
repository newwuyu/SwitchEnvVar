# SwitchEnvVar 的 CPUI / Rust 迁移设计

已确认设计 · 2026-12-10 · SwitchEnvVar 0.2.3（`fee9cec`）和 CPUI 0.2.0（`e87a56d`）

SwitchEnvVar 将迁为一个面向 Windows 10/11 x64 的 Rust 便携程序。CPUI 提供窗口、控件、布局和输入。Rust 业务层负责配置组组合、预览、写入和恢复，Win32 适配层负责注册表、权限、计划任务、单实例和托盘。首要验证是 Windows 上的后台唤回和现有数据的双向兼容。

## 已确认的迁移范围

- 首个 Rust 正式版支持原目录覆盖升级。沿用 `SwitchEnv.exe`、现有数据目录、已启用配置组、历史、待恢复事务和登录自启。用最新状态验证回退到 C# 0.2.3。[升级与回退决策](adr/0001-in-place-rust-upgrade.md)
- 保留现有页面结构和操作流程。控件、排版与视觉按 CPUI 重做，沿用用户熟悉的导航、表格选择、预览和确认行为。[现行使用说明](../使用说明.md)
- v0.5.0 默认使用普通权限，系统变量写入、受保护的登录任务和原地更新按需申请权限。提权和计划任务继续核对账号 SID。[权限决策](adr/0003-on-demand-elevation.md)
- 主变量表使用紧邻表头的工具栏承载三态全选框。保留半选提示、Ctrl+A、仅全选当前筛选结果和现有多选操作。
- 先交付纯模拟的便携预览包，再在隔离的 Windows 测试环境验收候选版的真实写入、覆盖升级、登录自启和回退。
- 首个正式包发布与验收范围为 Windows 10/11 x64，构建目标为 `x86_64-pc-windows-msvc`。现行 WPF 包使用 AnyCPU 构建。[现行构建脚本](../build.ps1)

## CPUI 适配性

| 能力 | 对 SwitchEnvVar 的影响 |
| --- | --- |
| Rust 原生窗口、即时模式布局、CPU 渲染 | 从页面状态构建 UI，交互生成命令。搜索、选择和表单草稿由应用持有，注册表读写与持久化由命令处理器执行。上游标记 Windows 10 起已验证，实际内存、冷启动和长表滚动以本应用实测为准。[上游说明](https://github.com/DEEIX-AI/cpui/tree/v0.2.0) |
| 表格、多选和控件 | `Table` 有 Ctrl、Shift、Ctrl+A 和右键多选行为，选择接口使用行索引。变量表、预览和历史优先使用 `Table`，变量表的三态全选框放在紧邻表头的工具栏。本机和配置组变量按应用持有的稳定键保留选择，行索引随当前可见顺序映射。原型验证筛选与排序后的选择、复选框点击后的键盘焦点及无障碍行为。[表格源码](https://github.com/DEEIX-AI/cpui/blob/v0.2.0/crates/cpui/src/ui/table.rs) · [多选测试](https://github.com/DEEIX-AI/cpui/blob/v0.2.0/crates/cpui/tests/integration/table_selection.rs) |
| 文本、PATH 编辑、文件对话框 | 用 `TextInput`、`List`、按钮和 `Dialog` 实现变量、组编辑、确认预览与 PATH 逐项编辑。先复现添加、更新、删除、上移、下移和保序去重。JSON 导入导出使用系统文件选择器。导出如需补 `.json` 后缀，覆盖确认应针对最终文件名。0.2.0 改进了 CJK 字体回退和输入法预编辑，需实测微软拼音候选窗、多行输入和 Windows 100%／150% 缩放。[0.2.0 发布说明](https://github.com/DEEIX-AI/cpui/releases/tag/v0.2.0) · [Windows 文件对话框](https://github.com/DEEIX-AI/cpui/blob/v0.2.0/crates/cpui/src/platform/windows/file_dialog.rs) |
| Windows 窗口生命周期 | `visible(false)`、`hide_window`、`focus_window`、关闭拦截和 `Waker` 能支撑后台生命周期。托盘图标、Explorer 重启后重新注册、二次启动通知和确认由应用负责。[CPUI 窗口控制](https://github.com/DEEIX-AI/cpui/blob/v0.2.0/crates/cpui/src/app.rs) · [上游路线图](https://github.com/DEEIX-AI/cpui/blob/v0.2.0/docs/roadmap.md#L43-L51) |

依赖建议固定 `cpui = "=0.2.0"` 并提交 `Cargo.lock`。上游声明 Rust 1.89 起支持，实际 CI 工具链以 Windows MSVC 锁定构建通过为准。CPUI 为 Apache-2.0，发布时检查所分发依赖的许可证与公告。[上游工作区清单](https://github.com/DEEIX-AI/cpui/blob/v0.2.0/Cargo.toml) · [许可证](https://github.com/DEEIX-AI/cpui/blob/v0.2.0/LICENSE) · [NOTICE](https://github.com/DEEIX-AI/cpui/blob/v0.2.0/NOTICE)

## Rust 模块

使用一个 Cargo 包，库入口供兼容和事务测试复用，GUI 二进制在启动时组装适配器。保持现有业务边界，统一主窗口、快捷键和托盘菜单的命令入口。

| 模块 | 职责与现有依据 |
| --- | --- |
| `domain` | 变量标识、原始值、配置组、已应用定义、恢复基准、PATH 合并、优先级、单个和批量移动。规划以环境快照与状态为输入，产生可预览的变更。[Core.cs](../Core.cs) · [Groups.cs](../Groups.cs) · [Moves.cs](../Moves.cs) · [Descriptions.cs](../Descriptions.cs) |
| `application` | 持有操作状态、准备和确认预览、执行、恢复、导入导出，串行化修改命令。复用现有环境和存储接口的职责边界。[Core.cs](../Core.cs) · [Controller.cs](../Controller.cs) |
| `store` | 使用 `serde` 和显式的旧格式结构读取、转换、写回状态和恢复记录。文件替换、备份及出错处理集中在这里。[Store.cs](../Store.cs) |
| `windows` | 通过 Rust Windows bindings 封装 Win32 和 Task Scheduler COM。处理注册表、广播、新终端、SID、UAC、托盘和互斥。演示后端使用模拟环境和独立数据目录。[WindowsEnvironment.cs](../WindowsEnvironment.cs) · [WindowsStartup.cs](../WindowsStartup.cs) · [AdminBootstrap.cs](../AdminBootstrap.cs) · [InstanceActivation.cs](../InstanceActivation.cs) |
| `ui` | CPUI 主窗口、导航、变量表、PATH 编辑、导入导出、历史、变更预览及恢复。每帧构建控件，用户事件发送一次命令，执行结果再更新界面。[MainWindow.xaml](../MainWindow.xaml) · [Dialogs.cs](../Dialogs.cs) |

主窗延续“左侧配置组和启用开关，右侧本机／组定义／切换记录”的操作路径。变量表以作用范围与规范化名称标识一行。刷新保留仍可见选择，筛选清掉隐藏选择，切页或切组时清空。工具栏全选框与表格内 `Ctrl+A` 只处理当前结果，文本输入拥有自己的 `Ctrl+A`。保留敏感变量遮蔽、描述搜索、来源筛选、影响范围提示和批量预览。[现行使用说明](../使用说明.md)

## 事务与已有数据

1. **规划**。预览时读取环境与当前状态，计算受影响的值、组顺序、管理归属、定义和描述。确认时再次检查前置条件，包括值未变化但归属改变的键。
2. **提交**。先持久化 `pending.json`，再逐键核对和写入注册表。提交前核对所有受影响键，原子替换 `state.json` 并记录同一事务 ID，随后清理日志和广播变更。
3. **恢复**。失败后逆序检查实际值，仅回滚仍等于本事务写入结果的项目。已恢复的跳过，遇到第三方值时保留该值与待恢复记录。历史中已有事务 ID 时只清理残留日志。启动只识别恢复状态，未完成的事务由用户明确触发恢复，当前组定义不会自动重新应用。

按现有语义保留 `REG_SZ` / `REG_EXPAND_SZ`、`%VAR%`、空字符串与缺失的区别。用户和系统同名变量是两个键。PATH 合并保留顺序、去重及盘符根路径语义，用 C# 的真实用例对照 Windows 大小写与 UTF-16 边界表现。[规划、执行和恢复](../Core.cs) · [注册表读写](../WindowsEnvironment.cs) · [原有验证](verification.md)

例如，工具链组已前置旧 JDK 路径，代理组随后追加另一条路径，用户又保存了尚未应用的新 JDK 路径。此时停用代理组应保留旧 JDK 的已应用结果，恢复最近一次修改应找回先前的叠加结果。此场景同时验证组定义、已应用定义和恢复基准。[组合规划](../Groups.cs)

首个 Rust 正式版继续写 V2，保留 `state.json`、`pending.json`、`backups/` 和兼容的 JSON 导出。适配器处理 PascalCase 字段、`LocalDescriptions` 的键值对数组，以及缺省、`null`、显式空列表的不同含义。读 V1 时由记录的已应用值接续管理，同步迁移历史和待恢复事务，并保留尚未应用的组编辑。用旧版生成的合成数据验证读取，用 Rust 生成的状态、待恢复事务和导出验证旧版 0.2.3 能接手。回退替换程序时保留与当前注册表对应的最新数据，恢复旧备份是另一个需要预览的操作。[数据模型](../Core.cs) · [旧版转换](../Groups.cs) · [文件存储](../Store.cs)

## Windows 运行方式

沿用 `SwitchEnv.exe`、相邻 `data`、`--data-dir`、`--demo`、`--startup`、`--expected-user-sid` 及现有计划任务的路径和参数协议。普通启动读取独立的 `settings.json` 并核对 SID。继续区分 Windows 会话、账号和数据目录，兼容旧版实例互斥与“请求显示／已显示”事件。重复自启静默退出，手动重复启动唤回现有窗口。原路径任务继续使用 `SwitchEnv.Startup.<SID>`、交互式令牌与普通运行级别，旧 Run 项只在匹配且任务注册成功后迁移。覆盖升级和回退均先退出当前实例，再在相同目录启动替换后的程序。[启动入口](../App.cs) · [实例协议](../InstanceActivation.cs) · [自启任务](../WindowsStartup.cs)

建议主窗口由 CPUI 管理。Win32 隐藏顶层窗口持有 `Shell_NotifyIconW` 回调并处理 `TaskbarCreated`，用于 Explorer 重建后的图标恢复。托盘消息和单实例事件进队列，通过 CPUI `Waker` 唤起 UI 线程。系统关闭事件被拦截时，CPUI 安排重绘，应用需显式唤醒 `App::update` 执行待处理的隐藏动作。关闭与最小化进入托盘，托盘切换配置组时打开窗口并进入同一个预览流程，退出菜单结束进程并保留已生效的配置。后台唤回以窗口显示为应答条件，前台焦点仍受 Windows 限制。把“新建终端”保留为使用当前环境块打开 PowerShell 的既有入口，同时保留环境变更广播。[事件循环源码](https://github.com/DEEIX-AI/cpui/blob/v0.2.0/crates/cpui/src/app/runner.rs) · [Windows 托盘通知](https://learn.microsoft.com/en-us/windows/win32/shell/taskbar#taskbar-creation-notification) · [Windows 前台窗口规则](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setforegroundwindow) · [注册表与终端实现](../WindowsEnvironment.cs)

## 实施顺序与验证

| 阶段 | 验收条件 |
| --- | --- |
| 1. Windows 交互原型 | 在 Windows 桌面上用模拟数据验证隐藏启动、托盘打开、关闭或最小化后唤回、同目录重复手动启动、Explorer 重启恢复图标和显式退出。同一原型验证中文输入、缩放、长变量表、工具栏全选半选、右键多选、键盘导航和 Windows 讲述人。 |
| 2. Rust 业务与存储 | 用 C# 和 Rust 对照同一批样例。至少覆盖三组 PATH 叠加、乱序停用、组定义与已应用定义分离、批量移动一次提交／整体撤销、外部冲突、写入与状态保存失败、崩溃恢复、V1/V2 和导入导出。通用业务测试使用内存环境，注册表测试使用独立临时测试键。 |
| 3. 纯模拟便携预览包 | 预览包只能连接模拟环境，使用独立的演示数据目录和实例标识。即使启动时省略 `--demo`，也使用模拟后端。通过 UI 验收编辑、启用、变更预览、应用、筛选、移动、撤销和重开，并检查产生的文件只落入演示目录或用户明确选择的导出位置。 |
| 4. 实机候选版 | 隔离的 Windows 10 和 11 x64 测试环境用于验收实际用户和系统变量的写入及恢复、权限取消、SID 不匹配、带空格与 Unicode 的路径、新终端、原目录升级、已有自启和带最新状态回退。取消预览和普通启动均保持已生效的环境值。单独的数据目录仍共享系统注册表，隔离使用单独的测试机或虚拟机。 |
| 5. 正式便携包 | 候选版通过数据兼容、窗口生命周期和 Windows 原生行为验收后，发布 x64 正式包。记录冷启动、驻留内存和长表滚动实测结果，并保留 C# 0.2.3 包用于回退。 |

## 实现进度

- Windows x64 原型在 Windows build 26200 验证了 Explorer 托盘注册、隐藏启动、重复自启静默退出、重复手动启动唤回原进程、关闭或最小化后驻留、托盘回调恢复窗口。最小化后唤回会先恢复原生窗口尺寸，再由 CPUI 显示。[托盘回归脚本](../test-cpui-preview.ps1)
- 在同一桌面逐项勾选两个变量，确认表格保留多选、工具栏显示半选，随后用 `Ctrl+A` 选中八行。微软拼音候选窗提交汉字「中」后，表格筛到 `LANG`，选区保留这一行并清除隐藏行。[变量表](../src/desktop/variables.rs)
- Rust 库已移植组定义和应用状态、多组 PATH 叠加、优先级、移动、撤销、事务执行与恢复、V1 读取、V2 保存及配置组导入导出。用实际 C# 0.2.3 存储生成 V1 数据与待恢复事务，由 Rust 恢复并写 V2，再由 C# 读取 Rust 生成的状态、事务日志和导出文件。[迁移测试](../tests/migration.rs) · [双向兼容脚本](../test-rust-store-compat.ps1)

- CPUI 工作区已接入事务引擎和演示文件存储。实测取消预览不产生历史，确认启停修改和恢复模拟 PATH，将两个本机变量移入配置组只产生一条历史，撤销后恢复两个变量和原描述。[CPUI 工作区](../src/desktop/workspace.rs)
- 含 `windows-integration` 功能的候选版接入 Win32 环境注册表、UAC 和 Task Scheduler COM。候选版沿用 `SwitchEnv.exe` 与 C# 的实例互斥和自启任务命名。任务 XML 针对 Unicode 路径、盘符根目录和原目录任务契约的自动检查已通过。[Windows 入口](../src/desktop/native.rs) · [自启实现](../src/desktop/native/startup.rs)
- 在一台 Windows 11 主机上验证了从 WPF 0.2.2 原址覆盖到 Rust 候选版、替换回原程序、再装回候选版。两个版本均由原有计划任务按需启动并成功唤回，`state.json` 和原计划任务 XML 在覆盖及回退检查中一致。候选版的真实注册表写入和全新登录事件仍待验收。
- 对照 WPF 操作入口补齐配置组创建、命名、复制和删除，变量增删改及描述编辑、PATH 逐项编辑、范围和来源筛选、敏感值开关、JSON 导入导出、历史详情、恢复确认、托盘配置组切换和新终端。CPUI 模拟交互测试覆盖了创建组后编辑并应用 PATH、复制和删除配置组、变量编辑与删除及撤销、通过文件选择器导入导出。[界面回归测试](../src/desktop/workspace/tests.rs)

默认构建的 `switchenv-preview.exe` 固定使用程序旁的独立 `demo-data`。传入 `--startup` 可验证隐藏启动。托盘脚本需要能访问当前桌面的 Explorer。候选版和隔离验收包可用下列命令构建。[托盘回归脚本](../test-cpui-preview.ps1) · [隔离包构建脚本](../prepare-cpui-sandbox.ps1)

```powershell
cargo build --locked --target x86_64-pc-windows-msvc --bin switchenv-preview
cargo build --locked --features windows-integration --target x86_64-pc-windows-msvc --bin SwitchEnv
.\prepare-cpui-sandbox.ps1
```

在已启用 Windows Sandbox 的主机打开 `dist\cpui-sandbox\SwitchEnvVar-Upgrade.wsb`。验收脚本只在具有挂载夹具的 `WDAGUtilityAccount` 会话运行，验证从 C# 0.2.3 原目录覆盖升级到候选版，再带着最新数据回退，检查两种作用范围的原始值、任务继承和开关。脚本重启沙盒后，先核验由实际登录自动启动的候选版，再测试手动唤回和回退。程序和夹具以只读方式挂载，逐项结果写入 `dist\cpui-sandbox\results`。[沙盒验收脚本](../tests/sandbox/Run-Upgrade.ps1)

## 通过 GitHub Releases 检查更新

Rust 正式程序启动后在后台检查 GitHub Releases，首次检查延迟约 15 至 45 秒，成功后每 24 小时检查一次。网络异常时后台一小时后再检查。GitHub 限流时使用响应给出的重试时间。主窗口的「设置」显示当前版本，可以手动检查和打开对应的 GitHub 发布页。只提示比当前版本新的已发布正式版，且该版本须上传匹配的 Windows x64 便携包。

在 PowerShell 执行 `./package-rust-release.ps1`，会生成 `dist/SwitchEnvVar-<版本>-windows-x64-portable.zip`，包含 `SwitchEnv.exe` 和许可证。GitHub Actions 会在主分支与合并请求上执行常规检查、Windows 文件权限验证和跨语言存储兼容测试。推送与 Cargo 版本一致的 `v<版本>` 标签后会额外打包并创建签名草稿。手动运行分支工作流可以验证打包，手动选择版本标签则会进入草稿流程。[打包脚本](../package-rust-release.ps1) · [发布工作流](../.github/workflows/rust-release.yml)

发布者在 GitHub 仓库变量 `SWITCHENV_UPDATE_PUBLIC_KEY` 中配置 Ed25519 公钥的 32 字节小写十六进制值，并在 Actions 密钥 `SWITCHENV_UPDATE_SIGNING_KEY` 中配置对应的 PEM 私钥。构建只接收公钥。稳定版发布任务用私钥签署清单，附上清单、签名和从便携包取出的 `SwitchEnv.exe`。客户端发现三项附件后显示「下载并安装」，在替换前校验清单签名、目标平台、大小、版本和 EXE 的 SHA-256。已有客户端只信任其构建时内置的发布公钥。

从 v0.6.0 开始，首选下载为 `SwitchEnvVar-Setup-x64.exe` 与 `SwitchEnvVar-Portable-x64.zip`。前者由 Inno Setup 包装同一份 EXE，后者与版本化 ZIP 完全相同。应用以 Windows 机器级安装登记和当前 EXE 路径判断运行方式。便携版仅提供手动下载，安装版额外经过原有权限、签名和回退检查。构建及隔离验收见[安装包说明](../installer/README.md)。

自 v0.5.2 起，稳定版还提供手动下载用的 `SwitchEnv.exe`。它与便携包内的主程序、旧地址 `SwitchEnvVar-update-windows-x64.exe` 三者逐字节相同。保留旧附件名及对应的 JSON、SIG，已有客户端仍使用原下载协议。

更新助手在主程序退出前，通过 Windows 进程句柄读取实际 EXE 路径，核对安装目录与助手副本的摘要，再用同一个句柄等待程序退出。事务日志保存文件名，仅用于核对目标。缺少文件名的旧日志只匹配 `SwitchEnv.exe`。助手不会按文件名扫描目录或用日志里的路径选择覆盖目标。

程序退出后助手备份旧 EXE，替换同一路径并启动新版做配置读取和托盘注册检查。新版正常进程确认托盘已就绪后，助手才会清理更新事务。检查失败或正常进程在确认前退出时恢复旧程序。更新过程中断时，下次启动从事务记录恢复旧版本。遇到待恢复的环境变量事务时先处理该事务。覆盖及回退均保留现有数据目录和登录任务。

自 0.4.2 起，更新器从上到下打开安装路径的目录句柄，更新期间禁止重命名这些目录。更新助手取得自己的句柄并确认后，前一个进程才释放路径。安装目录、EXE 和暂存内容仍要通过所有者、写权限和链接检查。若需要提权，通过 Windows 的 `runas` 启动安装目录中的原程序，在同一用户身份下再次验证待安装数据和签名。

`test-rust-updater.ps1` 在普通用户令牌下构建两个 Windows x64 测试版本，用一次性密钥签名。测试使用合成配置和专用 Windows 登录任务，核对签名拒绝、覆盖、启动失败回退和中断恢复，并按需启动登录任务。测试使用普通权限任务，实际 Windows 注销和重新登录属于另一次验收。[两版验收脚本](../test-rust-updater.ps1)
