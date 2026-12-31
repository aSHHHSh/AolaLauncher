$ErrorActionPreference = 'Stop'
# Export an upstream reference in a fresh directory, preserving the bundled fork.
$revision = (Get-Content -Raw -LiteralPath "$PSScriptRoot/ruffle-revision.txt").Trim()
if ($revision -notmatch '^[0-9a-f]{40}$') { throw 'ruffle-revision.txt 需要完整的 Git 提交哈希。' }
$repo = Join-Path $PSScriptRoot "target/ruffle-reference-$revision"
if (Test-Path -LiteralPath $repo) { throw "参考目录已存在，保留其内容。请直接查看 $repo" }
function Run-Git([string[]]$Arguments) {
    & git @Arguments
    if ($LASTEXITCODE -ne 0) { throw "Git failed ($LASTEXITCODE)" }
}
New-Item -ItemType Directory -Path $repo | Out-Null
Run-Git @('init', $repo)
Run-Git @('-C',$repo,'remote','add','origin','https://github.com/ruffle-rs/ruffle.git')
Run-Git @('-C',$repo,'fetch','--depth=1','--filter=blob:none','origin',$revision)
Run-Git @('-C',$repo,'sparse-checkout','set','--no-cone','/*','!/tests/tests/')
Run-Git @('-C',$repo,'checkout','--detach',$revision)
Write-Host "上游参考源码已放入 $repo。构建仍使用仓库内的整合版。"
