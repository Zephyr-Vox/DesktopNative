# ZephyrVox DesktopNative

ZephyrVox DesktopNative 是面向 ZephyrVox CommunityServer 的原生桌面语音客户端，基于 Rust 与 `gpui-kit` 构建，聚焦低占用、流畅的桌面三栏语音频道体验、社区状态同步与权限管理。

## 核心能力

- **本地多社区管理与安全接入**：解析 `zephyrvox://` 与 `zephyrvoxs://` ServerCard 加入链接，支持自签名 TLS SPKI 指纹锁定、首次 Owner 激活与开放/邀请制账号接入。
- **语音优先的三栏工作台**：左侧集中呈现服务器切换、直接展开全部语音频道成员的频道树、语音状态泊坞与个人控制栏；中央提供语音频道成员舞台与悬浮通话控制；右侧提供可折叠在线成员目录。
- **双音频流与多设备协同**：面向麦克风与桌面音频两路独立语音流设计，明确区分服务器在线状态与单一设备语音归属，支持跨设备一键接管通话。
- **统一收口的社区管理设置页**：按当前账号权限在统一全屏设置页内集中管理频道/分组与私密 ACL、成员、邀请码、RBAC 角色/绑定/权限矩阵、三级禁言与服务端运行指标。
- **内置多语言界面（i18n）**：首期完整支持 English（`en`）与简体中文（`zh-CN`），支持在设置中即时切换并联动组件库语言。

## 当前开发状态

项目处于早期开发阶段。首期目标为完成完整桌面端 UI 与本地 Mock 交互调试环境，暂不接入真实网络同步与 UDP 音频链路；文字/公告消息收发待服务端提供对应协议能力后再行扩展。

## 本地运行

需要最新稳定版 Rust 工具链。Linux 环境编译与运行桌面窗口还需安装系统图形与输入依赖（如 Arch Linux 上的 `fontconfig`、`libxkbcommon`、`libxkbcommon-x11`、`libxcb`、`wayland`、`vulkan-icd-loader`）：

```sh
cargo run
```

## 文档导航

| 主题 | 文档 | 适用对象 |
| :--- | :--- | :--- |
| 桌面端设计规范 | [桌面端 UI 设计规范](DESIGN.md) | 界面设计与前端/UI 开发者 |
| 行为规范 | [行为规范索引](spec/README.md)、[客户端概览规范](spec/overview.md) | 产品设计与开发者 |
| 技术架构 | [技术架构索引](architecture/README.md)、[首期技术架构决策](architecture/first-phase-technology.md) | 架构与核心实现者 |
| 仓库协作 | [仓库代理与协作规范](AGENTS.md) | 贡献者 |
