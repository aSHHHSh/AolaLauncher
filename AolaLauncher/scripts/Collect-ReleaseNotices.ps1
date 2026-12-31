#requires -Version 7.2
<#
.SYNOPSIS
    从 Windows 正式构建使用的本地依赖生成随包许可。无需联网，不执行编译。
.EXAMPLE
    .\scripts\Collect-ReleaseNotices.ps1 -OutputDirectory .\target\ash11\release-notices
#>
[CmdletBinding()]
param([Parameter(Mandatory)][ValidateNotNullOrEmpty()][string]$OutputDirectory)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$windowsRoot = Split-Path -Parent $PSScriptRoot
$repo = Split-Path -Parent $windowsRoot
$ruffle = Join-Path $windowsRoot 'upstream/ruffle'
$toolRoot = Join-Path $windowsRoot '.tools'
$cargoHome = Join-Path $toolRoot 'cargo'
$target = 'x86_64-pc-windows-gnu'
$utf8 = [Text.UTF8Encoding]::new($false, $true)
$destination = [IO.Path]::TrimEndingDirectorySeparator(
    [IO.Path]::GetFullPath($OutputDirectory, $PWD.ProviderPath)
)
if (!$destination.StartsWith("$repo\", [StringComparison]::OrdinalIgnoreCase) -or
    $destination -eq $windowsRoot -or $destination -like "$repo\.git*") {
    throw '请提供本仓库内独立的许可输出目录。'
}
for ($p = $destination; $p -ne $repo; $p = [IO.Path]::GetDirectoryName($p)) {
    if ([IO.Directory]::Exists($p) -and ([IO.File]::GetAttributes($p) -band [IO.FileAttributes]::ReparsePoint)) {
        throw '输出目录不能经过链接。'
    }
}

function Read-NoticeText([string]$File) {
    $text = [IO.File]::ReadAllText($File, $utf8)
    if ([string]::IsNullOrWhiteSpace($text)) { throw "许可文本为空 $([IO.Path]::GetFileName($File))" }
    return $text
}

# The same two default-feature roots as build.ps1. Neither cargo metadata on
# the entire workspace nor a scan of all cached crates represents this build.
function Get-ReleaseTree([string]$Directory, [string]$Package) {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = Join-Path $cargoHome 'bin/cargo.exe'
    $start.WorkingDirectory = $Directory
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.StandardOutputEncoding = $utf8
    $start.Environment['CARGO_HOME'] = $cargoHome
    $start.Environment['CARGO_NET_OFFLINE'] = 'true'
    $start.Environment['CARGO_CACHE_RUSTC_INFO'] = '0'
    $start.Environment['RUSTC'] = Join-Path $cargoHome 'bin/rustc.exe'
    foreach ($arg in @('tree','--quiet','--frozen','--offline','--color','never',
                      '-p',$Package,'--target',$target,'--edges','normal,build',
                      '--prefix','none','--format','{p}|{l}')) {
        $start.ArgumentList.Add($arg)
    }
    $proc = [Diagnostics.Process]::Start($start)
    try {
        $stderr = $proc.StandardError.ReadToEndAsync()
        $stdout = $proc.StandardOutput.ReadToEnd()
        $proc.WaitForExit()
        # Cargo diagnostics may contain build-machine paths. Never ship them.
        $null = $stderr.GetAwaiter().GetResult()
        if ($proc.ExitCode -ne 0 -or !$stdout.Trim()) {
            throw "无法离线解析 $Package。请检查锁文件及本仓库的 Windows Cargo 缓存。"
        }
        $stdout.TrimEnd() -split '\r?\n' -replace ' \(\*\)$',''
    } finally {
        $proc.Dispose()
    }
}

# Read the same pinned, verified NuGet archive as login/build.ps1 without
# running the installer, downloading anything, or unpacking the SDK.
$webVersion = '1.0.2903.40'
$archive = Join-Path $toolRoot "webview2-$webVersion.zip"
if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne
    'EF128016DD1E51C59178C827ED5B8AA3322C57AFA8675D930F8109505542AD74') {
    throw 'WebView2 包校验失败。'
}
$output = [ordered]@{
    'LICENSE.txt' = Read-NoticeText "$repo/LICENSE"
    'Ruffle-LICENSE.txt' = Read-NoticeText "$ruffle/LICENSE.md"
    'FSR-LICENSE.txt' = Read-NoticeText "$windowsRoot/FSR-LICENSE.txt"
    'Rust-COPYRIGHT-library.html' = Read-NoticeText "$cargoHome/share/doc/rust/COPYRIGHT-library.html"
}
$zip = [IO.Compression.ZipFile]::OpenRead($archive)
try {
    foreach ($entry in 'LICENSE.txt','NOTICE.txt') {
        $reader = [IO.StreamReader]::new($zip.GetEntry($entry).Open(), $utf8)
        try { $output["WebView2-$entry"] = $reader.ReadToEnd() } finally { $reader.Dispose() }
    }
} finally { $zip.Dispose() }

# Identical legal texts are printed once. Preserve every distinct copyright
# line and the original wording, including any nested component notices.
$texts = [ordered]@{}
function Add-Notice([string]$File) {
    $text = Read-NoticeText $File
    $key = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($utf8.GetBytes($text)))
    if (!$texts.Contains($key)) {
        $texts[$key] = @{ Id = 'L{0:D3}' -f ($texts.Count + 1); Body = $text }
    }
    return $texts[$key].Id
}

$runtime = [Collections.Generic.List[string]]::new()
foreach ($pair in @(
    @('ONNX Runtime Web', "$windowsRoot/workshop/ort-license.txt"),
    @('U²-Net / u2netp', "$windowsRoot/workshop/u2net-license.txt"),
    @('Cisco OpenH264（Ruffle 可选外部组件）', "$ruffle/desktop/assets/OpenH264-license.txt")
)) {
    $runtime.Add("$($pair[0])    $(Add-Notice $pair[1])")
}
foreach ($component in 'crt','libgcc','libstdc++','libwinpthread') {
    $files = @(Get-ChildItem -LiteralPath "$toolRoot/ucrt64/share/licenses/$component" -File -Filter 'COPYING*' | Sort-Object Name)
    if (!$files) { throw "缺少 MinGW-w64 运行库许可 $component" }
    foreach ($file in $files) {
        $runtime.Add("MinGW-w64 / $component / $($file.Name)    $(Add-Notice $file.FullName)")
    }
}

$rows = @(
    Get-ReleaseTree $windowsRoot 'aola-launcher'
    Get-ReleaseTree $ruffle 'ruffle_desktop'
) | Sort-Object -Unique -CaseSensitive -Culture en-US
$registry = @(Get-ChildItem -LiteralPath "$cargoHome/registry/src" -Directory -Filter 'index.crates.io-*')
$checkouts = @(Get-ChildItem -LiteralPath "$cargoHome/git/checkouts" -Directory)
$licenses = [Collections.Generic.List[string]]::new()
$catalog = [Collections.Generic.List[string]]::new()
$enumeration = [IO.EnumerationOptions]::new()
$enumeration.RecurseSubdirectories = $true
$enumeration.IgnoreInaccessible = $false
$enumeration.AttributesToSkip = [IO.FileAttributes]::ReparsePoint -bor [IO.FileAttributes]::Hidden

# Locate a single exact version of a registry dependency. Never mix versions
# or use a user-wide Cargo cache if a package is missing.
function Find-RegistryPackage([string]$Package) {
    $found = @(foreach ($source in $registry) {
        $candidate = Join-Path $source.FullName $Package
        if ([IO.File]::Exists("$candidate/Cargo.toml")) { $candidate }
    })
    if ($found.Count -ne 1) { throw "找不到唯一的离线依赖 $Package" }
    return $found[0]
}

function Get-RegistryNotice([string]$Dir, [string]$Name, [string]$Version, [string]$Spdx) {
    $rootText = $false
    $noticeFiles = foreach ($file in [IO.Directory]::EnumerateFiles($Dir, '*', $enumeration)) {
        $part = [IO.Path]::GetRelativePath($Dir,$file).Replace('\','/')
        if ($part -match '(^|/)(tests?|benches|examples)/') { continue }
        if ($part -notmatch '(^|/)(LICEN[SC]E|COPYING|UNLICENSE|NOTICE|COPYRIGHT)([-_.0-9a-z]*)$' -and
            !($Name -eq 'epaint_default_fonts' -and $part -match '^fonts/[^/]+\.txt$')) { continue }
        if (!$part.Contains('/')) { $rootText = $true }
        $part
    }
    foreach ($part in ($noticeFiles | Sort-Object -Culture en-US)) {
        "$part=$(Add-Notice (Join-Path $Dir $part))"
    }
    if ($rootText) { return }

    # Some published crates do not include their workspace's license files.
    # Reference a matching local text explicitly instead of inventing authors
    # or attributing another package's private copyright notice to the crate.
    $licenses.Add("$Name $Version")
    if ($Spdx -eq 'MPL-2.0') {
        'MPL-2.0=LICENSE.txt'
    } elseif ($Spdx -eq 'MIT' -and $Name -eq 'gc-arena-derive') {
        $sibling = Find-RegistryPackage "gc-arena-$Version"
        "gc-arena/LICENSE-MIT=$(Add-Notice "$sibling/LICENSE-MIT")"
    } elseif ($Spdx -eq 'BSL-1.0' -and $Name -eq 'clipboard-win') {
        $boost = Find-RegistryPackage 'error-code-3.4.0'
        "BSL-1.0=$(Add-Notice "$boost/LICENSE")"
    } elseif ($Spdx -in @('Apache-2.0','MIT OR Apache-2.0','Apache-2.0 OR MIT','MIT/Apache-2.0','Apache-2.0/MIT') -or
              ($Name -eq 'epaint_default_fonts' -and $Spdx -eq '(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0')) {
        "Apache-2.0=$(Add-Notice "$ruffle/swf/LICENSE-APACHE")"
    } else {
        throw "请补齐许可正文 $Name $Version ($Spdx)"
    }
}

$localCount = 0
$gitCount = 0
$registryCount = 0
foreach ($row in $rows) {
    # {p} contains the real filesystem path for workspace crates. Reconstruct
    # every public entry from allow-listed fields, never copying the raw row.
    if ($row -notmatch '^([\w-]+) v([0-9a-z.+-]+)(?: \(proc-macro\))?(?: \((.+)\))?\|([a-z0-9 ().+/-]*)$') {
        throw '存在未识别的 Cargo 包名或许可格式。'
    }
    $name, $version, $source, $spdx = $Matches[1], $Matches[2], [string]$Matches[3], $Matches[4]
    $authors = ''
    if (!$source) {
        $registryCount++
        $dir = Find-RegistryPackage "$name-$version"
        $link = "https://crates.io/crates/$name/$version"
        $before = $licenses.Count
        $refs = @(Get-RegistryNotice $dir $name $version $spdx)
        if ($licenses.Count -gt $before) {
            $manifest = Read-NoticeText "$dir/Cargo.toml"
            if ($manifest -match '(?ms)^authors\s*=\s*\[(.*?)\]') {
                $authors = '    Cargo authors    ' + (($Matches[1] -replace '\s+',' ').Trim().TrimEnd(','))
            }
        }
    } elseif ($source -match '^https://github\.com/ruffle-rs/([\w-]+)\?rev=([0-9a-f]{40})#([0-9a-f]{7,40})$') {
        $gitCount++
        $origin, $rev, $short = $Matches[1], $Matches[2], $Matches[3]
        if (!$rev.StartsWith($short)) { throw "Git 版本不一致 $name" }
        $link = "https://github.com/ruffle-rs/$origin/tree/$rev"
        $roots = @(foreach ($checkout in $checkouts) {
            if ($checkout.Name -like "$origin-*") {
                $candidate = Join-Path $checkout.FullName $rev.Substring(0,7)
                if ([IO.Directory]::Exists($candidate)) { $candidate }
            }
        })
        if ($roots.Count -ne 1) { throw "缺少唯一 Git 依赖 $name" }
        $refs = @(foreach ($file in (Get-ChildItem -LiteralPath $roots[0] -File | Sort-Object Name)) {
            if ($file.Name -match '^(LICENSE|COPYING|NOTICE|COPYRIGHT)') {
                "$($file.Name)=$(Add-Notice $file.FullName)"
            }
        })
        if (!$spdx -and $origin -eq 'nihav-vp6' -and
            (Read-NoticeText "$($roots[0])/README.md") -match 'under the MIT License') {
            $spdx = 'MIT (NihAV / Ruffle README + COPYING)'
        }
    } elseif ($name -eq 'aola-launcher' -and $source -eq $windowsRoot) {
        $localCount++
        $spdx = 'MPL-2.0'
        $refs = @('LICENSE.txt')
        $link = 'https://github.com/aSHHHSh/AolaLauncher'
    } elseif ($source.StartsWith("$ruffle\", [StringComparison]::OrdinalIgnoreCase)) {
        $localCount++
        $link = 'https://github.com/ruffle-rs/ruffle'
        $refs = @('Ruffle-LICENSE.txt')
        if ($name -eq 'swf') {
            $refs += "LICENSE-MIT=$(Add-Notice "$ruffle/swf/LICENSE-MIT")"
            $refs += "LICENSE-APACHE=$(Add-Notice "$ruffle/swf/LICENSE-APACHE")"
        }
    } else {
        throw "需要核对新增依赖来源 $name $version"
    }
    if (!$spdx -or !$refs.Count) { throw "缺少许可声明 $name $version" }
    $catalog.Add("$name $version    $spdx    $($refs -join ', ')    $link$authors")
}

$revision = (Read-NoticeText "$windowsRoot/ruffle-revision.txt").Trim()
if ($revision -notmatch '^[0-9a-f]{40}$') { throw 'Ruffle 基线版本格式错误。' }
$body = [Text.StringBuilder]::new()
[void]$body.AppendLine(@"
星启 · 奥拉星登录器 ASH 优化版
Windows 桌面版许可、源码与致谢
============================================

感谢以墨之名、晚安、村村分享开荒攻略。
感谢原作者 LXE-nn 开源星启 v0.6.0，感谢 Ruffle 团队及所有贡献者。
上游星启    https://github.com/LXE-nn/AolaLauncher/tree/b2c7e30ca3ad5cc64b0337c4440d465ca32d3914
本分支由社区独立维护，与百田无关，非 MyPro 官方源码。
本项目永久免费，不会删减功能推出付费版本，不以此盈利。
游戏、商标与素材的权利归原权利人所有。若影响原作者权益，请联系维护者处理或删除仓库。
维护者邮箱    2195227508@qq.com

源码与许可
----------
本分支源码及对应版本的发行记录可从以下仓库获取。请按发行版本查看随附源码。
https://github.com/aSHHHSh/AolaLauncher
https://github.com/aSHHHSh/AolaLauncher/releases
本仓库自身的 MPL-2.0 许可见 LICENSE.txt。下列第三方组件各自适用其原许可。
使用 MPL-2.0 的外部 Rust 依赖可通过下方逐版本的 crates.io 链接获取对应源码。

Ruffle 修改版    Ruffle-LICENSE.txt    MIT 或 Apache-2.0
基线    https://github.com/ruffle-rs/ruffle/tree/$revision
本分支改动涉及窗口与输入、帧率调度、画面处理、Spine 渲染、资源缓存、内存回收与性能面板。
AMD FidelityFX Super Resolution 1    FSR-LICENSE.txt    MIT
https://github.com/GPUOpen-Effects/FidelityFX-FSR
Microsoft.Web.WebView2 $webVersion    WebView2-LICENSE.txt 与 WebView2-NOTICE.txt
https://www.nuget.org/packages/Microsoft.Web.WebView2/$webVersion
Rust 标准库及其依赖    Rust-COPYRIGHT-library.html

工坊、可选组件与 Windows 运行库
--------------------------------
$($runtime -join [Environment]::NewLine)

Cargo 依赖索引
--------------
$target    aola-launcher 与 ruffle_desktop    默认功能
共 $($catalog.Count) 项，包含本仓库 $localCount 项、crates.io $registryCount 项和 Git $gitCount 项。
清单涵盖运行及构建依赖，部分工具仅在构建时使用。按名称、版本、许可、文本编号、源码地址列出。
同一份文字只收录一次。L 编号对应下方原文。可选许可保留原声明。
有 $($licenses.Count) 项发布包未附根目录许可正文，按其 Cargo 声明引用同许可通用文本或同项目许可。
其中 epaint_default_fonts 的字体许可单列，gc-arena-derive 引用同版本 gc-arena 的 MIT 原文。
Symphonia    Copyright (c) 2019-2022 The Project Symphonia Developers.
Khronos XML API Registry    Copyright (c) 2013-2018 The Khronos Group Inc.
khronos_api    Copyright 2015 Brendan Zabarauskas and the gl-rs developers

$($catalog -join [Environment]::NewLine)

许可与第三方声明原文
--------------------
"@)
foreach ($entry in $texts.Values) {
    [void]$body.AppendLine().AppendLine("========== $($entry.Id) ==========").AppendLine($entry.Body)
}
$output['THIRD-PARTY-NOTICES.txt'] = $body.ToString()

# Fail before writing if a tool diagnostic or machine-specific path escaped.
foreach ($file in $output.Keys) {
    $text = $output[$file]
    if (!$text -or $text.Contains($repo, [StringComparison]::OrdinalIgnoreCase) -or
        $text -match '(?i)\b[a-z]:[\\/]|file:///|/(?:Users|home)/|\x00') {
        throw "许可输出为空或包含本地路径 $file"
    }
    $path = Join-Path $destination $file
    if ([IO.File]::Exists($path) -and ([IO.File]::GetAttributes($path) -band [IO.FileAttributes]::ReparsePoint)) {
        throw "目标文件不能是链接 $file"
    }
}
[void][IO.Directory]::CreateDirectory($destination)
foreach ($file in $output.Keys) {
    [IO.File]::WriteAllText((Join-Path $destination $file), $output[$file], $utf8)
}
[pscustomobject]@{
    Files = $output.Count
    Packages = $catalog.Count
    Workspace = $localCount
    Registry = $registryCount
    Git = $gitCount
    SharedLicenseFallbacks = $licenses.Count
    UniqueTexts = $texts.Count
}
