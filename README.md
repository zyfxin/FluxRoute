<p align="center">
  <img src="resources/logo.png" width="96" height="96" alt="FluxRoute Logo" />
</p>

<h1 align="center">FluxRoute</h1>

> 基于 **Rust + GPUI + Mihomo** 打造的独立 Windows 11 原生 Mica 多订阅智能代理网关，专注**按进程锁定固定出口节点**与极致流畅的原生桌面体验。

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0078D4.svg)](#)
[![Built with Rust](https://img.shields.io/badge/Built%20with-Rust%20%2B%20GPUI-orange.svg)](#)

---

## 核心特性

- **多订阅节点聚合 & 跨订阅进程锁定**
  - 支持导入多个 Clash / Mihomo 订阅，并可一键从本机 Clash Verge 导入现有订阅。
  - 可将任意桌面软件（按进程名 / 完整路径 / 所在目录）锁定到**任意订阅下的指定固定节点**，优先级最高；其余流量继续按主订阅规则智能分流（国内直连 / 广告拦截 / 策略组）。
- **四种清晰路由模式**
  - **规则分流**：日常按主订阅规则分流，同时优先命中已配置的指定进程固定节点。
  - **仅指定进程**：只代理「进程分流」列表里的软件，其他全部流量直连。
  - **全局代理 / 全部直连**：一键切换全局出口或全机直连。
- **Windows 11 原生 Mica 质感界面**
  - 纯 Rust + `gpui-kit` 硬件加速渲染，无 Electron / WebView 内存负担。
  - 原生 DWM Mica 材质背景，深浅主题切换平滑自然，零额外前端运行时开销。
- **完整网关能力**
  - **概览页直接切节点**：首页内联切换代理组与节点，下拉列表实时显示延迟并支持按延迟排序。
  - **并发延迟测速**：支持 Mihomo 原生分组并发测速与单节点即时测速。
  - **系统代理 & TUN 虚拟网卡**：单一 TUN 总开关（默认 `gVisor` + `DNS 劫持` + 关闭严格路由以兼容 WSL / Tailscale / 虚拟机），高级参数收拢在独立弹窗中。
  - **实时连接 & 独立运行日志**：实时观测进程流量速率、命中规则、代理链路，日志支持关键字与级别过滤。
  - **原生系统托盘**：默认关闭窗口隐入右下角托盘继续后台运行，支持左键唤起、右键快速切换模式 / 系统代理 / TUN 与安全退出。
  - **GitHub 在线更新**：内置 GitHub Releases 检查与一键下载自更新（直连受限时自动回退本地 Mihomo 代理端口加速）。

---

## 快速使用

### 方式一：直接下载 Release 便携包（推荐）

前往 [GitHub Releases](https://github.com/zyfxin/FluxRoute/releases) 下载最新的 `FluxRoute-windows-x86_64-portable.zip`，解压后直接运行 `fluxroute.exe` 即可。

> **提示**：如需开启 **TUN 虚拟网卡模式**，请以管理员身份运行或在概览页点击「管理员重启」。

### 方式二：从源码编译

1. 安装 [Rust 工具链](https://rustup.rs/)（Windows MSVC）。
2. 下载 [Mihomo (Clash.Meta)](https://github.com/MetaCubeX/mihomo/releases) Windows amd64 核心，重命名为 `mihomo.exe` 并放到项目目录下的 `core/mihomo.exe`（或在客户端「系统设置 → 选择自定义内核」中指定）。
3. 编译运行：

```powershell
# 运行单元测试
cargo test

# 运行独立内核自检
cargo run -- --self-check

# 编译正式版
cargo build --release
```

生成的可执行文件位于 `target\release\fluxroute.exe`。

---

## 数据目录

FluxRoute 所有配置、订阅缓存与运行内核配置均保存在当前用户的本地目录中，不污染安装目录：

```text
%LOCALAPPDATA%\FluxRoute\
├── state.json           # 客户端设置与进程分流规则
├── subscriptions.json   # 订阅元信息
├── profiles\            # 各订阅本地 YAML 缓存
├── updates\             # GitHub 在线更新缓存
└── core\
    ├── config.yaml      # 动态生成的 Mihomo 运行配置
    └── *.mmdb / *.dat   # GeoIP / GeoSite 数据库
```

---

## 致谢

- [MetaCubeX/mihomo](https://github.com/MetaCubeX/mihomo) — 强大的代理内核引擎
- [gpui-kit](https://crates.io/crates/gpui-kit) — 高性能 Rust GPUI 桌面组件库
- [Ray-lea/Argus](https://github.com/Ray-lea/Argus) — Windows 11 原生 Fluent + Mica 视觉设计参考

---

## License

本项目源码采用 [MIT License](LICENSE) 开源。
