# TV 端字幕源合并 + 返回键分层（计划书）

> 目标版本：1.11.9（在 1.11.8 基础上继续，只发本地包）
> 范围：电视/安卓原生播放页（Media3 链）；桌面/Web（mpv 链）保持现有行为
> 前置：1.11.8 已修「外挂字幕 + 片源内嵌字幕同时显示」和「操作栏开着按返回直接退页面」的基本分层；本计划是它的下一层收敛

---

## 一、三条需求，对应三块改动

1. **字幕弹窗里要能看到「原声字幕」**，并且原声与本地下载的字幕同时存在时可以二选一。
2. **任何小窗（字幕窗、倍速窗、音轨窗、画质窗、设置、播放列表、更多、删除确认……）** 打开时按返回，只关这个窗，绝不能顺手退回影片列表。
3. **播放中（无小窗、操作栏已收起）按返回**，先给一句提示，再按一次才真的退出播放页——也就是连按两次才返回列表。

---

## 二、现状与根因（已定位到代码）

### 2.1 为什么弹窗里没有「原声字幕」

- 弹窗列的是 `_subs`，来自服务端 `/api/v1/video/subtitles`。
- 服务端确实会把内嵌字幕并进列表，名字是伪文件名 `#embedded:<index>`（`src/modules/video/routes/subtitles.ts:49`），播放器也支持按这个名字读取（`subtitles.ts:87`，`embedded-subs.ts:121`）。
- **但 `embeddedSubtitleFiles()` 只收文本轨**：`tracks.filter((t) => t.text)`（`src/modules/video/embedded-subs.ts:85`），文件头注释写得很明确 —— 图形字幕（PGS / DVD）不列出来（`embedded-subs.ts:22`）。
- 《最后的生还者》这类蓝光/Remux 片源的原声字幕恰恰是 **PGS 图形字幕**，于是：列表里没有它；但 Media3 的 `PlayerView` 内部 `SubtitleView` 一直在单独渲染它（`TvMedia3Playback.kt:662`），所以你关掉我们的字幕后「原来那条字幕就出来了」。
- 结论：**要显示真正的原声字幕，必须把原生层的字幕轨列表拿上来**，不能只依赖服务端的文本抽轨。

### 2.2 为什么小窗按返回会退回列表

- 页面只有一个布尔标志 `_tvPanelOpen`（`player_page.dart:458`），而且只有 `_showTvPanel()` 会置位（`player_page.dart:7183-7204`）——即只有「遥控器网格小窗」被覆盖。
- 以下弹层**完全没有被覆盖**：
  - `_showMediaInfo`（`player_page.dart:5044` `showModalBottomSheet`）
  - `_showSettings`（`5176` `showModalBottomSheet`）
  - `_showPlaylist`（`5311` `showModalBottomSheet`）
  - `_showMore`（`5551` `showModalBottomSheet`）
  - `_deleteCurrent` 的二次确认（`5574` `showDialog`）
  - `_showSubtitleSearch`（`3290` 起的 bottom sheet）
- Bottom sheet / dialog 是**路由**，它们自己不抢遥控器焦点时，返回键会落到页面自身的 `_onTvKey`（`6809`）→ `_tvBack()`（`6769`）。此时 `_tvPanelOpen == false`，于是流程继续往下走：先收操作栏，甚至直接「退出播放页」——而浮层还开着或者刚关掉，看起来就是「关个小窗结果退回列表」。

### 2.3 为什么最后一下返回太容易

- `_tvBack()` 第 ③ 层（`6786-6791`）是**直接 pop 页面**，没有确认、没有冷却窗口。

---

## 三、方案

### A. 字幕源合并：原声（内嵌）与字幕文件并列，二选一

#### A1. 原生层把字幕轨交出来（Kotlin）

文件：`apps/colanas_os/android/app/src/main/kotlin/com/colanas/os/TvMedia3Playback.kt`

1. 新增 `textTracks()`：遍历 `player.currentTracks.groups` 里 `type == C.TRACK_TYPE_TEXT` 的分组，逐轨输出：
   ```kotlin
   mapOf(
     "index" to runningIndex,          // 展平后的序号，与 selectTextTrack 对齐
     "label" to format.label,          // 片源自带的名字，可能为空
     "language" to format.language,    // 可能是 "und"
     "mime" to format.sampleMimeType,  // 用来判断 PGS / SRT / ASS
     "selected" to group.isTrackSelected(i),
     "supported" to group.isTrackSupported(i),
     "bitmap" to (mime 属于 PGS/DVD 图形),
   )
   ```
2. `emitState()` 增加两个字段（`TvMedia3Playback.kt:738`）：
   - `"textTracks" to textTracks()`
   - `"textTracksEnabled" to <内嵌轨当前是否开着>`
   `onTracksChanged` 已经在调 `emitState()`（`449-468`），轨列表变化会自动推上来，不用额外轮询。
3. 新增 `selectTextTrack(index: Int)`：与 `selectAudioTrack` 同构（`666-687`）——先 `setTrackTypeDisabled(C.TRACK_TYPE_TEXT, false)`，再 `clearOverridesOfType(TEXT)` + `setOverrideForType(TrackSelectionOverride(group.mediaTrackGroup, trackIndex))`。
4. `invoke()` 增加分支 `"setTextTrack" -> selectTextTrack(...)`（`689`）。
5. 保留现有 `setTextTracksEnabled`（`655`），语义改为**总开关**：外挂字幕生效 → 关；选原声轨 → 开 + 指定轨；全关 → 关。

> 为什么走原生而不是像现在这样抽成文本：PGS 是位图，抽文本只会得到空白；原生渲染能原样显示，且不占我们自绘层。

#### A2. Dart 侧接上轨列表

文件：`apps/colanas_os/lib/features/video/tv_media3_player.dart`

- `TvMedia3State` 增 `List<TvTextTrack> textTracks`、`bool textTracksEnabled`（`fromMap` 里解析 `map['textTracks']`，容错成空列表）。
- 新增模型 `TvTextTrack { int index; String? label; String? language; String? mime; bool selected; bool bitmap; }`。
- `TvMedia3PlayerController` 增 `Future<void> selectTextTrack(int index) => _invoke('setTextTrack', {'index': index});`（挨着 `setTextTracksEnabled`，`tv_media3_player.dart:275`）。

#### A3. 播放页：两个源、一个「关」

文件：`apps/colanas_os/lib/features/video/player_page.dart`

新增状态：
- `int? _embeddedTextTrack;`（当前选的原生内嵌轨序号，`null` = 不用内嵌）
- `List<TvTextTrack> get _embeddedTracks => _tvMedia3Player.state.value.textTracks;`

字幕面板（TV：`_tvSubtitlePanel` `7237`；手机：`4711-4740` 的菜单，同步加同样的分组，避免两端不一致）改成两段式：

```
［原声字幕（片源自带）］
  原声·中文（图形）      ← 选中时打勾，位图字幕标注“图形”
  原声·English
［字幕文件］
  中文字幕.srt
  双语.ass
［关闭字幕］
  ＋ 字号 / 位置 / 在线搜索（仅外挂生效时可用）
```

行为矩阵（关键，逐条实现）：

| 用户选择 | `_activeSub` | `_cues` | 原生内嵌轨 | 画面 |
|---|---|---|---|---|
| 选「原声·X」 | `null` | 空 | 开 + `selectTextTrack(X)` | 原生 SubtitleView 显示片源字幕 |
| 选字幕文件 | 文件名 | 解析后的 cues | 关（`setTextTracksEnabled(false)`） | Flutter 自绘层显示 |
| 选「关闭字幕」 | `null` | 空 | 关 | 无字幕 |
| 切集/重开媒体（`open()` 后，`1693`） | 保持上一次选择 | 同左 | 若上次是原声则重新开关 + 选回同一序号；若上次是外挂则保持关闭 | 与切集前一致 |

去重规则：**Android 原生分支把 `_subs` 里 `#embedded:` 开头的项过滤掉**（原生已经列了，且能显示图形字幕）；桌面 / Web（mpv 链）保持现状，继续用服务端的 `#embedded:N` 文本轨。

默认行为不变：不主动帮用户选原声，仍按 `VideoSubtitlePrefs.preferred` 自动挑外挂字幕；用户没设偏好且片子有外挂字幕时，维持 1.11.8 的现状（不选外挂 → 内嵌可显示）。选中结果只在本次播放内记忆，**不写进偏好**（避免下一部片子自动开一条语言不对的原声轨）。

样式说明：原生内嵌字幕的字号/位置由 Media3 的 `SubtitleView` 决定，我们现有的「字号 / 位置」设置只作用于外挂字幕——面板上给原声组加一行说明，避免用户以为是 bug。

### B. 返回分层：把「一个布尔」换成「一个浮层栈」

#### B1. 统一浮层计数

`player_page.dart`：

- `bool _tvPanelOpen` → `int _tvOverlayDepth`（保留注释与语义，改名是为了一眼看出是"层数"）。
- 新增工具方法：
  ```dart
  Future<T?> _withPlayerOverlay<T>(Future<T?> Function() open) async {
    _tvOverlayDepth += 1;
    try { return await open(); } finally { _tvOverlayDepth -= 1; }
  }
  ```
- `_showTvPanel`（`7183`）内部改用它（返回值语义不变）。
- 下列调用点全部包一层 `_withPlayerOverlay`：`_showMediaInfo`(5044)、`_showSettings`(5176)、`_showPlaylist`(5311)、`_showMore`(5551)、`_deleteCurrent` 的确认框(5574)、`_showSubtitleSearch`(3290)。

#### B2. `_tvBack` 改成四级

```dart
void _tvBack() {
  // 0) 150ms 节流（保留现有 _lastTvBackAt，6769-6773）
  // 1) 有浮层：只关最上面那一个，不碰操作栏、不碰页面
  if (_tvOverlayDepth > 0) { Navigator.of(context).pop(); return; }
  // 2) 操作栏显示：收起操作栏，继续播
  if (_controls) { _hideTimer?.cancel(); setState(() => _controls = false); return; }
  // 3) 都没有：进入「二次确认」而不是直接退出（见 C）
  _armExitConfirm();
}
```

要点：
- 第 1 步用 `pop()`（浮层一定是栈顶路由），不再用 `maybePop()`，避免又去过一遍目标路由的 `PopScope`。
- 删掉「小窗关掉后顺手 `_poke()` 让操作栏重新计时」以外的多余动作，保证关窗后**停在原地**。
- `PopScope`（`7426`）保持 1.11.8 的写法：TV 端 `canPop: _allowPop`，回调一律转 `_tvBack()`；只有二次确认通过才把 `_allowPop` 置 true 并 pop。

### C. 退出二次确认

新增状态：
- `DateTime? _tvExitArmedAt;`
- `Timer? _tvExitTimer;`
- 渲染：在播放页 Stack 顶部（操作栏之上、字幕层之下）加一个居中偏下的胶囊提示，文字 `再按一次返回，退出播放`，2.5 秒后自动消失。

逻辑：
```dart
void _armExitConfirm() {
  final now = DateTime.now();
  final armed = _tvExitArmedAt;
  if (armed != null && now.difference(armed) < Duration(seconds: 3)) {
    _tvExitTimer?.cancel();
    _tvExitArmedAt = null;
    setState(() => _exitHint = false);
    _allowPop = true;
    setState(() {});
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) Navigator.of(context).maybePop();
    });
    return;
  }
  _tvExitArmedAt = now;
  setState(() => _exitHint = true);
  _tvExitTimer?.cancel();
  _tvExitTimer = Timer(const Duration(milliseconds: 2500), () {
    if (!mounted) return;
    _tvExitArmedAt = null;
    setState(() => _exitHint = false);
  });
}
```

配套：
- 任何其它遥控器键、任何点击、任何播放操作（`_poke`、`_togglePlay`、seek、开操作栏、开浮层）都调 `_cancelExitConfirm()`：清定时器 + 清提示 + 清 `_tvExitArmedAt`。
- 二次确认提示**不进路由**（就是一个 `Positioned` 小胶囊），否则又会多一层浮层、把返回语义搅乱。
- 只在 TV 模式（`_tvMode || 原生 TV 播放`）生效；手机端保持现有「沉浸时先退全屏」的语义。

### D. 完整的返回优先级表（实现 + 文档同源）

| # | 当前状态 | 返回键行为 | 页面是否退出 |
|---|---|---|---|
| 1 | 有浮层（0 层以上） | 关最上面那一层 | 否 |
| 2 | 无浮层 + 操作栏显示 | 收起操作栏，继续播放 | 否 |
| 3 | 无浮层 + 操作栏收起 + 未确认 | 弹「再按一次返回退出播放」提示（2.5s） | 否 |
| 4 | 无浮层 + 操作栏收起 + 3s 内再按一次 | 退出播放页 | 是 |
| 5 | 手机上沉浸全屏 | 先退全屏（现状不变） | 否 |

---

## 四、改动清单

| 文件 | 改动 |
|---|---|
| `android/.../TvMedia3Playback.kt` | `textTracks()` 枚举、`selectTextTrack()`、`emitState` 增 `textTracks`/`textTracksEnabled`、`invoke` 增 `setTextTrack` |
| `lib/features/video/tv_media3_player.dart` | `TvTextTrack` 模型、`TvMedia3State` 两字段、`selectTextTrack()` |
| `lib/features/video/tv_player_controls.dart` | 面板支持分组标题（原声组 / 字幕文件组）；`TvPanelOption` 增可选 `group` 字段（不改键盘逻辑） |
| `lib/features/video/player_page.dart` | 字幕面板两段式 + 过滤 `#embedded:`；`_embeddedTextTrack` 状态与 `open()` 后对齐；`_tvOverlayDepth` + `_withPlayerOverlay` 覆盖 6 处弹层；`_tvBack` 四级；`_armExitConfirm` / `_cancelExitConfirm` / 提示胶囊；i18n |
| `lib/l10n`（或 `tr` 词典） | 新增 `player.embeddedSubtitleGroup`、`player.subtitleFileGroup`、`player.embeddedBitmapHint`、`player.backAgainToExit` |

不改：服务端 `embedded-subs.ts`（桌面/Web 仍用它；Android 端只是不再展示文本抽轨那份）、mpv 路径。

---

## 五、验收清单（电视真机）

1. 打开《最后的生还者》，字幕弹窗里能看到「原声字幕（片源自带）」这一组，且图形字幕有标注。
2. 选「原声·中文」→ 只有一行字幕，样式是片源自带的样子；选本地 `xxx.srt` → 只有一行，且跟随字号/位置设置。
3. 选「关闭字幕」→ 画面完全无字幕。
4. 切下一集 → 字幕选择与切集前一致。
5. 依次打开字幕窗 / 倍速窗 / 音轨窗 / 画质窗 / 设置 / 播放列表 / 更多 / 删除确认，每个都按一次返回 → 只关窗，画面还在这部片子里，操作栏状态不变。
6. 操作栏开着按返回 → 只收操作栏，继续播。
7. 操作栏收起、无小窗按返回 → 出现「再按一次返回，退出播放」；3 秒内再按 → 退出到影片列表；3 秒后再按 → 只是重新弹提示。
8. 提示出现后按方向键 / 点屏幕 → 提示消失，仍留在播放页。
9. 手机端回归：沉浸全屏按返回先退全屏；字幕菜单同样能看到原声组，且不双显。

---

## 六、发布

- `node tool/version.js --bump` → 1.11.9（不复用旧号）
- `flutter analyze` + 三端出包（手机 / TV / 相册）
- 投放 `update\local-apk{,-tv,-photo}`，旧包进 `_old`，不上 GitCode / Release
- 服务端内核无改动，不需要重装 Setup

---

## 七、风险与边界（先说清楚，避免后面返工）

1. **原生内嵌字幕不受我们的字号/位置控制**：它是 `SubtitleView` 渲染。若你要求统一字号，需要把内嵌轨改成「抽文本 + 自绘」，代价是 PGS 图形字幕无法显示、首次抽轨有 1~3 秒延迟。本计划按「保留原生渲染」走。
2. **`selectTextTrack` 依赖轨列表序号稳定**：切集/重开媒体后序号会重新算，所以 `open()` 后要按「语言 + mime」重新定位一次，找不到就退回「开总开关、让 Media3 自选」。
3. **`_withPlayerOverlay` 只包播放页自己的弹层**：如果将来有人新加一个 `showDialog` 忘了包，返回语义又会退化。代码里给 `_showTvPanel` 上方写硬性注释，并在评审清单里留一条。
4. **二次确认窗口 3 秒**是经验值；如果你觉得太短/太长，改成常量 `_kExitConfirmWindow` 一处即可。

---

## 八、实施记录（1.11.10）

已按本计划落地，过程中有三处调整，都写在这里以免以后翻代码时找不到原因。

### 8.1 浮层判断没有用「计数」，改成看路由层级

原计划是 `_tvOverlayDepth` + 每一处弹层包 `_withPlayerOverlay`。实际实现时改成：

```dart
bool get _hasOverlayAbove => !(ModalRoute.of(context)?.isCurrent ?? true);
```

理由：计数方案要求「以后新增弹层必须记得包一层」，漏一处就复现同样的 bug；而播放页自己的路由一旦不在最上层，就说明上面还压着别人，天生覆盖所有现在和未来的 `showDialog` / `showModalBottomSheet`。代价是不能再区分「浮层是哪一种」，但返回动作本来就一样（只关最上面那层）。

### 8.2 字幕面板用前缀标注，没有做分组标题

`TvPlayerPanel` 是 `Wrap` 网格，键盘索引按 `options[i]` 的序号做加减，插入不可聚焦的「分组标题」会打乱上下左右移动的视觉与索引对应。所以改成文案前缀：`原声·中文`、`原声·English · 图形字幕`，字幕文件保持文件名。信息量一样，键盘逻辑零改动。

### 8.3 顺手修了 TV 面板溢出（这正是「看不到原声」的另一半原因）

`TvPlayerPanel` 原来是 `Dialog` 里的 `Wrap`，没有滚动、没有最大高度。字幕面板加上原声轨后条目到 10~11 个，720p 或缩放较大的电视上会直接裁掉底部几行——用户看到的就是「列表里没有原声」。本次加了两件东西：

- `ConstrainedBox(maxHeight: 屏幕高 * 0.72)` + `SingleChildScrollView`；
- 每个可选项挂 `GlobalKey`，方向键移动后 `Scrollable.ensureVisible` 把焦点格滚进视野，打开面板时也先滚到当前选中项。

### 8.4 原生内嵌轨的数据通路

- Kotlin `TvMedia3Playback.kt`：新增 `textTrackInfos()`（遍历 `currentTracks` 的 TEXT 组，输出 index/label/language/mime/selected/supported/bitmap）、`selectTextTrack(index)`（`clearOverridesOfType(TEXT)` + `TrackSelectionOverride`）、`textTracksEnabled` 字段；`emitState()` 增加 `textTracks` / `textTracksEnabled`；`invoke()` 增加 `setTextTrack`。
- Dart `tv_media3_player.dart`：`TvTextTrack` 模型、`TvMedia3State.textTracks/textTracksEnabled`、`selectTextTrack()`。
- `player_page.dart`：`_activeEmbedded`（`null` = 沿用自动挑选、`>=0` = 指定原声轨、`-1` = 明确关闭）、`_embeddedKey`（语言+是否图形，用来在切集后重定位）、`_syncNativeTextTracks()`、`_chooseEmbeddedSubtitle()`；`open()` 之后同步一次并在 900ms 后再对一次（轨列表通常在 `onTracksChanged` 之后才到）。

### 8.5 产物

版本 **1.11.10**（colanas_os build 162 / photo 149），三端已投放到 `update\local-apk{,-tv,-photo}`，1.11.9 及更早的包已移入各自 `_old`。未上传 GitCode / 未建 Release。

### 8.6 未在真机验收

电视端两条新交互（原声字幕可选、返回四层）与面板滚动都只过了 `flutter analyze`，需要在电视上按验收清单逐条确认；尤其要确认「PGS 图形字幕选中后 SubtitleView 真的会出画面」——Media3 的 `setTrackTypeDisabled(TEXT,false)` 与显式 override 组合在部分老设备上可能被 `SubtitleView` 的 `visibility` 抢先覆盖，若出现「选了原声但没字幕」，先查日志 tag `ColaNasMedia3` 的 `text tracks enabled=` 与 `text track selected=`。

