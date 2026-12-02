# ColaNasOs — 给 AI 助手的入口

> 唯一真源是 `AGENTS.md`。本文件不再复制工作流表格与硬规则，避免多处数字漂移。

- 写代码 / 看页面：`dev.bat`（保存即热重载）。
- 单个功能改完：`npm run verify:fast`。
- 提交前 / 跨域改动：`npm run verify`。
- 发版 / Release：读 `.workbuddy/skills/colanas-release/SKILL.md`，默认只推 GitCode。
- 门禁选择器：`tool/verify.js` 的 `MODULE_RULES`；未识别路径自动退回全量。
