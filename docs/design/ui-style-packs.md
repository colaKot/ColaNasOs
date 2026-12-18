# UI 风格包（NasStylePack）× 布局（NasLayoutRegistry）指南

> 2026-12-18 起，界面的「**布局**」与「**视觉风格**」是两个正交选项：
> 布局 = 菜单放哪、怎么排（`theme.layout`）；风格 = 配色 / 材质 / 圆角 / 气质（`theme.style`）。
> 任意布局 × 任意风格自由组合；设置 → 外观 里两块画廊各自带缩略预览。

## 0. 布局（NasLayoutKind / NasLayoutRegistry，`layout_pack.dart`）

| id | 名称 | 形态 |
|---|---|---|
| `sideDouble` | 左侧双栏（默认） | AppShell 52px 纯图标轨 + AppNavShell 112px 左侧二级栏（NasSubNav，14 号字） |
| `topBar` | 顶部一体栏 | AppShell 48px 顶部通栏（logo + 一级图标/文字 + 头像）；AppNavShell 内容区顶部横向胶囊 NasSubTabs |
| `sideFlyout` | 悬浮二级 | AppShell 44px 图标轨；AppNavShell 左上角「菜单」按钮点开浮层 `_FlyoutPanel`（不常驻占宽） |
| `singleSidebar` | 单列树形 | AppShell 渲染 208px `TreeSidebar`（一级 App 分组 + 当前 App 缩进二级项）；二级选择通过 `AppNavBridge` 同步给 AppNavShell |
| `dock` | 底部 Dock | AppShell 底部居中悬浮 Dock（一级大图标）+ 顶部 AppNavShell 居中胶囊二级 |

- 设置页（SettingsPage）桌面端同样按 `theme.layout` 切换：`sideDouble`/`singleSidebar` 用左侧 `NasSubNav`，其余用顶部 `NasSubTabs`。
- 手机端固定底部 Tab 形态，不受布局影响；TV 始终用左侧双栏大栏。
- 新增布局：`NasLayoutKind` + `NasLayoutRegistry` 加一项 → `AppShell` / `AppNavShell` / 设置页补分支 → `StyleThumb` 的 `_LayoutSkeleton` 补缩略骨架 → i18n `layout.<id>` / `layout.<id>.desc`。

## 1. 现有风格

| id | 名称 | 类型 | 说明 |
|---|---|---|---|
| `soda` | 汽水（默认） | 新 | 墨蓝黑 / 霜白底，大圆角 + 单团柔光（实色浮卡，无模糊） |
| `mono` | 墨白 | 新 | 纸黑 / 米白纸底，细描边、低阴影、排版主导 |
| `night` | 夜航 | 新 | 深空 / 雾白底，蓝紫光晕 + 磨砂玻璃 |
| `folio` | 书卷 | 新 | 暖白纸 `#F4F1EA` / 深纸 `#171614`，墨字细线、低阴影 |
| `aurora` | 极光玻璃 | 经典 | 原默认风格，收进设置页「经典风格」折叠区 |
| `card` | 卡片白板 | 经典 | 纯色底 + 大圆角卡片 |
| `fluent` | 云母 | 经典 | 低饱和底 + Mica 面板 + 左侧强调竖条 |

- 持久化键：`theme.style`（字符串 id，不存下标；旧值继续有效）
- 未知 id 一律回退到 `NasStyleRegistry.defaultId`（`soda`），不会白屏
- 每套风格都同时支持 **黑底（深色）** 与 **白底（浅色）**；`theme.mode` 决定实际用哪套

## 2. 抽象结构

```
NasStylePack（style_pack.dart）
 ├─ id / nameKey / descKey / legacy
 ├─ light: NasPalette   ← 白底语义色（base / panel / panelBorder / ink / inkMuted）
 ├─ dark:  NasPalette   ← 黑底语义色
 └─ style: NasUiStyle   ← 指向 nasStyleSpec 的形状 / 材质 / 背景分支（style.dart）
```

- `NasTheme.styled(styleId: …)` 会读取风格包的 `palette(brightness)`，写进 `ColorScheme`
  （`surface / onSurface / onSurfaceVariant / surfaceContainer*`），全站页面自动跟随。
- `NasStyleScope` 把解析后的 `NasStyleSpec` 注入子树（面板色、圆角、阴影、背景、导航指示色）。
- 设置页风格卡片：`StyleThumb(styleId: …)` 用真实组件 + 当前风格包的语义色渲染缩略图。
- 紧凑导航对所有风格统一：一级 52px 纯图标轨（`AppShell`）+ 二级 112px 左侧紧凑栏
  （`NasSubNav` / `AppNavShell` / 设置页）；其他布局见 §0，风格只换皮、不换骨架。

## 3. 新增一套风格（三步）

1. **形状 / 材质 / 背景**：在 `packages/nas_ui/lib/src/style.dart`
   - 给 `enum NasUiStyle` 加一个值（如 `candy`）；
   - 在 `nasStyleSpec` 的 `switch` 里补一个分支，返回 `NasStyleSpec`
     （圆角、面板色、模糊、阴影、`navIndicator`、`contentPadding`、`cardRadius`、`background`、`baseColor`）。
     背景优先复用 `_GlowBackground`（单层烘焙位图，性能好）或 `_PaperBackground`；避免每帧实时渐变。
2. **登记风格包**：在 `packages/nas_ui/lib/src/style_pack.dart` 的 `NasStyleRegistry.packs` 里加一条：
   ```dart
   NasStylePack(
     id: 'candy',
     style: NasUiStyle.candy,
     nameKey: 'style.candy',
     descKey: 'style.candy.desc',
     light: NasPalette(base: ..., panel: ..., panelBorder: ..., ink: ..., inkMuted: ...),
     dark:  NasPalette(base: ..., panel: ..., panelBorder: ..., ink: ..., inkMuted: ...),
   ),
   ```
   注意 `light.base / dark.base` 必须与 `nasStyleSpec` 里的 `baseColor` 一致（测试会校验）。
3. **补文案并重新生成**：在 `contracts/i18n.json` 加 `style.candy`、`style.candy.desc` 两个键，
   在 `contracts/messages/zh-CN.json` 与 `en-US.json` 补译文，然后跑 `npm run gen:i18n`。

## 4. 自检

```bash
cd packages/nas_ui && flutter analyze --no-pub && flutter test
cd apps/colanas_os && flutter analyze --no-pub && flutter test test/style_thumb_test.dart test/app_shell_compact_test.dart
```

- `packages/nas_ui/test/style_pack_test.dart` 会遍历注册表里每一套 × 黑/白，
  校验调色板、底图基色、主题 surface 是否一致；
- `apps/colanas_os/test/style_thumb_test.dart` 遍历每套 × 黑/白渲染缩略图，防止溢出/报错。

## 5. 外观设置页约定

- 布局画廊（5 种，来自 `NasLayoutRegistry`）：`StyleThumb(styleId, layoutId)` 按布局骨架画缩略图
- 视觉风格画廊（汽水 / 墨白 / 夜航 / 书卷，「经典风格」折叠区放极光/卡片/云母）：缩略图 = 当前布局骨架 × 该风格配色材质
- 底色模式：深色（黑底）/ 浅色（白底）/ 跟随系统
- 主题色：`NasColorSchemes.curated`（6 个精选色）
- 字体：`NasFonts.visibleIds`（系统默认 / 无衬线）
- 语言
- TV 模式 / 能力提示 / 开机自启 / 静默启动 统一放在「其他 → 系统与设备」，不再混在「外观」