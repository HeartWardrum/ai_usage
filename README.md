# AI Usage Bar (Windows 11)

极致轻量的 Windows 11 专用任务栏额度监控小工具（Rust + 原生 Win32 / Direct2D，无 WebView2 / Electron），支持在任务栏左侧常驻显示 **Antigravity** 和 **Codex (ChatGPT)** 的 **5 小时 / 周额度**。

## 特性
- **原生 Win11 任务栏悬浮条**：自动贴合任务栏左侧空白区，支持拖动微调位置、深浅色自动跟随系统、Per-Monitor High DPI 锐利渲染、全屏游戏/视频自动隐藏。
- **零侵入公开接口**：
  - **Antigravity**：通过官方 Antigravity CLI（`agy usage --json`）读取同账号额度。
  - **Codex (ChatGPT)**：通过官方 OpenAI Codex CLI（`codex app-server` JSON-RPC `account/rateLimits/read`）读取同账号 5 小时与周额度。
- **系统托盘 + Win11 圆角详情面板**：左键单击小条或托盘图标弹出详情卡片，查看重置倒计时并支持一键刷新；右键菜单支持切换「剩余% / 已用%」、锁定位置、演示模式与开机自启。

## 前置准备（安装并登录官方 CLI）

1. **Antigravity CLI (`agy`)**（与 Antigravity App 共享同一 Google 账号额度）：
   ```powershell
   irm https://antigravity.google/cli/install.ps1 | iex
   agy
   ```
2. **OpenAI Codex CLI (`codex`)**（与 ChatGPT 账号共享 5h / 周额度）：
   ```powershell
   npm install -g @openai/codex
   codex login
   ```

## 编译与运行

```powershell
cargo build --release
.\target\release\ai-usage-bar.exe
```

尚未安装/登录 CLI 时，可以先用演示数据预览界面：
```powershell
.\target\release\ai-usage-bar.exe --demo
```
