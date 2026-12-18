# UI 风格包（NasStylePack）与新增风格指南

> 2026-12-18 起，界面风格由 `packages/nas_ui` 的 **风格注册表** 统一管理。
> 设置 → 外观 的「风格画廊」直接读注册表，新增一套风格 **不需要改设置页**。

## 1. 现有风格

| id | 名称 | 类型 | 说明 |
|---|---|---|---|
| `soda` | 汽水（默认） | 新 | 墨蓝黑 / 霜白底，大圆角 + 单团柔光（实色浮卡，无模糊） |
| `mono` | 墨白 | 新 | 纸黑 / 米白纸底，细描边、低阴影、排版主导 |
| `night` | 夜航 | 新 | 深空 / 雾白底，蓝紫光晕 + 磨砂玻璃 |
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
  （`NasSubNav` / `AppNavShell` / 设置页），一级和二级都在左侧，风格只换皮、不换骨架。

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

- 界面风格画廊（新风格在 `primaryPacks`，「经典风格」折叠区放 `legacyPacks`）
- 底色模式：深色（黑底）/ 浅色（白底）/ 跟随系统
- 主题色：`NasColorSchemes.curated`（6 个精选色）
- 字体：`NasFonts.visibleIds`（系统默认 / 无衬线）
- 语言
- TV 模式 / 能力提示 / 开机自启 / 静默启动 统一放在「其他 → 系统与设备」，不再混在「外观」