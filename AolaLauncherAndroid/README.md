# 星启安卓端（ARM64）

这个目录包含 Kotlin 界面和 Android 专用的 Ruffle 模块。完整的 Ruffle 引擎由桌面端和安卓端共用。请检出整个仓库，保留同级的 `AolaLauncher/`。单独下载本目录会缺少核心依赖。

## 本次改进

- **帧率与卡顿**。系统垂直同步回调正常时，逻辑计时器不再额外抢画。回调停顿后启用计时器兜底，长帧后重新对齐。切回前台时重置帧间隔，避免把离开游戏的时间计入慢帧。
- **开销与统计**。用固定容量的环形缓冲保留最近 180 个帧间隔。每帧仍记录数据，平均值、P95 和 P99 每 250 毫秒最多计算一次。
- **显示与触控**。画面和触摸使用同一组物理像素边界。修正奇数宽高时的半像素偏移和右、下黑边误触。小窗口下限制放大镜尺寸。动态分辨率默认关闭，启用后越过上下限会实际调整渲染尺寸。
- **内存**。官方形象目录最多同时处理两张预览，缓存最多 64 张。图标限制为 96×96，海报限制为 168×96，清理后忽略旧请求。压缩资源按流读取并限制长度。Spine 转换复用原有 RGBA 缓冲，安卓端保留 96 MiB 的纹理预算。手动清理和系统内存压力请求会合并到引擎线程处理。统计时分开记录 CPU 侧字节和 GPU 纹理估算值。
- **内存读数**。优先使用系统提供的 VmRSS。回退到进程页数时按系统实际页大小换算，兼容 4 KiB 和 16 KiB 内存页。

## 本地验证

以下命令在 Windows 上使用 PowerShell 7，工作目录为仓库根目录。纯 Rust 测试需要支持 2024 edition 的 Rust 工具链。测试不连接游戏。

```powershell
Set-Location AolaLauncherAndroid
New-Item -ItemType Directory -Force target | Out-Null
rustc --edition=2024 --test host-tests.rs -o target/host-tests.exe
.\target\host-tests.exe
```

这组测试覆盖帧调度、动态分辨率、帧统计、显示边界、手势和回收请求合并。缩略图和 RSS 的单元测试分别保留在 `mod_ui.rs` 和 `mem_gov.rs` 中，不计入上述测试集。

## 编译原生库

准备 Windows Rust 工具链、Java 17 及 Android NDK r27c（27.2.12479018）。确保 Cargo 和 Rust 可在终端使用。把 `JAVA_HOME` 指向 Java 目录，`ANDROID_NDK_HOME` 指向 NDK 根目录。也可将本地工具放在 `.tools/jdk17` 和 `.tools/android-sdk/ndk/27.2.12479018` 下。

```powershell
rustup target add aarch64-linux-android
.\build-android.ps1 -NativeOnly -Profile dev
.\build-android.ps1 -NativeOnly -Profile release
```

上述命令在 `AolaLauncherAndroid/` 执行。首次构建需要下载 Cargo 锁定的依赖，缓存齐全后可加 `-Offline`。原生库默认输出到 `target/build/aarch64-linux-android/debug/` 或 `release/`。脚本用 NDK 的 `llvm-readelf` 检查架构和每个 LOAD 段的对齐。此检查不覆盖 APK 内的 ZIP 对齐或真机加载。

`prepare-ruffle.ps1` 将共用引擎复制到临时目录，再覆盖本目录的工作区清单、锁文件、安卓模块和 2 个渲染文件。Spine 代码与桌面端共用，按目标平台选择纹理预算。构建后仅清理本次生成的副本。修改共用核心时，请核对安卓覆盖文件是否也要同步。

## 完整打包入口

另需 JDK 17、Node.js、Gradle 8.9、Android SDK Platform 34 和 Build Tools 34.0.0。设置 `GRADLE_HOME` 与 `ANDROID_HOME`，或使用 `.tools/gradle` 和 `.tools/android-sdk`。在安卓目录运行 `.\build-android.ps1`，生成的 APK 位于 `dist-apk/`。

未提供发布签名时，现有 Gradle 配置会使用调试签名，仅适合本地测试。不要提交密钥、签名配置、账号信息和日志。不同签名的同包名应用无法直接覆盖安装。当前没有在此分支发布可覆盖上游安装包的安卓版本。

## 真机验收建议

在同一台手机上固定画质和帧率，分别测进战斗、切换亚比、反复翻页、切后台 30 秒后恢复。记录系统实际屏幕刷新率、呈现帧率、P99 和 RSS。再检查黑边、放大镜、双指缩放和横竖屏切换。离线测试无法验证真机的温控、驱动、续航和长时间内存变化。
