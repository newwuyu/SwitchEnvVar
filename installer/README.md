# Windows x64 安装与验证

在已安装 Rust 和 MSVC 工具链的 Windows 上，从仓库根目录用 PowerShell 7 执行 `.\package-rust-release.ps1`。脚本只生成文件，不会安装程序。

- `SwitchEnvVar-Setup-x64.exe` 是带简体中文界面的 Inno Setup 安装包。支持本地固定磁盘的专用目录、覆盖安装和保留数据卸载。
- `SwitchEnvVar-Portable-x64.zip` 适合免安装使用。它与带版本号的 ZIP 来自同一份归档。
- `SwitchEnv.exe` 是两种方式共用的程序。工作流会保留旧更新附件及其签名，供已有客户端使用。

编译器使用 [Tools.InnoSetup](https://www.nuget.org/packages/Tools.InnoSetup/6.7.3) 提供的 Inno Setup 6.7.3，中文消息取自[同一版本的翻译](https://github.com/jrsoftware/issrc/blob/is-6_7_3/Files/Languages/Unofficial/ChineseSimplified.isl)。脚本校验两个下载文件的 SHA-256，在 `target/installer-tools` 下提取临时编译器，打包后清理。升级依赖时请同时查验来源、编译器签名和文件摘要。

## 安装边界

安装包使用固定的 AppId。安装目录必须是空目录或已有 SwitchEnvVar 专用目录。转换前应从托盘退出并备份原有 `data`。安装程序检查目录链接、已有主程序和未完成的更新，限制对应用目录及 EXE 的写入。父目录只读打开。只有 Windows 安装登记、应用目录和运行路径一致时，设置页才显示安装版。原有登录任务指向原文件名，原目录覆盖或应用内更新均沿用该路径。自 v0.6.1 起，安装程序也会识别旧版遗留的同账号任务。对可确认归属的失效入口自动修复。有效的旧程序需要交互确认，静默安装保留原任务。

卸载默认保留用户数据。静默卸载仅在明确传入 `/PURGEDATA=1` 时删除应用管理的配置、偏好和备份，保留无关文件。卸载不会修改 Windows 环境变量。

## 验收

GitHub 的手动构建和版本标签构建会执行 `test-install.ps1`。脚本限定在 GitHub 托管的临时 Windows 运行机，遇到既有安装登记或同名登录任务时会停止。检查涵盖旧目录转换、同目录重装、安装版与副本识别、父目录权限、登录任务和卸载的两种数据选择。

`SwitchEnv.exe --verify-installation` 可供构建测试检查安装登记和程序保护。退出码 0 表示检查通过，1 表示便携副本或未通过保护检查。该命令不创建数据，不请求管理员权限。
