#requires -Version 7.2
# SPDX-License-Identifier: MPL-2.0
# Build a single Windows download. No publication or dependency downloads here.
[CmdletBinding()]
param([switch]$PrivateDlss, [string]$LocalBuild = 'dist-release-11')

$ErrorActionPreference = 'Stop'
$win = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$wrapper = (Get-Item -LiteralPath (Join-Path $PSScriptRoot 'SingleExe.cs')).FullName
$icon = (Get-Item -LiteralPath (Join-Path $win 'assets/aola.ico')).FullName
$bin = Join-Path $win 'target/community/bin'
$out = Join-Path $win 'target/community/download'
$name = 'AolaLauncher-ASH-v1.0.0-win-x64.exe'
$compiler = Join-Path $env:SystemRoot 'Microsoft.NET/Framework64/v4.0.30319/csc.exe'
$inputs = [ordered]@{}
$defines = @()
if ($PrivateDlss) {
    $bin = (Resolve-Path -LiteralPath (Join-Path $win $LocalBuild)).Path
    if (!$bin.StartsWith($win + '\', [StringComparison]::OrdinalIgnoreCase)) {
        throw '本机测试构建必须在项目目录内。'
    }
    $out = Join-Path $win 'target/private-dlss'
    $name = 'AolaLauncher-ASH-v1.0.0-DLSS-PRIVATE-win-x64.exe'
    $defines = @('/define:LOCAL_DLSS')
}
$null = New-Item -ItemType Directory -Path $out -Force
$stage = New-Item -ItemType Directory -Path (Join-Path $win ('target/single/' + [Guid]::NewGuid().ToString('N')))
$notices = Join-Path $stage 'licenses'
& "$PSScriptRoot/Collect-ReleaseNotices.ps1" -OutputDirectory $notices | Out-Host
$manifest = Get-Content -LiteralPath "$bin/build-info.json" -Raw | ConvertFrom-Json
if ($manifest.profile -ne 'release') { throw '需要 release 产物。' }
foreach ($file in 'xingqi-launcher.exe','ruffle_desktop.exe','aola-login.exe','xingqi-workshop.exe',
    'Microsoft.Web.WebView2.Core.dll','Microsoft.Web.WebView2.WinForms.dll','WebView2Loader.dll') {
    $inputs[$file] = Join-Path $bin $file
    if ($file.EndsWith('.exe')) {
        $entry = @($manifest.files | Where-Object name -EQ $file)
        if ($entry.Count -ne 1 -or (Get-FileHash -LiteralPath $inputs[$file]).Hash -ne $entry[0].sha256) {
            throw "构建清单不符 $file"
        }
    }
}
foreach ($file in 'THIRD-PARTY-NOTICES.txt','LICENSE.txt','Ruffle-LICENSE.txt','FSR-LICENSE.txt',
    'WebView2-LICENSE.txt','WebView2-NOTICE.txt','Rust-COPYRIGHT-library.html') {
    $inputs[$file] = Join-Path $notices $file
}
if ($PrivateDlss) {
    foreach ($file in 'ash10_dlss.dll','nvngx_dlss.dll','sl.common.dll','sl.dlss.dll','sl.interposer.dll',
        'sl.pcl.dll','3rd-party-licenses.md','license.txt','NVIDIA-RTX-SDK-LICENSE.txt','nvngx_dlss.license.txt') {
        $item = Join-Path $bin "dlss-local/$file"
        if ($file.EndsWith('.dll') -and $file -ne 'ash10_dlss.dll') {
            $sig = Get-AuthenticodeSignature -LiteralPath $item
            if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -notmatch 'CN=NVIDIA Corporation,') {
                throw "签名核验失败 $file"
            }
        }
        $inputs["dlss-local/$file"] = $item
    }
}
# Only approved leaf names are written. Ignore any logs, development profiles,
# cached artwork or additional libraries present in a working directory.
$payload = Join-Path $stage 'runtime.zip'
$index = Join-Path $stage 'files.sha256'
$archive = [IO.Compression.ZipFile]::Open($payload, [IO.Compression.ZipArchiveMode]::Create)
try {
    $lines = foreach ($key in $inputs.Keys) {
        $file = Get-Item -LiteralPath $inputs[$key]
        if ($file.LinkType -or $file.Length -le 0) { throw "无效文件 $key" }
        $hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash
        $entry = $archive.CreateEntry($key, [IO.Compression.CompressionLevel]::Optimal)
        $entry.LastWriteTime = [DateTimeOffset]::new(2000,1,1,0,0,0,[TimeSpan]::Zero)
        $source = $file.OpenRead()
        try {
            $stream = $entry.Open()
            try { $source.CopyTo($stream) } finally { $stream.Dispose() }
        } finally { $source.Dispose() }
        "$hash  $key"
    }
} finally { $archive.Dispose() }
$lines | Set-Content -LiteralPath $index -Encoding utf8NoBOM
$exe = Join-Path $out $name
& $compiler /nologo /optimize+ /platform:x64 /target:exe /codepage:65001 @defines "/out:$exe" "/win32icon:$icon" /r:System.IO.Compression.dll "/resource:$payload,runtime.zip" "/resource:$index,files.sha256" $wrapper
if ($LASTEXITCODE -ne 0) { throw '单文件启动器编译失败。' }
Copy-Item -LiteralPath $index -Destination "$out/files.sha256"
Get-FileHash -LiteralPath $exe
