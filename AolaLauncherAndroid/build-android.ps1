#requires -Version 7.0
# Windows ARM64 交叉编译。原生库验证不依赖 Gradle 或签名文件。
[CmdletBinding()]
param(
    [switch]$NativeOnly,
    [ValidateSet('dev', 'release')][string]$Profile = 'release',
    [switch]$Offline,
    [string]$TargetDirectory = (Join-Path $PSScriptRoot 'target/build')
)

$ErrorActionPreference = 'Stop'
$tools = Join-Path $PSScriptRoot '.tools'
$sdk = $env:ANDROID_HOME ?? $env:ANDROID_SDK_ROOT ?? "$tools/android-sdk"
$ndk = $env:ANDROID_NDK_HOME ?? "$sdk/ndk/27.2.12479018"
$bin = [IO.Path]::GetFullPath("$ndk/toolchains/llvm/prebuilt/windows-x86_64/bin")
$jdk = $env:JAVA_HOME ?? "$tools/jdk17"
$target = [IO.Path]::GetFullPath($TargetDirectory)
$abi = 'aarch64-linux-android'
$cpp = [IO.Path]::GetFullPath("$bin/../sysroot/usr/lib/aarch64-linux-android/libc++_shared.so")
$gradle = if ($env:GRADLE_HOME) { "$env:GRADLE_HOME/bin/gradle.bat" } else { "$tools/gradle/bin/gradle.bat" }

function Invoke-Checked([string]$Label, [scriptblock]$Action) {
    Write-Host "==> $Label" -ForegroundColor Cyan
    & $Action
    if ($LASTEXITCODE -ne 0) { throw "$Label 失败，退出码 $LASTEXITCODE" }
}

function Test-Arm64Library([string]$File) {
    $headers = & "$bin/llvm-readelf.exe" -h -lW $File
    $segments = @($headers | Where-Object { $_ -match '^\s*LOAD\s' })
    if ($LASTEXITCODE -ne 0 -or !$segments.Count -or !($headers -match 'Machine:\s+AArch64')) {
        throw "未生成有效的 ARM64 动态库 $File"
    }
    foreach ($segment in $segments) {
        if ($segment -notmatch '0x(4000|8000|10000)\s*$') {
            throw "动态库未按 16 KB 对齐 $File $segment"
        }
    }
    Write-Host "ARM64 和 16 KB LOAD 对齐验证通过 $File"
}

$required = @("$bin/clang.exe", "$bin/llvm-ar.exe", "$bin/llvm-readelf.exe",
    "$bin/aarch64-linux-android26-clang.cmd", "$bin/aarch64-linux-android26-clang++.cmd", $cpp)
if (!$NativeOnly) {
    if ($Profile -ne 'release') { throw 'dev 仅供 -NativeOnly 验证，完整打包请使用 release' }
    $required += @("$jdk/bin/javac.exe", $gradle, "$sdk/platforms/android-34/android.jar",
        "$sdk/build-tools/34.0.0/apksigner.bat")
    $null = Get-Command node -CommandType Application
}
foreach ($file in $required) {
    if (!(Test-Path -LiteralPath $file -PathType Leaf)) { throw "缺少安卓构建工具 $file" }
}
$null = Get-Command cargo -CommandType Application

$settings = @{
    PATH = "$jdk/bin;$bin;$env:PATH"
    CARGO_TARGET_DIR = $target
    CC_aarch64_linux_android = "$bin/aarch64-linux-android26-clang.cmd"
    CXX_aarch64_linux_android = "$bin/aarch64-linux-android26-clang++.cmd"
    AR_aarch64_linux_android = "$bin/llvm-ar.exe"
    CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = "$bin/clang.exe"
    CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS = '-C link-arg=--target=aarch64-linux-android26 -C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384'
    ANDROID_NDK_HOME = $ndk
}
if (Test-Path -LiteralPath "$jdk/bin/java.exe") { $settings.JAVA_HOME = $jdk }
if (!$NativeOnly) {
    $settings.ANDROID_HOME = $sdk
    $settings.ANDROID_SDK_ROOT = $sdk
    $settings.GRADLE_USER_HOME = $env:GRADLE_USER_HOME ?? "$tools/gradle-home"
}
if ($env:RUSTFLAGS -or $env:CARGO_ENCODED_RUSTFLAGS) {
    throw '请先移除覆盖 Android 链接参数的 RUSTFLAGS 或 CARGO_ENCODED_RUSTFLAGS'
}

$previous = @{}
try {
    foreach ($key in $settings.Keys) {
        $previous[$key] = [Environment]::GetEnvironmentVariable($key)
        [Environment]::SetEnvironmentVariable($key, $settings[$key])
    }
    $null = Get-Command java -CommandType Application
    $work = & "$PSScriptRoot/prepare-ruffle.ps1"
    $cargoArgs = @('build', '--locked', '--target', $abi, '-p', 'xingqi_android', '--profile', $Profile)
    if ($Offline) { $cargoArgs += '--offline' }
    Push-Location -LiteralPath $work
    try {
        Invoke-Checked '编译安卓 ARM64 原生库' { cargo @cargoArgs }
    } finally {
        Pop-Location
        # 仅清理本次生成的副本，不遍历共享源码、工具链或用户传入的输出目录。
        $sourceRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot 'target'))
        $absolute = [IO.Path]::GetFullPath($work)
        if ([IO.Path]::GetDirectoryName($absolute) -eq $sourceRoot -and
            [IO.Path]::GetFileName($absolute) -match '^src-[0-9a-f]{12}$' -and
            !((Get-Item -LiteralPath $absolute).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            Remove-Item -LiteralPath $absolute -Recurse -Force
        }
    }
    $folder = if ($Profile -eq 'dev') { 'debug' } else { 'release' }
    $library = "$target/$abi/$folder/libxingqi_android.so"
    Test-Arm64Library $library
    Test-Arm64Library $cpp
    if ($NativeOnly) { return }

    $app = Join-Path $PSScriptRoot 'android-app'
    $main = "$app/app/src/main"
    $jni = "$main/jniLibs/arm64-v8a"
    $dist = Join-Path $PSScriptRoot 'dist-apk'
    New-Item -ItemType Directory -Force -Path $jni, "$main/assets", $dist | Out-Null
    Copy-Item -LiteralPath $library, $cpp -Destination $jni -Force
    Invoke-Checked '生成离线测试场景' {
        node "$PSScriptRoot/bench/motion.cjs" "$main/assets/bench_motion.swf"
    }
    $gradleArgs = @(':app:assembleRelease', '--no-daemon')
    if ($Offline) { $gradleArgs += '--offline' }
    Push-Location -LiteralPath $app
    try {
        Invoke-Checked 'Gradle 打包' { & $gradle @gradleArgs }
    } finally {
        Pop-Location
    }
    $apk = "$app/app/build/outputs/apk/release/app-release.apk"
    Invoke-Checked '验证 APK 签名' { & "$sdk/build-tools/34.0.0/apksigner.bat" verify --print-certs $apk }
    $out = "$dist/XingQi-AolaLauncher-Android-arm64.apk"
    Copy-Item -LiteralPath $apk -Destination $out -Force
    Get-FileHash -LiteralPath $out -Algorithm SHA256
} finally {
    foreach ($key in $previous.Keys) { [Environment]::SetEnvironmentVariable($key, $previous[$key]) }
}
