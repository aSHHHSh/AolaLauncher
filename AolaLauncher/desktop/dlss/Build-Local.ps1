#requires -Version 7
# 只构建本地实验包。不会下载 SDK、修改系统配置或覆盖已有发布目录。
$ErrorActionPreference = 'Stop'
$win = [IO.Path]::GetFullPath("$PSScriptRoot\..\..")
$sdk = "$win\.tools\dlss-sdk"
$sl = "$sdk\streamline"
$manifest = Get-Content -LiteralPath "$PSScriptRoot\bridge.cpp" -Raw
$libs = [regex]::Matches($manifest, '\{L"([\w.]+\.dll)","([A-F0-9]{64})"\}')
if ($libs.Count -ne 5) { throw '桥接库清单不完整' }
$runtime = foreach ($lib in $libs) {
    $path = Join-Path "$sl\bin\x64" $lib.Groups[1].Value
    $signature = Get-AuthenticodeSignature -LiteralPath $path
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'CN=NVIDIA Corporation\b' -or
        (Get-FileHash -LiteralPath $path).Hash -ne $lib.Groups[2].Value) {
        throw "未通过 NVIDIA 签名或版本检查 $path"
    }
    $path
}
$notices = @("$sl\bin\x64\nvngx_dlss.license.txt", "$sl\license.txt", "$sl\3rd-party-licenses.md")
foreach ($file in ($notices + "$sdk\LICENSE.txt")) {
    if (!(Test-Path -LiteralPath $file -PathType Leaf)) { throw "缺少许可文件 $file" }
}
$bridge = & "$PSScriptRoot\Build-Bridge.ps1"
$dir = Join-Path $win ('target\ash10\packages\' + [DateTime]::UtcNow.ToString('yyyyMMdd-HHmmss-fff'))
$previous = $env:AOLA_DLSS_BRIDGE_SHA256
Push-Location -LiteralPath $win
try {
    $env:AOLA_DLSS_BRIDGE_SHA256 = $bridge.SHA256
    & "$win\build.ps1" -Profile release -OutputDirectory $dir
    $local = (New-Item -ItemType Directory -Path "$dir\dlss-local").FullName
    Copy-Item -LiteralPath ($runtime + $notices + $bridge.Path) -Destination $local
    Copy-Item -LiteralPath "$sdk\LICENSE.txt" -Destination "$local\NVIDIA-RTX-SDK-LICENSE.txt"
    Copy-Item -LiteralPath "$win\xingqi-dlss10.cmd" -Destination $dir
    if ((Get-FileHash -LiteralPath "$local\ash10_dlss.dll").Hash -ne $bridge.SHA256) {
        throw '实验包与播放器内置桥接库校验值不符'
    }
    Write-Output "本地验证目录 $dir"
} finally {
    $env:AOLA_DLSS_BRIDGE_SHA256 = $previous
    Pop-Location
}
