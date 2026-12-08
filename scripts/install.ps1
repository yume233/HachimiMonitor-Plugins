param(
    [string]$Plugin = ""
)

$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$pluginsRoot = Join-Path $repoRoot "plugins"
$destBase = Join-Path $env:APPDATA "HachimiMonitor\HachimiMonitor\config\plugins"

Push-Location $repoRoot
try {
    Write-Host "[1/3] 构建所有插件 (Release)..."
    cargo build --workspace --release
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --workspace --release 失败"
    }

    $pluginDirs = Get-ChildItem -Path $pluginsRoot -Directory | Where-Object {
        Test-Path (Join-Path $_.FullName "plugin.toml")
    }
    if ($Plugin -ne "") {
        $pluginDirs = $pluginDirs | Where-Object { $_.Name -eq $Plugin }
        if (-not $pluginDirs) {
            throw "未找到插件: $Plugin"
        }
    }

    Write-Host "[2/3] 安装插件到 $destBase ..."
    foreach ($dir in $pluginDirs) {
        $manifestPath = Join-Path $dir.FullName "plugin.toml"
        $raw = Get-Content -Raw -Path $manifestPath -Encoding UTF8
        if ($raw -notmatch '(?m)^id\s*=\s*"([^"]+)"') {
            throw "无法从 $manifestPath 读取 id"
        }
        $id = $Matches[1]
        if ($raw -notmatch '(?m)^entry\s*=\s*"([^"]+)"') {
            throw "无法从 $manifestPath 读取 entry"
        }
        $entry = $Matches[1]

        $binPath = Join-Path $repoRoot "target\release\$entry"
        if (-not (Test-Path $binPath)) {
            throw "未找到编译产物: $binPath"
        }

        $targetDir = Join-Path $destBase $id
        New-Item -ItemType Directory -Force -Path $targetDir | Out-Null
        Copy-Item -Force $binPath (Join-Path $targetDir $entry)
        Copy-Item -Force $manifestPath (Join-Path $targetDir "plugin.toml")
        Write-Host "  -> 已安装 $id ($entry)"
    }

    Write-Host "[3/3] 完成！请打开 HachimiMonitor「设置 → 插件」点击「重新扫描」并「授权并启用」。"
} finally {
    Pop-Location
}
