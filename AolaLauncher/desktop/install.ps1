# Kept as a read-only compatibility entry point for callers of the old installer.
[CmdletBinding()]
param([string]$SourceRoot = (Join-Path (Split-Path -Parent $PSScriptRoot) 'upstream/ruffle'))
$ErrorActionPreference = 'Stop'
$required = @(
    'Cargo.toml', 'Cargo.lock', 'tools/asc/asc.jar',
    'desktop/Cargo.toml', 'desktop/src/app.rs', 'desktop/src/insight.rs',
    'desktop/src/recording.rs', 'desktop/src/aola_window.rs', 'desktop/src/insight_panel.rs',
    'desktop/src/aola_memory_governor.rs', 'desktop/src/gui/aola-blit.wgsl',
    'desktop/assets/aola-32.rgba', 'render/wgpu/src/aola_sr.rs',
    'core/src/aola_display_cache.rs', 'core/src/aola_spine.rs',
    'core/src/aola_battle_bg.rs', 'core/src/aola_telemetry.rs',
    'core/src/aola_motion_interp.rs', 'core/src/battle_visuals.rs'
)
$missing = foreach ($path in $required) {
    if (!(Test-Path -LiteralPath (Join-Path $SourceRoot $path) -PathType Leaf)) { $path }
}
if ($missing) {
    throw "星启整合源码不完整。请从当前项目的相同版本补齐以下文件。未改写源码。`n$($missing -join [Environment]::NewLine)"
}
Write-Verbose "已检查整合源码 $SourceRoot"
