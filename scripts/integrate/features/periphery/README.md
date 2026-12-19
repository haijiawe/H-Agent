# periphery — 通用外围能力

连接器登记、通用 Webhook/IM 桥、view/chat 分享链接、Forge 绑定、语音输入与朗读（多 Provider STT/TTS）、桌面工具策略与动态 UI 插件。通过 `h-agent web` 的 `/api/periphery/*` 管理，默认关闭、按需启用。

- 后端：`crates/cli/src/periphery`
- 设置页：`web/src/components/settings/PeripherySection.tsx`
- 安装时可用 `--connectors feishu,github` 等方式登记连接器