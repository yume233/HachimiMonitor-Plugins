# AGY 额度监控插件 (`agy-quota`)

纯进程外沙箱插件（不修改 HachimiMonitor 宿主任何源码），用于读取 **Antigravity (`agy`)** 的 **五小时滚动额度 (`A5H`)** 与 **周额度 (`AWK`)**，并利用宿主任务栏的 **百分比热度（白→黄→红）** 与 **背景进度条（绿→黄→红）** 实时展示。

## 功能特性

- **双任务栏监控项**：
  - `A5H`（AGY 5小时额度）与 `AWK`（AGY 周额度），可在「设置 → 监控项」自由开关与混排。
  - 返回标准 `heat`（`0.0..=1.0`）与 `progress: Some(0.0..=1.0)`，完整适配「文字热度」与「背景进度」两种任务栏渲染模式。
- **异步后台采集**：
  - 独立后台线程定期执行官方 `agy usage --json`（或读取自定义 JSON 快照文件），`poll` 回调毫秒级返回缓存结果，不触发宿主 2000ms 超时熔断。
  - 自动在沙箱中通过 Windows 注册表恢复 `USERPROFILE` / `APPDATA` / `LOCALAPPDATA` / `PATH` 以定位并运行 `agy.exe`。
- **详情浮窗 Bento 卡片**：
  - 展示已用/剩余百分比、重置倒计时（如 `3h18m后重置` / `4d12h后重置`）、模型分组与 32 柱历史曲线，并提供「立即刷新」「复制摘要」交互按钮。
- **高使用率桌面通知**：
  - 可选开启阈值通知（默认 85%，受宿主防刷屏限流保护）。

## 前置条件

插件默认通过官方 **Antigravity CLI (`agy`)** 读取额度（`agy usage --json`）：

1. 若尚未安装 `agy` CLI，可在 PowerShell 中运行官方安装命令并完成登录认证：
   ```powershell
   irm https://antigravity.google/cli/install.ps1 | iex
   agy
   ```
2. 若希望通过外部脚本导出快照而不直接由插件拉起 `agy`，也可在插件数据目录的 `config.toml` 中设置 `json_file_path`。

## 构建与安装

在插件仓库根目录执行安装脚本：

```powershell
.\scripts\install.ps1 -Plugin agy-quota
```

或手动编译后复制 `target\release\agy-quota.exe` 与 `plugins\agy-quota\plugin.toml` 到：

```text
%APPDATA%\HachimiMonitor\HachimiMonitor\config\plugins\agy-quota\
```

随后在 HachimiMonitor **设置 → 插件** 中点击 **重新扫描** → **授权并启用**。

## 自定义 JSON 快照格式（可选）

如果配置了 `json_file_path`，支持官方 `agy usage --json` 原样输出，也支持精简格式：

```json
{
  "five_hour": { "remaining_fraction": 0.85, "reset_time": "2026-12-08T18:30:00Z" },
  "weekly": { "remaining_fraction": 0.60, "reset_time": "2026-12-14T00:00:00Z" }
}
```
