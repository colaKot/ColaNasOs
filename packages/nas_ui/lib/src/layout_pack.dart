/// 桌面导航布局：与「视觉风格」正交，可自由组合（例：顶部一体栏 + 墨白）。
///
/// - 持久化键：`theme.layout`（字符串 id，不存下标；未知 id 回退 [defaultId]）
/// - 每种布局只换「导航机箱」，内容页组件全部共用；
/// - 以后新增布局：在这里加一个 [NasLayoutOption]，在外壳（`AppShell` / `AppNavShell`
///   / 设置页）补对应分支，并在 `StyleThumb` 里补缩略骨架。
enum NasLayoutKind {
  /// 左侧双栏（默认）：52px 纯图标轨 + 112px 紧凑二级左侧栏
  sideDouble,

  /// 顶部一体栏：48px 顶部通栏（logo + 一级 + 二级横向胶囊），无左侧栏
  topBar,

  /// 图标轨 + 悬浮二级：44px 纯图标轨，二级菜单点开以浮层出现、不常驻占宽
  sideFlyout,

  /// 单列树形侧栏：208px 单列，一级 App 下缩进显示二级项
  singleSidebar,

  /// 底部悬浮 Dock：无侧栏，一级入口在底部居中毛玻璃 Dock，二级是顶部横向胶囊
  dock,
}

class NasLayoutOption {
  const NasLayoutOption({
    required this.id,
    required this.kind,
    required this.nameKey,
    required this.descKey,
  });

  final String id;
  final NasLayoutKind kind;

  /// i18n 文案键（`contracts/i18n.json`）
  final String nameKey;
  final String descKey;
}

class NasLayoutRegistry {
  const NasLayoutRegistry._();

  static const String defaultId = 'sideDouble';

  static const List<NasLayoutOption> options = <NasLayoutOption>[
    NasLayoutOption(
      id: 'sideDouble',
      kind: NasLayoutKind.sideDouble,
      nameKey: 'layout.sideDouble',
      descKey: 'layout.sideDouble.desc',
    ),
    NasLayoutOption(
      id: 'topBar',
      kind: NasLayoutKind.topBar,
      nameKey: 'layout.topBar',
      descKey: 'layout.topBar.desc',
    ),
    NasLayoutOption(
      id: 'sideFlyout',
      kind: NasLayoutKind.sideFlyout,
      nameKey: 'layout.sideFlyout',
      descKey: 'layout.sideFlyout.desc',
    ),
    NasLayoutOption(
      id: 'singleSidebar',
      kind: NasLayoutKind.singleSidebar,
      nameKey: 'layout.singleSidebar',
      descKey: 'layout.singleSidebar.desc',
    ),
    NasLayoutOption(
      id: 'dock',
      kind: NasLayoutKind.dock,
      nameKey: 'layout.dock',
      descKey: 'layout.dock.desc',
    ),
  ];

  static NasLayoutOption find(String id) {
    for (final option in options) {
      if (option.id == id) return option;
    }
    return options.first;
  }

  static bool contains(String id) {
    for (final option in options) {
      if (option.id == id) return true;
    }
    return false;
  }

  static NasLayoutKind kindOf(String id) => find(id).kind;
}