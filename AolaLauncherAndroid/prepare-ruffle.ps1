# 从同一仓库的完整引擎和安卓差异文件创建独立工作区。返回新目录路径。
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$common = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../AolaLauncher/upstream/ruffle'))
$overlay = Join-Path $PSScriptRoot 'upstream/ruffle'
foreach ($file in @(
    "$common/core/Cargo.toml", "$common/tools/asc/asc.jar", "$common/swf/Cargo.toml",
    "$overlay/Cargo.toml", "$overlay/Cargo.lock", "$overlay/android/Cargo.toml",
    "$overlay/core/src/aola_spine.rs", "$overlay/render/wgpu/src/target.rs",
    "$overlay/render/wgpu/src/pixel_bender.rs"
)) {
    if (!(Test-Path -LiteralPath $file -PathType Leaf)) { throw "安卓构建缺少源文件 $file" }
}

# 只复制源码，不遍历构建目录、版本库或目录联接。每次创建新目录，避免残留已删除的模块。
function Copy-EngineSources([string]$Source, [string]$Destination) {
    [void][IO.Directory]::CreateDirectory($Destination)
    foreach ($item in [IO.DirectoryInfo]::new($Source).EnumerateFileSystemInfos()) {
        if ($item.Name -in @('.git', '.tools', 'target', 'node_modules', 'dist', '.gradle', '.idea')) { continue }
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { continue }
        $path = [IO.Path]::Combine($Destination, $item.Name)
        if ($item -is [IO.DirectoryInfo]) {
            Copy-EngineSources $item.FullName $path
        } else {
            [IO.File]::Copy($item.FullName, $path, $true)
        }
    }
}

$stage = Join-Path $PSScriptRoot ('target/src-' + [guid]::NewGuid().ToString('N').Substring(0, 12))
Copy-EngineSources $common $stage
Copy-EngineSources $overlay $stage
# asc 在编译时嵌入 asc.jar 的绝对路径。新副本必须刷新该构建依赖，
# 否则复用 Cargo 缓存时可能仍引用上一次已清理的临时目录。
[IO.File]::SetLastWriteTimeUtc("$stage/tools/asc/src/lib.rs", [DateTime]::UtcNow)
$stage
