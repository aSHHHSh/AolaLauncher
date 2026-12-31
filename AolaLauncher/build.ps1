param([Alias('Profile')][ValidateSet('dev','release')][string]$BuildProfile = 'dev', [string]$OutputDirectory, [switch]$NativeMemoryProbe, [switch]$Community)
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot
$localCargo = Join-Path $PSScriptRoot '.tools/cargo'
if (Test-Path (Join-Path $localCargo 'bin/cargo.exe')) {
    $env:CARGO_HOME = $localCargo
    $env:RUSTUP_HOME = Join-Path $PSScriptRoot '.tools/rustup'
    $env:PATH = "$(Join-Path $localCargo 'bin');$env:PATH"
}
function Invoke-Checked($File, [string[]]$Arguments) {
    & $File @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$File failed ($LASTEXITCODE)" }
}
$ruffle = Join-Path $PSScriptRoot 'upstream/ruffle'
# Verify bundled sources before creating build artifacts.
& "$PSScriptRoot/desktop/install.ps1"
if (!(Test-Path -LiteralPath "$PSScriptRoot/workshop/demo.zip" -PathType Leaf)) {
    throw '缺少改模工坊示例包 workshop/demo.zip，请从当前项目的相同版本补齐。'
}
$revision = (Get-Content -Raw ruffle-revision.txt).Trim()
if (Test-Path (Join-Path $ruffle '.git')) {
    $actual = git -C $ruffle rev-parse HEAD
    if ($LASTEXITCODE -ne 0 -or $actual -ne $revision) { throw 'Ruffle 版本与 ruffle-revision.txt 不符。' }
}
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:CARGO_INCREMENTAL = '0'
$null = New-Item -ItemType Directory -Path "$PSScriptRoot/target" -Force
Push-Location -LiteralPath "$PSScriptRoot/assets"
try {
    if (Get-Command rc.exe -ErrorAction SilentlyContinue) {
        Invoke-Checked rc.exe @('/nologo', '/fo', '../target/aola-icon.res', 'aola.rc')
    } else {
        Invoke-Checked windres.exe @('-O', 'res', '-i', 'aola.rc', '-o', '../target/aola-icon.res')
    }
} finally {
    Pop-Location
}
$env:AOLA_ICON_RES = Join-Path $PSScriptRoot 'target/aola-icon.res'
$env:AOLA_SKIP_WINRES = '1'
$launcherTarget = Join-Path $PSScriptRoot 'target'
$playerTarget = Join-Path $ruffle 'target'
if ($Community) {
    if ($BuildProfile -ne 'release' -or $NativeMemoryProbe -or !$OutputDirectory) {
        throw '社区包请指定 -Profile release 及独立的 -OutputDirectory，不能启用内存探针。'
    }
    $launcherTarget = Join-Path $PSScriptRoot 'target/community/launcher'
    $playerTarget = Join-Path $PSScriptRoot 'target/community/player'
    $env:AOLA_DLSS_BRIDGE_SHA256 = $null
    $flags = if ($env:CARGO_ENCODED_RUSTFLAGS) {
        $env:CARGO_ENCODED_RUSTFLAGS.Split([char]31)
    } elseif ($env:RUSTFLAGS) { $env:RUSTFLAGS.Trim() -split '\s+' }
    $flags = @($flags) + @('--cfg=web_sys_unstable_apis', '-Cstrip=symbols')
    foreach ($root in @($env:USERPROFILE, $env:CARGO_HOME, $PSScriptRoot)) {
        if (!$root) { continue }
        $flags += "--remap-path-prefix=$root=build"
        $flags += "--remap-path-prefix=$($root.Replace('\','/'))=build"
    }
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]31
}
$env:CARGO_TARGET_DIR = $launcherTarget
Invoke-Checked cargo @('test','--locked')
$profileArgs = @()
$folder = 'debug'
$package = 'dist'
if ($BuildProfile -eq 'release') {
    $profileArgs = @('--release')
    $folder = 'release'
    $package = 'dist-release'
}
Invoke-Checked cargo (@('build','--locked') + $profileArgs)
Push-Location $ruffle
$savedMsvcFlags = $env:CXXFLAGS_x86_64_pc_windows_msvc
try {
    if ($IsWindows -or $env:OS -eq 'Windows_NT') {
        # libmimalloc-sys generates a UTF-8 include path in its C++ wrapper.
        $env:CXXFLAGS_x86_64_pc_windows_msvc = ("$savedMsvcFlags /utf-8").Trim()
    }
    $env:CARGO_TARGET_DIR = $playerTarget
    $desktopFeatures = if ($NativeMemoryProbe) { @('--features','aola-native-memory-probe') } else { @() }
    Invoke-Checked cargo (@('build','--locked','-p','ruffle_desktop') + $profileArgs + $desktopFeatures)
} finally {
    $env:CXXFLAGS_x86_64_pc_windows_msvc = $savedMsvcFlags
    Pop-Location
}
if ($OutputDirectory) { $package = $OutputDirectory }
$dist = New-Item -Force -ItemType Directory $package
foreach ($file in @('xingqi-dx12-60.cmd', 'xingqi-fsr1.cmd', 'xingqi-perf10.cmd', 'FSR-LICENSE.txt')) {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot $file) -Destination $dist.FullName -Force
}
$files = foreach ($source in @("$launcherTarget/$folder/aola-launcher.exe","$playerTarget/$folder/ruffle_desktop.exe")) {
    $name = if ((Split-Path -Leaf $source) -eq 'aola-launcher.exe') { 'xingqi-launcher.exe' } else { Split-Path -Leaf $source }
    Copy-Item -LiteralPath $source -Destination (Join-Path $dist.FullName $name) -Force
    $hash = (Get-FileHash -LiteralPath $source).Hash
    if ((Get-FileHash -LiteralPath (Join-Path $dist $name)).Hash -ne $hash) { throw "打包校验失败 $name" }
    @{ name = $name; sha256 = $hash; artifactDirectory = $folder }
}
& "$PSScriptRoot/login/build.ps1" -OutputDirectory $dist.FullName
$files += @{ name = 'aola-login.exe'; sha256 = (Get-FileHash (Join-Path $dist.FullName 'aola-login.exe')).Hash; artifactDirectory = $package }
& "$PSScriptRoot/workshop/build.ps1" -OutputDirectory $dist.FullName
$files += @{ name = 'xingqi-workshop.exe'; sha256 = (Get-FileHash (Join-Path $dist.FullName 'xingqi-workshop.exe')).Hash; artifactDirectory = $package }
@{ profile = $BuildProfile; ruffle = $revision; files = $files } | ConvertTo-Json -Depth 4 | Set-Content "$dist/build-info.json" -Encoding utf8
