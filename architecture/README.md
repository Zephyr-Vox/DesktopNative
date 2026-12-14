# ZephyrVox DesktopNative 技术架构

本目录记录渐进式技术选型、模块边界、实现方案及留待后续阶段确定的事项，与定义行为契约的 [`spec/`](../spec/overview.md) 和界面设计规范 [`DESIGN.md`](../DESIGN.md) 分开维护。

## 文档索引

| 文档 | 职责 |
|---|---|
| [首期技术架构决策](first-phase-technology.md) | 第一阶段（UI + Mock 调试期）已固定技术栈、单包模块边界、Mock 调试设计及延后至二/三阶段的待定选型清单 |
| [运行时与音频管线架构](runtime-and-audio-pipeline.md) | 多 crate Workspace 边界、`zephyrvox-sdk` 运行时与 `AudioKit` 双工语音/桌面音频/提示音集成方案及测试分层 |

## 维护边界

- 行为契约写入 [`../spec/`](../spec/README.md)，视觉与交互规范写入 [`../DESIGN.md`](../DESIGN.md)，架构文档通过链接引用，不另行维护重复规范
- **渐进固定原则**：仅记录当前已进入或即将进入实施阶段的技术决策；未启动阶段（如真实网络层、UDP 语音与音频链路）只记录目标边界与待定项，不提前绑定具体第三方库
- 架构方案不得放宽规范要求；涉及可观察行为调整时，须先同步更新对应规范

## Front matter 格式

除本索引外，每份架构文档均以 YAML front matter 开始，字段顺序和格式与 [`../spec/README.md`](../spec/README.md#front-matter-格式) 保持一致：

```yaml
---
title: "文档标题"
document_id: "zephyr-client-arch-唯一文档标识"
status: "draft"
version: "0.1"
language: "zh-CN"
last_updated: "2026-12-10"
---
```

- `title` 与正文一级标题语义一致
- `document_id` 在 `architecture/` 范围内唯一，并与 `spec/` 标识不冲突
- `status` 表示架构方案成熟度（如 `draft` / `active`）
- `version` 表示文档版本，不作为程序版本号
- `language` 使用 BCP 47 语言标签（当前使用 `zh-CN`）
- `last_updated` 使用 `YYYY-MM-DD`，仅在文档实质内容变更时更新
