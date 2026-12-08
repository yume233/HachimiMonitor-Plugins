<div align="center">

# HachimiMonitor Plugins

**[HachimiMonitor](https://github.com/yume233/HachimiMonitor) 官方插件仓库**

进程外沙箱隔离 · 最小权限授权 · `hachimi-plugin-sdk` 协议驱动

<p>
  <a href="https://github.com/yume233/HachimiMonitor-Plugins/releases/latest">
    <img src="https://img.shields.io/github/v/release/yume233/HachimiMonitor-Plugins?style=flat-square&color=18181b&labelColor=09090b&label=Release" alt="Release" />
  </a>
  <a href="https://github.com/yume233/HachimiMonitor-Plugins/actions/workflows/ci.yml">
    <img src="https://img.shields.io/github/actions/workflow/status/yume233/HachimiMonitor-Plugins/ci.yml?style=flat-square&labelColor=09090b&label=CI" alt="CI" />
  </a>
  <img src="https://img.shields.io/badge/Windows%2011-x64-18181b?style=flat-square&labelColor=09090b" alt="Platform" />
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/License-MIT-18181b?style=flat-square&labelColor=09090b" alt="License" />
  </a>
</p>

</div>

---

## 插件列表

| 插件名称 | 插件 ID | 说明 | 任务栏项 | 文档 | 下载 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **AGY 额度监控** | `agy-quota` | 读取 Antigravity (`agy`) 五小时滚动额度与周额度，支持百分比热度/进度条、重置倒计时与高使用率桌面通知 | `A5H` · `AWK` | [README](plugins/agy-quota/README.md) | [Releases](https://github.com/yume233/HachimiMonitor-Plugins/releases/latest) |
| **CPU 功耗监控** | `cpu-power` | 通过宿主 PawnIO RAPL 遥测实时监控 CPU 封装功耗（W），支持峰值/均值统计、剪贴板复制与高功耗桌面通知 | `CPW` | [README](plugins/cpu-power/README.md) | [Releases](https://github.com/yume233/HachimiMonitor-Plugins/releases/latest) |

---

## 快速安装

1. 前往 [Releases](https://github.com/yume233/HachimiMonitor-Plugins/releases/latest) 下载对应插件压缩包（如 `agy-quota-windows-x64.zip`）或全量合集 `HachimiMonitor-Plugins-all-windows-x64.zip`。
2. 解压到 HachimiMonitor 插件目录，确保目录结构如下：
   ```text
   %APPDATA%\HachimiMonitor\HachimiMonitor\config\plugins\<plugin_id>\
   ├── plugin.toml
   └── <plugin_id>.exe
   ```
3. 打开 HachimiMonitor「**设置 → 插件**」，点击 **重新扫描**，确认权限后点击 **授权并启用**。

---

## 从源码构建与安装

### 环境要求

- Windows 10 / 11 (x64)
- Rust stable (`x86_64-pc-windows-msvc`, `rustfmt`, `clippy`)

### 常用命令

```powershell
# 代码格式与静态检查
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings

# 运行全部插件单元测试
cargo test --workspace

# 编译全部插件并安装到 %APPDATA%\HachimiMonitor\HachimiMonitor\config\plugins\
.\scripts\install.ps1

# 或仅安装指定插件
.\scripts\install.ps1 -Plugin agy-quota
```

---

## 新增插件规范

1. 在 `plugins/<plugin-id>/` 下创建 Crate，引入共享 SDK：
   ```toml
   [dependencies]
   hachimi-plugin-sdk = { git = "https://github.com/yume233/HachimiMonitor", package = "hachimi-plugin-sdk" }
   ```
2. 在根目录 [Cargo.toml](Cargo.toml) 的 `workspace.members` 中加入 `"plugins/<plugin-id>"`。
3. 在 `plugins/<plugin-id>/plugin.toml` 中声明最小权限与 `[[bar_metrics]]` / `[[settings_schema]]`。
4. 更新本页「插件列表」表格。CI 与 Release 工作流会自动发现 `plugins/*/plugin.toml` 并打包发布。

安全模型与 NDJSON 协议规范见主仓库 [docs/PLUGINS.md](https://github.com/yume233/HachimiMonitor/blob/main/docs/PLUGINS.md)。
