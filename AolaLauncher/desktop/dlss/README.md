# Windows DLSS 超分辨率实验组件

这里维护 10 版本机验证使用的 C 接口。只启用 NVIDIA Streamline 的 DLSS Super Resolution，使用 D3D12 原生命令列表和低分辨率运动矢量。项目 GUID 由本地实验生成，未使用 NVIDIA 分配的游戏编号。普通 Windows 构建、原生画面、FSR 1 和移动端不需要此组件。

## 本地构建

1. 在 Windows 子项目的 `.tools/ucrt64/bin` 准备 MinGW-w64 x64 的 `g++.exe`。本机验证使用 GCC 16.2.0。
2. 在同一子项目的 `.tools/dlss-sdk/streamline/include` 准备已验证的 [NVIDIA Streamline 2.14.16](https://github.com/NVIDIA-RTX/Streamline/releases/tag/v2.14.16) 头文件。SDK、供应商二进制和编译产物均保留在本机。
3. 在 Windows 子项目目录用 PowerShell 7 执行下列命令。每次重建会使用独立目录，脚本会返回产物路径和哈希，不会安装或替换正在使用的文件。

```powershell
$bridge = .\desktop\dlss\Build-Bridge.ps1
$bridge | Format-List
```

在编译实验播放器时使用本次桥接 DLL 的 SHA-256 固定其身份。如果更换编译器、头文件或编译参数，需重新核对哈希。请勿将本机实验 DLL 或 SDK 提交到仓库。

要重建配套的本机实验包，先确保上述头文件、同版官方包的 `bin/x64`、`license.txt`、`3rd-party-licenses.md` 和 [NVIDIA DLSS 许可](https://github.com/NVIDIA/DLSS/blob/main/LICENSE.txt)（保存为 `.tools/dlss-sdk/LICENSE.txt`）均已就绪，并在当前 PowerShell 进程中加载构建环境。在 Windows 子项目目录执行 `.\desktop\dlss\Build-Local.ps1`。脚本核验签名和版本、重建桥接库，将校验值传给正式 release 构建，然后在本机 `target/ash10/packages` 下生成独立目录。它不会下载或更新 SDK。常规 `build.ps1` 不附带这个本地实验入口。不要把 SDK 及其许可纳入开源代码的授权范围。

## 社区版与本机版

社区版公开本项目自行编写的 Rust、WGSL 和 C++ 接入代码及构建脚本。NVIDIA 的 SDK、头文件和运行库未随仓库或社区版 EXE 提供，仍受各自的许可约束。可查阅 [Streamline 许可](https://github.com/NVIDIA-RTX/Streamline/blob/v2.14.16/license.txt) 和 [NVIDIA RTX SDK 许可](https://github.com/NVIDIA/DLSS/blob/main/LICENSE.txt)。

已有按上述步骤在本机生成的完整实验目录时，可在 Windows 子项目内执行下列命令。参数使用相对于 Windows 子项目的目录，里面应有对应的 `build-info.json` 和 `dlss-local`。

```powershell
.\scripts\Build-SingleExe.ps1 -PrivateDlss -LocalBuild '本机实验构建目录'
```

产物仅保存在 `target/private-dlss/`，仅供本机验证，请勿上传。普通双击会尝试在 DX12 上启用 DLSS。11 版默认全屏优先原生锐化，需在 **F1 → 画质与性能 → 全屏画质** 选 **DLSS + 锐化** 才会在全屏使用 DLSS。确认面板已显示执行状态和输入尺寸。

## 调用顺序

所有入口使用同一渲染线程，返回 0 表示成功。调用方在失败时停用实验档并恢复原设置，避免将失效的输出送去显示。

- 创建 D3D12 设备前调用 `ash10_sl_init`。参数为独立插件目录的 UTF-16 绝对路径。该目录允许本组件、sl.interposer.dll、sl.common.dll、sl.pcl.dll、sl.dlss.dll、nvngx_dlss.dll。5 个供应商文件逐一校验固定 SHA-256 和 Windows 信任签名。本地桥接 DLL 由宿主在加载前单独核验。仅加载本地插件，不启用 OTA 或已下载插件。
- 设备创建后调用 `ash10_sl_device`，传入设备、同一设备的 DIRECT 队列和适配器 LUID。传 0 时从设备读取 LUID。以实际设备调用 SDK 查询支持能力。
- `ash10_sl_size` 按目标宽高取得质量档最优输入宽高。窗口尺寸变化时重新调用。每轮绘制实际的新电影帧才调用 `ash10_sl_eval`。调用者持有所有输入和输出的有效引用，按同一队列提交前后工作，在此期间不得交错提交其他线程的命令。
- `ash10_sl_release` 释放当前视口，保留设备供重新进入实验档。退出时调用 `ash10_sl_shutdown`。尺寸变更或释放时会等待在途的评估完成。常规提交使用 6 组命令分配器和围栏，槽位全部忙时返回 21。

## 资源约定

输入和输出均为单采样、单层、单 mip 的二维纹理。下表按评估参数顺序排列。

| 资源 | DXGI 格式 | 使用范围 | 交接状态 |
|---|---|---|---|
| 颜色 | R8G8B8A8_UNORM | 输入尺寸，SDR | ALL_SHADER_RESOURCE |
| 运动 | R16G16_FLOAT | 输入尺寸，由当前指向上一帧，单位为输入像素，不含抖动 | ALL_SHADER_RESOURCE |
| 深度 | R32_FLOAT | 输入尺寸，正交投影，近端 0，远端 1 | ALL_SHADER_RESOURCE |
| 输出 | R8G8B8A8_UNORM | 目标尺寸，允许 UAV | UNORDERED_ACCESS |

SDK 调用前将输入切到 NON_PIXEL_SHADER_RESOURCE。结束后恢复宿主记录的状态并为输出添加 UAV 屏障。抖动参数是屏幕上几何体的实际位移，右和下为正。若通过采样位置表达，符号相反。切换影片或发生不连续变化时主动重置历史。首次评估及超过 250 毫秒的间隔也会重置。

## 验证边界

离屏验证覆盖实际 SR 调用、逐帧读回、尺寸变化和释放后恢复。测试场景提供可解析的遮挡深度及运动数据，游戏画面需要独立验证透明叠层、动画、文字边缘和遮挡恢复。组件使用逐帧资源标签，未接管交换链。当前公开的 SR 参数没有独立的帧耗时字段。短时间的离屏结果不足以判断长期显存趋势或换宠流畅度。
