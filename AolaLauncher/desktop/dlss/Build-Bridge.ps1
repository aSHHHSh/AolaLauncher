#requires -Version 7
# 仅编译本地 Windows x64 实验组件。常规构建无需此脚本。
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or [Runtime.InteropServices.RuntimeInformation]::ProcessArchitecture -ne 'X64') {
    throw '需要 Windows x64 和 PowerShell 7。'
}
$win = [IO.Path]::GetFullPath("$PSScriptRoot\..\..")
$tools = Join-Path $win '.tools\ucrt64\bin'
$compiler = Join-Path $tools 'g++.exe'
$headers = Join-Path $win '.tools\dlss-sdk\streamline\include'
foreach ($file in @($compiler, "$headers\sl.h", "$headers\sl_dlss.h", "$headers\sl_version.h")) {
    if (!(Test-Path -LiteralPath $file -PathType Leaf)) { throw "请先准备项目本地工具链和已验证的 Streamline 2.14.16 头文件。缺少 $file" }
}
$version = Get-Content -LiteralPath "$headers\sl_version.h" -Raw
foreach ($part in @('MAJOR\s+2\b','MINOR\s+14\b','PATCH\s+16\b')) {
    if ($version -notmatch "SL_VERSION_$part") { throw '头文件版本应为 Streamline 2.14.16。' }
}
$stamp = [DateTime]::UtcNow.ToString('yyyyMMdd-HHmmss-fff')
$out = (New-Item -Path "$win\target\ash10\ngx\rebuilt\$stamp" -ItemType Directory).FullName
$dll = Join-Path $out 'ash10_dlss.dll'
$previous = $env:PATH, $env:TEMP, $env:TMP
Push-Location -LiteralPath $out
try {
    $env:PATH = "$tools;$env:PATH"
    $env:TEMP = $out
    $env:TMP = $out
    & $compiler -O2 -static -std=c++20 -shared -Wno-deprecated-declarations "-I$headers" "$PSScriptRoot\bridge.cpp" -ld3d12 -ldxgi -ldxguid -luuid -lwintrust -lbcrypt '-Wl,--no-insert-timestamp' -o .\ash10_dlss.dll
    if ($LASTEXITCODE -ne 0) { throw "编译桥接 DLL 失败，退出码 $LASTEXITCODE" }
    $hash = (Get-FileHash -LiteralPath $dll -Algorithm SHA256).Hash
    [pscustomobject]@{ Path = $dll; SHA256 = $hash }
} finally {
    $env:PATH, $env:TEMP, $env:TMP = $previous
    Pop-Location
}
