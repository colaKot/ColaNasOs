<!-- colanas-cli-version: {{VERSION}} -->
# colanas — ColaNasOs 命令行接入

当用户要求查看 / 检索 ColaNasOs 的内容（文件、相册、影视、音乐、整机监控）、查询 ColaNasOs 工程信息，或驱动 ColaNasOs 做端到端测试时，**直接使用 `colanas` 命令**，不需要配置任何 MCP 连接器。

## 通用约定

- 每次命令 stdout 只有一行 JSON：`{"ok":true,...}` 或 `{"ok":false,"code":"...","message":"..."}`；
- 退出码：`0` 成功，`1` 业务失败，`2` 参数错误，`3` 未连接内核 / 未配置令牌；
- 不确定参数时先运行 `colanas schema` 查看全部命令、参数与说明；
- 遇到退出码 3：让用户在 ColaNasOs「设置 → AI 接入」里点「一键接入」，或运行 `colanas connect --url http://127.0.0.1:7788 --token cnt_...`。

## 内容 / 相册（需要内核已运行 + 已配置只读令牌）

- `colanas status` — 查看连接状态
- `colanas files list /path --limit 50` — 列出 files 根内目录
- `colanas photo timeline --limit 20` — 相册时间轴
- `colanas photo recent --limit 30` — 最近照片
- `colanas photo search "关键词" --from <epoch> --to <epoch> --limit 30` — 搜索照片
- `colanas photo similar <photoId> --limit 12` — 以图搜图
- `colanas photo scenes` / `colanas photo scenes --label 日落` — 场景分布 / 某场景下照片
- `colanas photo faces --limit 20` — 人物相册（人脸簇）
- `colanas photo stats` — 相册统计
- `colanas video list --q 关键词 --limit 20`
- `colanas music list --q 关键词 --limit 20`
- `colanas system monitor` — CPU / 内存 / 磁盘 / 负载
- `colanas libraries` — 各媒体库概况

## 工程台（仅在源码仓库内通过开发版 JS CLI 使用，无需令牌；安装版 colanas.exe 不含 dev/test 组）

- `colanas dev doc-search "关键词" [--scope docs|wiki|agents|all] [--limit 30]`
- `colanas dev contract error --q notFound`（kind：error / api / i18n / app / glossary）
- `colanas dev api /api/v1/photo/timeline`（path 前缀或 --operation-id photoTimeline）
- `colanas dev facts` — 版本 / 应用 / 模块 / 契约计数 / CLI 命令数
- `colanas dev diag-digest` — verify 报告摘要
- `colanas dev diag-static` — 轻量只读检查
- `colanas dev logs --level error --q xxx --limit 50`

## 测试台（仅在源码仓库内通过开发版 JS CLI 使用，用 Electron 起隔离内核；安装版 colanas.exe 不含 dev/test 组）

1. `colanas test kernel-boot --port 7901` — 起隔离内核，返回 pid / baseUrl / dataDir（记录在 `test-kernels.json`，跨进程可查可停）
2. `colanas test auth-bootstrap --base-url http://127.0.0.1:7901 --username e2e_admin --password E2ePassw0rd!`
3. `colanas test token-issue --base-url http://127.0.0.1:7901 --scopes '*' --sub e2e`
4. `colanas test api GET /health --base-url http://127.0.0.1:7901`（可带 `--token`、`--body '{...}'`、`--expect-status 200`）
5. `colanas test smoke smoke:photo`（白名单 npm scripts）
6. `colanas test verify-report`
7. `colanas test logs --base-url http://127.0.0.1:7901 --level error`
8. `colanas test ui-shot --base-url http://127.0.0.1:7901 --route / --token <token> --out shot.png`（只允许本机地址，返回 PNG 绝对路径）
9. `colanas test ui-probe --base-url http://127.0.0.1:7901`（返回语义节点树与溢出项）
10. `colanas test kernel-stop --port 7901`（或 `--all`）

## 安装与自检

- `colanas version`、`colanas schema`、`colanas doctor`
- `colanas install-skill --status` / `colanas install-skill --all`
- 旧 MCP 连接器（`colanas-mcp` / `colanas-photo` 等）可以直接删除。