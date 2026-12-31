# 星启 iOS 移植

目标是 iOS / iPadOS 16 及以上的横屏设备。当前是开发版，默认只播放内置的原创星轨 SWF。这个样例用于检查引擎、绘图、输入与暂停恢复，不含游戏文件、正式账号或收费项目。尚未完成 Xcode 整包验证、iPhone 登录或 TestFlight 分发。

## 先在 Mac 上验证

请检出完整仓库。引擎引用 `../AolaLauncher/upstream/ruffle`，授权联调模式还复用了 `../AolaLauncherAndroid` 的入口解析。仅复制 iOS 子目录会缺少源码。

在 Apple Silicon Mac 上准备 Xcode 和 iOS 模拟器、Homebrew、rustup 及 JDK 17。先在 Xcode 中完成首次启动和组件安装。以下命令从仓库根目录执行。

```bash
brew install xcodegen openjdk@17
rustup toolchain install stable
rustup target add aarch64-apple-ios aarch64-apple-ios-sim --toolchain stable
export RUSTUP_TOOLCHAIN=stable
cd AolaLauncherIOS
bash Scripts/check.sh
open XingQi.xcodeproj
```

`check.sh` 运行两组 Rust 离线测试、Swift 会话策略测试、带登录模块的 Swift 类型检查和两套无签名构建。默认 App 构建关闭在线功能。首次构建需联网下载依赖。仓库工作流 `XingQi iOS (unsigned)` 可在 GitHub Actions 手动触发，只做检查，不登录 Apple 或上传 App。

只想打开工程时可在此目录执行 `xcodegen generate`。在 Xcode 中选择 XingQi scheme 和 iPhone 模拟器运行。Rust 静态库由构建阶段按 SDK 编译。真机调试需选自己的 Team，替换 `org.example.XingQi`。工程由 `project.yml` 生成，重新生成会覆盖手改的 Xcode 设置，不要提交证书、私钥、描述文件或账号数据。

## 验收顺序

1. 开启飞行模式，点「离线体验」。星轨应持续运动。按住画面背景变色，松开、拖出画面或系统打断后恢复。检查屏幕四周和安全区留白。
2. 点暂停等待 30 秒再继续，锁屏后解锁并切换横屏方向。观察有无突进、黑屏、声音残留或卡住的按键。反复进出 10 次，用 Instruments 查看内存和 GPU 资源是否回落。
3. 在已获百田明确许可的测试环境下，再使用 `XINGQI_ONLINE=YES bash Scripts/check.sh` 构建。也可在 Xcode 的目标构建设置中将 `XINGQI_ONLINE` 设为 `YES`。该选项同时开启 Swift 登录流程和 Rust 网络模块。仅用获准测试的账号验证登录、验证码、选服、中文输入、音频、过期重登、换号和断线。
4. 分别记录设备、系统、构建号和复现步骤。反馈前删除账号、登录地址中的参数、Cookie 和个人信息。

## 代码与已知限制

- `App/` 使用 UIKit、单场景生命周期、CADisplayLink 和 CAMetalLayer。屏幕回调目标为 60 Hz，逻辑以 SWF 时间轴为准。画面按 960×560 等比适配，最高 2880×1680。当前提供单指直触，未移植安卓虚拟鼠标、双指缩放、控制面板或改模工具。
- `Engine/` 使用独立 8 MiB 栈的 Rust 线程和 wgpu Metal 后端。每次只排队一次重绘，切后台暂停并重置时钟。离线样例无网络依赖，支持有图形设备的主机另跑 `cargo test --locked --manifest-path Engine/Cargo.toml render_offscreen -- --ignored`。
- 在线模式在临时 WKWebView 中打开百田账号页。仅接受游戏站指定 HTTPS 回跳。登录信息限本次会话使用，HttpOnly 内容不暴露给脚本。应用不读取密码输入框，不提供游戏脚本访问系统剪贴板和任意本地文件的接口。
- 登录桥只接受核验过的 AVM2 入口电影。子电影、AVM1、跳转、裸 IP 和非百田域资源受到限制，可能影响实际登录、资源加载或选服。普通资源不携带登录 Cookie。部分下载在退出后可能持续至请求超时，结果不会交给下一次会话。需在获授权环境确认实际 CDN、游戏 Socket、验证码和账号回跳行为。
- 尚未验证 iOS 内存峰值、Metal 真机画面、音频会话、系统字体可用性以及长时间运行表现。当前不提供可安装 IPA。

## TestFlight 发布

[百田游戏许可及服务协议](https://www.100bt.com/about/static/fuwu.html)第四条第 7 款限制未经认可的第三方登录。[苹果审核指南](https://developer.apple.com/cn/app-store/review/guidelines/)第 2.2 和 5.2.2 条涉及外测与第三方服务许可。先确认书面许可覆盖登录、游戏内容、名称、图标、目标地区、TestFlight 和正式发行。外测也要接受审核。当前的离线动画只用于开发验收。

1. 在 Apple Developer 账户中配置签名，使用匹配的 Bundle ID 在 App Store Connect 建立 iOS App 记录。准备隐私政策、支持地址、审核说明、合规测试账号和授权证明。复查远程 SWF 加载、游戏内充值、加密出口合规和第三方许可证。大陆正式上架还需核对[备案和游戏出版材料](https://developer.apple.com/cn/help/app-store-connect/reference/app-information/app-and-compliance-information)。
2. 用 Xcode 的 Product → Archive 创建归档，或在本目录用下列脚本。设置有效的 Team ID、Bundle ID 和递增的构建号。脚本用 Xcode 本机账号自动管理签名，生成本地归档并检查签名与标识，不上传。

```bash
export XINGQI_TEAM_ID='替换为开发团队编号'
export XINGQI_BUNDLE_ID='替换为已注册的标识符'
export XINGQI_BUILD_NUMBER=1
# 仅在已取得相应授权且通过真机联调后启用
export XINGQI_ONLINE=YES
bash Scripts/archive.sh
open "build/XingQi-$XINGQI_BUILD_NUMBER.xcarchive"
```

3. 在 Organizer 验证归档，检查最终隐私报告、签名和版本。当前隐私清单覆盖应用内计时与容器文件元数据，需以最终链接产物复核，尤其要查联机依赖的磁盘空间 API、官方页面数据流和账号披露。
4. 用 [App Store Connect 上传流程](https://developer.apple.com/cn/help/app-store-connect/manage-builds/upload-builds/)分发归档。计划邀请外部玩家时不要选择仅限内部测试的分发模式。先做内部试用，再在 [TestFlight](https://developer.apple.com/cn/help/app-store-connect/test-a-beta-version/testflight-overview/) 填测试信息、创建外测群组、提交审核，通过后再邀请。每个构建最多测试 90 天。
