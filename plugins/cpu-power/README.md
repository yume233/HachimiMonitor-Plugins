# CPU 功耗监控插件 (`cpu-power`)

通过宿主 PawnIO RAPL 遥测（`read_host_metrics`）实时监控 CPU 封装功耗（W），支持任务栏功耗显示与热力变色、峰值/均值统计、剪贴板复制与高功耗桌面通知。

## 功能特性

- **任务栏监控项**：`CPW`（CPU 功耗），支持与内置监控项自由混排及热力变色（白 → 黄 → 红）。
- **详情浮窗卡片**：展示当前功耗、峰值、均值、TDP 百分比与 32 柱历史曲线，支持「重置峰值」「复制」「测试通知」。
- **可配置项**：支持调节参考 TDP（35–300W）、小数位显示、以及高功耗桌面告警阈值（45–300W）。

## 前置条件

需要在 HachimiMonitor「**设置 → 硬件与网络**」中安装并启用内嵌的 **PawnIO** 驱动，以读取 CPU RAPL 封装功耗。

## 安装方式

1. 从 [Releases](https://github.com/yume233/HachimiMonitor-Plugins/releases/latest) 下载 `cpu-power-windows-x64.zip` 并解压到 `%APPDATA%\HachimiMonitor\HachimiMonitor\config\plugins\`；或在本仓库根目录执行：
   ```powershell
   .\scripts\install.ps1 -Plugin cpu-power
   ```
2. 在 HachimiMonitor「**设置 → 插件**」点击 **重新扫描** → **授权并启用**。
