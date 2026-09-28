# Spec 目录索引与写作规范

本目录维护 ZephyrVox DesktopNative 的客户端行为契约。通用客户端行为规范直接放在 `spec/` 根目录；进入具体子系统（如控制面同步、UDP 语音链路）后按需新增对应专题文档。

技术选型与实现方案单独维护在 [`../architecture/`](../architecture/README.md)，界面布局与视觉交互规范维护在 [`../DESIGN.md`](../DESIGN.md)，不并入本目录；三者职责边界见 [`overview.md`](overview.md#4-规范设计与架构的边界)。

## 目录索引

- [`overview.md`](overview.md)：客户端定位、服务端对接边界、核心不变量与渐进阶段范围

## Front matter 格式

每份规范必须以 YAML front matter 开始，字段顺序和形式统一如下：

```yaml
---
title: "文档标题"
document_id: "zephyr-client-唯一文档标识"
status: "draft"
version: "0.1"
language: "zh-CN"
last_updated: "2026-12-10"
---
```

- `title` 与正文一级标题语义一致
- `document_id` 在 `spec/` 范围内唯一；文档移动时保持稳定，除非文档职责发生变化
- `status` 表示规范成熟度（如 `draft` / `active`），不用于记录实现进度
- `version` 表示规范版本，不是客户端程序版本号或服务端协议版本号
- `language` 使用 BCP 47 语言标签；当前规范使用 `zh-CN`
- `last_updated` 使用 `YYYY-MM-DD`，仅在规范内容变更时更新

## 写作与维护约定

- 使用中文描述契约，保留必要的代码标识、URL Scheme、HTTP/WS/UDP 字段名与标准术语
- 服务端 API 与线协议的唯一真相源位于 `CommunityServer`；本目录只定义客户端侧可观察行为、交互契约、状态一致性边界与失败恢复要求，不重复抄写整套服务端接口文档
- 按渐进原则在对应阶段启动前补全专题规范，不提前编造尚未定型的远期细节
- 拆分或移动文件后，同步更新本索引及所有相对链接；不在本目录之外另建重复版本
