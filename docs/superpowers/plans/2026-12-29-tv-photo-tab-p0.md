# TV 端「相册」Tab（P0）实现计划

> 面向执行者：按 `executing-plans` 逐任务实现。步骤用 `- [x]` 跟踪进度。
> 本计划只做设计稿 v5 §10.1 的 P0 范围（不含 P1 旅程回放、实况自动播）。

**目标：** 在 TV 顶栏「音乐」之后新增「相册」tab：首页货架（最近旅程 Hero + 4 排）→ 时间轴（右侧单列「年月」索引栏 + 按住线性加速连发 + 双向续翻）→ 人物墙/人物详情 → 旅程列表/旅程详情 → 全屏查看器；全流程只用方向键 / OK / 返回，后端零改动。

**架构：** 新增 `apps/colanas_os/lib/features/tv/photo/` 目录：`TvPhotoSection` 持有分区内页面栈（home / timeline / people / person / journeys / journey），`TvBackController` 逐级退栈；`TvPhotoGrid` 是通用的按天分组虚拟化网格（`ListView.builder + itemExtentBuilder`）；`TvTimelineFeed` 是全局时间流的可跳转双向窗口；`TvPhotoTimelineRail` 是右侧单列年月索引（按年懒加载 `photoCalendar` + `TvHoldRepeater` 线性加速）；查看器走 `Navigator.push` 全屏路由。

**技术栈：** Flutter 3.47（Dart）、material_ui / nas_core / nas_media / nas_ui、flutter_map 8.4 + latlong2、media_kit（复用 PhotoVideoPage）。

**规格：** `docs/design/TV端相册tab-设计与实施计划-2026-12-26.md`（v5）

## 全局约束

- 只用方向键 / OK / 返回；长按仅时间轴右侧年月索引栏的 ↑↓ 做线性加速（350ms 首延迟；160ms→30ms 线性 3s 封顶；松手即停）。
- 文案禁止硬编码：键写 `contracts/i18n.json`，译文写 `contracts/messages/zh-CN.json` / `en-US.json`，`npm run gen:i18n`。
- 提交只 add 本任务新增/修改的文件；仓库有用户并发未提交改动（Rust / i18n / client.dart 等），**禁止全量 add**。
- i18n / 生成文件（contracts/*、assets/i18n、nas_core/l10n、client.dart）在本次开始前已有用户未提交改动 → 只改不提交（留给用户一并提交），最终说明清楚。
- 时间轴窗口排序固定 `taken_at DESC, id ASC`；游标 `base64url("<takenAt秒>|<id>")` 去 `=` 填充。

## 文件结构

| 文件 | 职责 |
|---|---|
| `features/tv/photo/tv_photo_feed.dart` | 游标编解码、年月区间、日期分组/格式化、`TvPhotoFeed`、`TvTimelineFeed`、`TvHoldRepeater` |
| `features/tv/photo/tv_photo_widgets.dart` | 缩略图 URL / 瓦片角标 / 旅程卡 / 人物卡 / 那年今日卡 / 入口卡 / 骨架条 |
| `features/tv/photo/tv_photo_grid.dart` | `TvPhotoGrid`：按天分组行摊平、`ListView.builder+itemExtentBuilder`、`cacheExtent 2 屏`、FocusNode 池（默认按 id）、尾部加载行、滚动回调 |
| `features/tv/photo/tv_photo_timeline_rail.dart` | 右侧单列年月索引栏：倒序 `YYYY年M月`、按年懒加载/预取/缓存、`.cur`/焦点环、`TvHoldRepeater` |
| `features/tv/photo/tv_photo_timeline_page.dart` | 时间轴页：顶部统计 + 左网格右索引；键位拦截（→ 进栏、←/返回 回网格、↑↓ 加速）；跳转/双向续翻/prepend 偏移补偿/epoch |
| `features/tv/photo/tv_photo_home.dart` | 首页货架：Hero + 最近旅程/人物/那年今日/最近照片 四排（行尾入口卡）+ 分块加载 |
| `features/tv/photo/tv_photo_people_page.dart` | 人物墙 + 人物详情（按天网格，`photoFaces` 去重） |
| `features/tv/photo/tv_photo_journeys_page.dart` | 旅程列表（4 列大卡）+ 旅程详情（静态地图 + 站点条 + 帧网格） |
| `features/tv/photo/tv_photo_viewer_page.dart` | 全屏查看器：模糊底 + contain 主图、顶/底信息、OK 幻灯片 5s、↑ 信息面板、返回退出、视频分流 PhotoVideoPage |
| `features/tv/photo/tv_photo_section.dart` | 分区入口：页面栈、`back.handler/overlay`、共享 summary/日历缓存 |
| 修改 `tv_shell.dart` | 去隐藏 photo、`_TvTabKind.photo`、`addMidTabs` 音乐后插相册、隐藏 0 条 image 库 tab、`_buildSection` |
| 修改 `features/photo/photo_video_page.dart` | 播放/暂停快捷键补 `select`/`gameButtonA` |

## 审查重点（Review Focus）

1. 时间轴在 66,769 条下滚动 / 上下续翻不卡死（行虚拟化 + cacheExtent 2 屏 + 节点按 id）。
2. 跳月后向上滚动（prepend）焦点那张不跳、不丢、不重复。
3. 索引栏按住 ↓：首下立即 1 条，0.35s 后连发且线性加速，松手即停；网格不加速。
4. 同秒多张跨页不重不漏（id 去重）；跳转后晚到的旧请求结果不拼进新窗口。
5. 家庭账号切换后不残留上一账号的数据（分区 State 随 tab 重建销毁，无全局单例缓存）。

---

### 任务 1：i18n 键与生成

**文件：** `contracts/i18n.json`、`contracts/messages/zh-CN.json`、`contracts/messages/en-US.json`（跑 `npm run gen:i18n`）

- [x] 按 §9.3 增加 `tv.tab.photo` 与 `tv.photo.*` 全部键（结构按字母序插入，占位符与 zh 文案一致）。
- [x] `node tool/gen-i18n.js` 通过，`node tool/gen-i18n.js --check` ok。

### 任务 2：`tv_photo_feed.dart` 纯逻辑 + 单测

**文件：** 新建 `features/tv/photo/tv_photo_feed.dart`、`test/tv_photo_feed_test.dart`

- [x] 写失败测试：`encodeTvCursor/decodeTvCursor` 与服务端互逆且无 `=`；`tvMonthRangeSec(2026,2)` 与 `tvYearRangeSec(2024)`、跨年 12 月；日期分组跨页合并/未知日期；`TvTimelineFeed` 的 `jumpTo`/`loadOlder`/`loadNewer`/去重/`hasNewer=false`/epoch 丢弃；`TvHoldRepeater.intervalAt` 曲线（0→160ms、1.5s→95ms、≥3s→30ms）。
- [x] 实现并让 `flutter test test/tv_photo_feed_test.dart` 通过。

### 任务 3：`tv_photo_widgets.dart` + `tv_photo_grid.dart`

- [x] 实现缩略图 URL（`MediaUrls.thumbnail`，视频用 `posterSeekOf` 抽帧）、角标、通用卡片、骨架。
- [x] 实现 `TvPhotoGrid`：按天分组摊平行、`ListView.builder + itemExtentBuilder`、`itemExtentBuilder` 行高固定、`cacheExtent` 2 屏、焦点节点池可注入（时间轴用 id key）、`onLoadMore`、底部加载/失败/到底行、`onFocusItem` 回调、`jumpToIndex`。

### 任务 4：`tv_photo_timeline_rail.dart` + `tv_photo_timeline_page.dart`

- [x] 索引栏：倒序 `YYYY年M月` + 张数，年份集合来自 summary.byYear（兜底 year-covers），年份交界细线，按年 `photoCalendar` 懒加载 + 预取 + 缓存 + epoch，`.cur` 标记、焦点环、提示胶囊，`TvHoldRepeater`。
- [x] 时间轴页：`Focus(onKeyEvent)` 拦截：网格最右列 → 进栏（落在当前视图年月）；栏内 ↑↓ 加速移动；← 回网格；跳转（`OK` 走 `jumpTo`）后焦点回新窗口第一张；滚动到顶触发 `loadNewer` 并做 offset 补偿；距尾 ≤24 触发 `loadOlder`；跳转时旧内容压淡遮罩；空/错态。
- [x] `photoTimeline` 首屏 + `photoCalendar(2026/2025)` 并发；统计串。

### 任务 5：`tv_photo_home.dart`、`tv_photo_people_page.dart`、`tv_photo_journeys_page.dart`、`tv_photo_viewer_page.dart`、`tv_photo_section.dart`

- [x] 首页：`initState` 并发 3 请求分块 setState；Hero、四排（行尾可聚焦入口卡）、骨架、空态、部分失败提示；`firstFocusNode` 绑定 Hero。
- [x] 人物墙（`photoFaceClusters` 过滤具名 + 缓存）+ 详情（`photoFaces` 去重 feed）。
- [x] 旅程列表（`photoJourneyTrips` 分页 12）+ 详情（`photoJourneyTrip` + `photoJourneyFrames`；FlutterMap 只读 + 站点条 + 帧网格）。
- [x] 查看器：全屏路由 + Focus 键位（←→ 切图 150ms 去抖、OK 幻灯片 5s 切换、↑ 信息、返回 pop）；预取 ±；`mediaKind == 'video'` → `PhotoVideoPage`；信息面板 `photoExif` + `/photo/ai-info`。
- [x] `TvPhotoSection` 状态栈 + back.handler/overlay + 索引栏返回先退栏；`firstFocusNode`。

### 任务 6：`tv_shell.dart` 接入 + `photo_video_page.dart` OK 键

- [x] `_hiddenApps` 去 `photo`；`_TvTabKind.photo`；`addMidTabs()` 音乐后加相册；通用循环跳过 `photo`；`videoApp == null` 兜底补相册；视频库循环跳过 `libType=='image' && items==0`；`_buildSection` 加 photo。
- [x] `photo_video_page.dart` 播放/暂停快捷键补 `select` / `gameButtonA`。

### 任务 7：验证与提交

- [x] `cd apps/colanas_os && flutter analyze`
- [x] `cd apps/colanas_os && flutter test test/tv_photo_feed_test.dart`
- [x] 根目录 `npm run verify:fast`
- [x] 只 add 新增的 `features/tv/photo/*`、`test/tv_photo_feed_test.dart`、`tv_shell.dart`、`photo_video_page.dart`（以及本计划文档）分批提交；i18n/生成文件不提交（与用户改动重叠，留给用户）。


---

## 执行记录（2026-12-29）

- 裁决：不在独立 worktree 执行——仓库已有用户并发未提交改动（Rust / AI 等），按先前约定只对指定文件 `git add`，避免全量提交。
- 裁决：`contracts/i18n.json`、`contracts/messages/*`、`packages/nas_core/lib/l10n/*`、`apps/colanas_os/assets/i18n/*` 在开工前已被用户改动，本次追加的 `tv.photo.*` 键与用户改动处于同一 hunk → 只改不提交，留给用户一并提交（`node tool/gen-i18n.js --check` 已通过）。
- 裁决：Flutter 3.47 的 `cacheExtent` 已废弃 → 改用 `scrollCacheExtent: ScrollCacheExtent.viewport(2)`（等价 2 屏）。
- 裁决：`loadNewer` 的 asc 结果先按 `taken_at DESC, id ASC` 重排再 prepend（直接 reverse 会把同秒多张的 id 顺序倒过来）。
- 验证：`flutter analyze` 无问题；`flutter test test/tv_photo_feed_test.dart test/tv_photo_ui_smoke_test.dart` 12/12 通过；`node tool/check/dart-pkgs.js` 全通过；`node tool/check/music-compat-smoke.js` 单跑 96/96 通过（并行 verify:fast 首轮该步疑似抢端口偶发失败）。

## P1 执行记录（2026-12-29，承接设计稿 §10.2）

- [x] 旅程回放页 `tv_photo_journey_replay_page.dart`：`JourneyPlayer` 固定 1 秒/帧自动播；`OK`/媒体播放暂停 = 暂停/继续（播完再按 = 从头重播）；`←/→` 逐帧并暂停；`↑` 开/关信息面板；返回退出；分段进度条高亮当前站；右下 416×248 FlutterMap 小地图跟随当前站；预取 ±2 帧；接近尾部按游标 `photoJourneyFrames` 续翻 `appendFrames`；尾部提示 5 秒淡出。
- [x] 旅程详情页：加 `回放整趟` 按钮（`_replayNode`，为默认焦点），保留原始 `PhotoJourneyFrame` 与 `nextCursor` 传给回放页。
- [x] 查看器实况照片：切到实况张自动 `media_kit` 静音播一次（`setVolume(0)`、`livePhoto(id)` + 鉴权头），播完/出错回静态图；离开该张或进视频前 `dispose`。
- 裁决：人物 `namedOnly` 服务端优化、查看器视频统一两个可选项本轮不做（服务端 Rust/TS 双实现改动且无用户可见阻塞，留作后续）。
- 验证：`flutter analyze` 无问题；`flutter test test/tv_photo_feed_test.dart test/tv_photo_ui_smoke_test.dart test/journey_player_test.dart` 24/24 通过；`node tool/gen-i18n.js --check` 通过（keys=4460）；`node tool/check/dart-pkgs.js` 全通过。
- 说明：新增 i18n 键（`tv.photo.journey.replay.{hint,place,onTheWay,frameCounter}` 等）与用户未提交 i18n 改动同 hunk，仍只改不提交，留给用户一并提交。

## P1 可选项执行记录（2026-12-29）

- [x] 人物 `namedOnly` 服务端优化：TS `src/modules/photo/ai/{schemas,face}.ts` 与 Rust `Rust/crates/colanas-domains/src/photo/routes_faces.rs` 的 `GET /api/v1/photo/faces/clusters` 增加 `namedOnly`（`name is not null and name <> ''`）；契约 `contracts/openapi.json` 已重新导出（含 `namedOnly`），Dart 客户端 `photoFaceClusters(namedOnly:)` 已重新生成；TV 人物墙 `TvPhotoPeoplePage` 带 `namedOnly: true` 调用，客户端仍保留 `name` 非空兜底过滤兼容旧内核。
- [x] 查看器视频统一：已评估，**不切换**到影视 `PlayerPage`（强耦合 `VideoItem`/`/video/stream-url` 令牌、转码会话、字幕、续播；photo 短视频现状 `PhotoVideoPage` 已带鉴权头与 OK 播放暂停键；另开令牌流只扩大鉴权面不减少遥控器操作）。结论已写入设计稿 §10.2。
- 裁决：`contracts/openapi.json`、`sdk/*/client.*`、`packages/nas_core/lib/api/client.dart` 的重新生成同时带出了用户未提交的 AI 记忆接口（10 个操作）→ 按既有约定不提交这些生成文件，只提交手写源码与 `sdk/typescript/types.ts`（仅 `namedOnly` 一行），生成物留给用户一并提交。
- 验证：`flutter analyze` 无问题；`flutter test test/tv_photo_feed_test.dart test/tv_photo_ui_smoke_test.dart` 12/12 通过；`node tool/check/dart-contract-smoke.js` 6/6 通过；`cargo check -p colanas-domains` 通过；`npx tsc -p tsconfig.json` 通过。
