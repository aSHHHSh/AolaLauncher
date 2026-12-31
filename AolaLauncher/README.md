# AolaLauncher

奥拉星 Flash 客户端登录器，基于 [Ruffle](https://github.com/ruffle-rs/ruffle)（Rust 编写的 Flash 播放器）。

## 目录结构

| 路径 | 说明 |
|---|---|
| `src/` | 启动器主程序（Rust），产物为 `xingqi-launcher.exe` |
| `login/` | 登录窗（C# + WebView2），产物为 `aola-login.exe` |
| `desktop/` | 源码检查脚本和内存观测工具 |
| `upstream/ruffle/` | 已整合的播放器源码，构建和维护都使用此目录 |
| `assets/` | 图标资源 |

## 构建（Windows）

在 `AolaLauncher` 目录使用 PowerShell 7。需要 Rust、C/C++ 构建工具、Java 17 或更高版本、.NET Framework（`csc`），以及 `rc.exe` 或 `windres.exe`。

```powershell
.\build.ps1 -Profile release
```

构建产物输出到 `dist-release\`。构建前会调用 `desktop/install.ps1` 只读检查关键文件。缺失时，请从本仓库同一版本补齐提示列出的文件，保留其他本地改动。

<<<<<<< HEAD
=======
[查看 05 版贴图复用、慢帧、内存和计时的离线对照记录](bench/Perf05.md)

>>>>>>> d01317b38201fdd6b0c0cf8b6f6a3c6fb50d9c87
## 维护源码

- 播放器功能直接改在 `upstream/ruffle/`。命令行和桌面面板共用 `desktop/src/insight.rs` 和 `desktop/src/recording.rs`，这两个路径均相对于该播放器目录。运行 `cargo test --locked` 可检查快照解析、旧回放兼容性和 JSONL 字段限制。
- `desktop/watch-memory-probe.ps1` 保留为独立的内存观测工具。
- 如需对比官方 Ruffle 基线，可单独运行 `./restore-ruffle.ps1`。它按 `ruffle-revision.txt` 联网下载到新的 `target/ruffle-reference-<提交哈希>/` 目录。目录已存在时脚本会退出。正常构建无需此步骤。

## 运行

运行 `xingqi-launcher.exe`。它需要与 `ruffle_desktop.exe`、`aola-login.exe` 以及 WebView2 相关 DLL 放在同一目录。

## 许可

`upstream/ruffle` 遵循 Ruffle 原项目的许可（MIT / Apache-2.0），详见 `upstream/ruffle/LICENSE.md`。
