import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../core/app_settings.dart';
import '../core/app_visibility.dart';
import 'app_visuals.dart';
import 'nav_spec_adapter.dart';
import 'shell_back.dart';

// 二级侧栏的旧宽度常量：桌面端已改为顶部 40px 横向胶囊二级导航（NasSubTabBar），
// 这里保留常量只为兼容可能引用它们的旧代码/测试。
const double kAppNavCollapsedWidth = 56;
const double kAppNavExpandedWidth = 128;

/// 设置页（自带二级标签，不走 AppNavShell）与 singleSidebar 单列树形侧栏的桥：
/// AppShell 在「设置」下展开的二级树用它对上 SettingsPage 当前选中的分组。
class SettingsNavBridge {
  const SettingsNavBridge._();

  static final ValueNotifier<String> key = ValueNotifier<String>('');
  static void Function(String id)? _select;

  static void bind(void Function(String id) select) {
    _select = select;
  }

  static void unbind(void Function(String id) select) {
    if (_select == select) _select = null;
  }

  static void select(String id) => _select?.call(id);

  static void publish(String id) {
    if (key.value != id) key.value = id;
  }
}

/// 单列树形侧栏（singleSidebar 布局）与各模块 [AppNavShell] 之间的桥：
/// AppShell 直接渲染的树形侧栏需要知道当前模块选中的二级项，并能切二级项；
/// 这里保存每个 App 的「当前 key」通知器与切换回调（由 AppNavShell 注册）。
class AppNavBridge {
  const AppNavBridge._();

  static final Map<String, ValueNotifier<String>> _keys = {};
  static final Map<String, void Function(String key)> _selects = {};

  static ValueNotifier<String> keyOf(String appId) =>
      _keys.putIfAbsent(appId, () => ValueNotifier<String>(''));

  static void bind(String appId, void Function(String key) select) {
    _selects[appId] = select;
  }

  static void unbind(String appId, void Function(String key) select) {
    if (_selects[appId] == select) _selects.remove(appId);
  }

  static void select(String appId, String key) => _selects[appId]?.call(key);

  // 分组（含动态媒体库、superAdmin/hasJpLibrary 等条件项）也由 AppNavShell 发布，
  // 单列树形侧栏（AppShell 渲染）订阅同一份，避免两处各算一份导致库入口/条件项丢失。
  static final Map<String, ValueNotifier<List<NasNavGroup>>> _groups = {};

  static ValueNotifier<List<NasNavGroup>> groupsOf(String appId) =>
      _groups.putIfAbsent(
        appId,
        () => ValueNotifier<List<NasNavGroup>>(const <NasNavGroup>[]),
      );

  static void publishGroups(String appId, List<NasNavGroup> groups) {
    final notifier = groupsOf(appId);
    if (_sameGroups(notifier.value, groups)) return;
    notifier.value = List<NasNavGroup>.unmodifiable(groups);
  }

  /// 切换账号 / 服务器：清掉旧账号选中的二级项与动态媒体库分组，
  /// 等新外壳重新注册、重新发布会话对应的导航。
  static void resetAll() {
    for (final n in _keys.values) {
      n.value = '';
    }
    _keys.clear();
    _selects.clear();
    for (final n in _groups.values) {
      n.value = const <NasNavGroup>[];
    }
    _groups.clear();
  }

  static bool _sameGroups(List<NasNavGroup> a, List<NasNavGroup> b) {
    if (identical(a, b)) return true;
    if (a.length != b.length) return false;
    for (var i = 0; i < a.length; i++) {
      if (a[i].title != b[i].title) return false;
      final ea = a[i].entries, eb = b[i].entries;
      if (ea.length != eb.length) return false;
      for (var j = 0; j < ea.length; j++) {
        if (ea[j].id != eb[j].id || ea[j].label != eb[j].label) return false;
      }
    }
    return true;
  }
}

/// 选中项的外部控制器：页面内快捷入口（如相册首页的「回忆」卡）要切换侧栏时用它。
///
/// 不传就由 [AppNavShell] 自己管（绝大多数模块不需要外部改选中项）。
class NavSelection extends ChangeNotifier {
  NavSelection(this.key);

  String key;

  void select(String id) {
    if (key == id) return;
    key = id;
    notifyListeners();
  }
}

/// **二级导航外壳**：左侧栏 + 内容区，一份实现，photo / video / music / discover 共用。
///
/// 为什么要有这个：以前四个模块各写一份「折叠状态 + NasSideNav + 标题 + 竖分隔 + 内容」，
/// 于是折叠态溢出、tooltip 文案、持久化 key 的 bug 都在四份复制里各犯一遍、修三处漏一处
/// （同类事故见 `test/nav_shell_test.dart` 的注释）。现在只需要在契约
/// （`contracts/apps.json#nav`）里写菜单，模块只提供「菜单项 id → 内容」。
///
/// 迁移/新增模块的做法：
///   1. 契约写 `nav.sections`，`npm run gen:apps`；
///   2. 这里传 [appId] + [defaultKey] + [content]（内部仍是 `Widget _content(String key)`
///      switch，`npm run app-nav.check` 靠它做「菜单有项、页面没接」的对账）；
///   3. 需要运行时菜单项（如影视的每个片源）时传 [dynamic]，需要条件项时传 [conditions]。
class AppNavShell extends StatefulWidget {
  const AppNavShell({
    super.key,
    required this.appId,
    required this.defaultKey,
    required this.content,
    this.dynamic = const {},
    this.conditions = const {},
    this.titleOf,
    this.selection,
    this.showHome = true,
    this.moreHeader,
    this.onReselect,
  });

  /// 手机端「回工作台」的全局回调：由 [AppShell] 在 initState 注册。
  ///
  /// 为什么不走构造参数：四个模块页在 `AppShell._pageById` 里是 `const` 实例，
  /// 拿不到父级 State；而为了一个回调把四个 shell 的构造全改一遍并不划算。
  /// 桌面端不会用到（桌面没有房子按钮）。
  static VoidCallback? onExitToHome;

  /// 单列树形侧栏（singleSidebar 布局）里点一级 App 时切 App：由 [AppShell] 注册。
  static void Function(String appId)? onOpenApp;

  /// 契约里的 App id，同时用作折叠状态的持久化 key（`ui.nav.collapsed.<appId>`）
  final String appId;

  /// 首次进入时的选中项
  final String defaultKey;

  /// 菜单项 id → 内容。**必须**保留 `Widget _content(` 这个名字，
  /// 否则 `tool/check/app-nav-check.js` 找不到分发方法、报"菜单没接页面"。
  final Widget Function(String key) content;

  /// 动态菜单项的数据（如影视库列表）
  final Map<String, List<NavDynamicEntry>> dynamic;

  /// 条件菜单项需要的条件集合（如 `hasJpLibrary`）
  final Set<String> conditions;

  /// 自定义标题（动态项用，比如影视库名）。不给就按菜单项 id 反查文案。
  final String Function(String key)? titleOf;

  /// 外部选中项控制器（页面内快捷入口要跳菜单时用）
  final NavSelection? selection;

  /// 手机顶栏是否显示「回工作台」的房子。相册独立端没有工作台，传 false。
  final bool showHome;

  /// 「更多」页顶部的自定义入口（如相册独立端的「手机备份」大横条）
  final Widget? moreHeader;

  /// 重复点当前已选中的菜单项（例如再点一次左侧栏的库名）时回调。
  ///
  /// 换选中项时内容本来就会重建，不需要这个回调；只有「同一个 key 再点一次」
  /// 在默认实现里是空操作。影视库用它实现「点库名 = 回到库根」。
  final void Function(String key)? onReselect;

  @override
  State<AppNavShell> createState() => _AppNavShellState();
}

class _AppNavShellState extends State<AppNavShell> {
  /// 内部选中项（没传 [AppNavShell.selection] 时用）
  String _localKey = '';

  /// 手机端当前底部 tab。空 = 该 App 没有配 `nav.mobile`（不显示底部 tab）
  String _mobileTab = '';

  /// 从「更多」里打开的菜单项。非空时 body 显示它，底部仍停在「更多」
  String? _fromMoreKey;

  /// sideFlyout 布局的二级浮层开关（点开面板 / 选完 / 换模块自动收起）
  bool _flyoutOpen = false;

  /// 手机端「多选态」通道：内容页往上声明，底部 tab 让位给工具条
  final NasBulkController _bulk = NasBulkController();

  /// 用户最后一次**通过菜单**选中的项。
  ///
  /// 页面内快捷入口（如首页「那年今日」卡片、`PhotoAiCenterPage` 的跳转）改选中项时
  /// 不动它，外壳就能判断「现在不是菜单页」并在顶栏显示「返回上一层」。
  /// 这是 2026-11-06「三级界面全都加返回按钮」的统一入口，不用每个页面自己注册。
  String? _lastMenuKey;

  String get _key => widget.selection?.key ?? _localKey;

  @override
  void initState() {
    super.initState();
    _localKey = widget.defaultKey;
    _lastMenuKey = widget.defaultKey;
    _mobileTab = _tabOf(widget.defaultKey);
    widget.selection?.addListener(_onSelectionChanged);
    AppNavBridge.bind(widget.appId, _select);
    AppNavBridge.keyOf(widget.appId).addListener(_onBridgeKey);
    _publishBridgeKey();
  }

  /// 树形侧栏（AppShell）改了二级项 → 同步到本模块
  void _onBridgeKey() {
    final v = AppNavBridge.keyOf(widget.appId).value;
    if (v.isNotEmpty && v != _key) _select(v);
  }

  /// 本模块选中项变化 → 写给树形侧栏高亮
  void _publishBridgeKey() {
    final n = AppNavBridge.keyOf(widget.appId);
    if (n.value != _key) n.value = _key;
  }

  @override
  void didUpdateWidget(AppNavShell oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.selection != widget.selection) {
      oldWidget.selection?.removeListener(_onSelectionChanged);
      widget.selection?.addListener(_onSelectionChanged);
    }
  }

  /// 手机端首屏校正只做一次
  bool _mobileInit = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_mobileInit) return;
    _mobileInit = true;
    // 短边判档：手机横屏也要走「手机首屏」校正，不能被宽度判成桌面三栏
    final viewport = MediaQuery.sizeOf(context);
    if (layoutForBox(viewport.width, viewport.height) != LayoutMode.compact) {
      return;
    }
    final tabs = _spec.mobileTabs;
    if (tabs.isEmpty) return;
    // 手机端首屏必须落在某个底部 tab 上。defaultKey（相册是 `home`）不在 tab 列表里时，
    // 会出现「底部高亮照片、内容却是首页」，而首页在手机上根本没有 tab 入口
    // ——2026-11-04 用户要求：相册打开默认在时间轴，移动端不显示首页。
    if (tabs.any((t) => t != kNavMoreTabId && _tabMatches(t, _key))) return;
    final first = tabs.firstWhere((t) => t != kNavMoreTabId, orElse: () => '');
    if (first.isEmpty) return;
    _mobileTab = first;
    _lastMenuKey = first;
    // 这里直接改字段而不 setState：didChangeDependencies 之后紧接着就会 build。
    final selection = widget.selection;
    if (selection != null) {
      selection.key = first;
    } else {
      _localKey = first;
    }
    _publishBridgeKey();
  }

  @override
  void dispose() {
    widget.selection?.removeListener(_onSelectionChanged);
    AppNavBridge.keyOf(widget.appId).removeListener(_onBridgeKey);
    AppNavBridge.unbind(widget.appId, _select);
    _bulk.dispose();
    super.dispose();
  }

  void _onSelectionChanged() {
    // 页面内快捷入口（如相册首页卡片）改了选中项：底部 tab 跟着走，
    // 否则手机端会停在旧 tab 上、内容却换了一页。
    // 从「更多」进入的项不动 tab —— 那是 _selectFromMore 自己管的。
    if (_fromMoreKey != null) {
      setState(() {});
      return;
    }
    final tab = _tabOf(_key);
    setState(() {
      if (tab.isNotEmpty) _mobileTab = tab;
    });
    _publishBridgeKey();
  }

  void _select(String id) {
    final selection = widget.selection;
    final tab = _tabOf(id);
    final again = (selection?.key ?? _localKey) == id;
    // 换模块必须退出多选：否则工具条会挂在新页面上，点下去操作的是旧页面
    _bulk.hide();
    setState(() {
      _lastMenuKey = id;
      if (tab.isNotEmpty) _mobileTab = tab;
      _fromMoreKey = null;
      _flyoutOpen = false;
      if (selection == null) _localKey = id;
    });
    if (selection != null) selection.select(id);
    _publishBridgeKey();
    if (again) widget.onReselect?.call(id);
  }

  /// 从「更多」页进入某一项：内容换、底部仍高亮「更多」
  void _selectFromMore(String id) {
    final selection = widget.selection;
    _bulk.hide();
    setState(() {
      _lastMenuKey = id;
      _fromMoreKey = id;
      _mobileTab = kNavMoreTabId;
      if (selection == null) _localKey = id;
    });
    if (selection != null) selection.select(id);
  }

  /// 顶栏「返回上一层」：回到用户最后一次点菜单选中的那一项。
  /// 页面内下钻（人脸簇 / 文件夹 / 演员详情等）由 [SubPageScope] 自己压栈，
  /// 优先级更高，所以多级下钻会一层一层退。
  void _backToMenu() {
    final target = _lastMenuKey;
    if (target == null || target == _key) return;
    final selection = widget.selection;
    setState(() {
      _fromMoreKey = null;
      if (selection == null) _localKey = target;
    });
    if (selection != null) selection.select(target);
  }

  void _onMobileTabTap(String tabId) {
    if (tabId == kNavMoreTabId) {
      _bulk.hide();
      setState(() {
        _mobileTab = kNavMoreTabId;
        _fromMoreKey = null;
      });
      return;
    }
    _select(tabId);
  }

  AppNavSpec get _spec {
    final spec = kAppNavSpecs[widget.appId];
    assert(spec != null, '${widget.appId} 没有 nav 契约，先在 apps.json 里写 nav');
    return spec!;
  }

  String get _title =>
      widget.titleOf?.call(_key) ??
      navItemLabel(_spec, _key, tr, fallback: tr('app.${widget.appId}'));

  // ── 手机端：底部 tab ────────────────────────────────────────────────

  bool _tabMatches(String tabId, String itemId) {
    if (tabId == itemId) return true;
    if (itemId.startsWith('$tabId:')) return true;
    for (final alias in _spec.mobileTabAliases[tabId] ?? const <String>[]) {
      if (itemId == alias || itemId.startsWith('$alias:')) return true;
    }
    return false;
  }

  /// 某个菜单项归属哪个 tab（动态项 `lib:3` 归到声明了 alias 的 tab）。
  /// 找不到就退回当前 tab（不强行跳，避免页面内跳转把底部栏带跑偏）。
  String _tabOf(String itemId) {
    final tabs = _spec.mobileTabs;
    if (tabs.isEmpty) return '';
    for (final t in tabs) {
      if (t != kNavMoreTabId && _tabMatches(t, itemId)) return t;
    }
    return _mobileTab.isNotEmpty ? _mobileTab : tabs.first;
  }

  String _tabLabel(String id) {
    final override = _spec.mobileTabLabels[id];
    if (override != null) return tr(override);
    final item = _spec.itemById(id);
    if (item?.labelKey != null) return tr(item!.labelKey!);
    return navItemLabel(_spec, id, tr);
  }

  IconData _tabIcon(String id) =>
      AppVisuals.iconFor(_spec.itemById(id)?.icon ?? '');

  List<NasTabItem> get _mobileTabItems => [
    for (final t in _spec.mobileTabs)
      if (t == kNavMoreTabId)
        NasTabItem(
          id: kNavMoreTabId,
          label: tr('nav.more'),
          icon: Icons.more_horiz,
        )
      else
        NasTabItem(id: t, label: _tabLabel(t), icon: _tabIcon(t)),
  ];

  /// 「更多」页：侧栏里没进底部 tab 的那些项，按原分组列出。
  List<NasNavGroup> _moreGroups() {
    final covered = <String>{};
    for (final t in _spec.mobileTabs) {
      if (t == kNavMoreTabId) continue;
      covered.add(t);
      covered.addAll(_spec.mobileTabAliases[t] ?? const <String>[]);
    }
    bool isCovered(String id) =>
        covered.any((c) => id == c || id.startsWith('$c:'));

    final groups = buildNavGroups(
      spec: _spec,
      translate: tr,
      dynamic: widget.dynamic,
      conditions: widget.conditions,
    );
    return [
      for (final g in groups)
        if (g.entries.any((e) => !isCovered(e.id)))
          NasNavGroup(
            title: g.title,
            entries: [
              for (final e in g.entries)
                if (!isCovered(e.id)) e,
            ],
          ),
    ];
  }

  bool get _showingMorePage =>
      _mobileTab == kNavMoreTabId && _fromMoreKey == null;

  Widget _mobileBody() {
    if (_showingMorePage) {
      return NasMorePage(
        title: tr('nav.more'),
        groups: _moreGroups(),
        onSelect: _selectFromMore,
        header: widget.moreHeader,
      );
    }
    return KeyedSubtree(
      key: ValueKey('${widget.appId}:$_key'),
      child: widget.content(_key),
    );
  }

  @override
  Widget build(BuildContext context) {
    // 顶栏返回统一在这里注册：用户从菜单选的项记在 _lastMenuKey，
    // 页面内跳转 / 下钻导致的「当前项 ≠ 菜单项」就自动出现返回按钮。
    // 页面内部再下钻时用 SubPageScope 压第二层，返回会一层层退。
    return ShellBackScope(
      appId: widget.appId,
      child: SubPageScope(
        active: _lastMenuKey != null && _key != _lastMenuKey,
        onBack: _backToMenu,
        child: _buildShell(context),
      ),
    );
  }

  Widget _buildShell(BuildContext context) {
    // 手机端：顶栏（房子）+ 内容 + 底部二级菜单。桌面端不受影响。
    final viewport = MediaQuery.sizeOf(context);
    if (layoutForBox(viewport.width, viewport.height) == LayoutMode.compact) {
      // 桌面右上角由 AppShell 的 NasTopBar 渲染；手机左上角也读同一个 ShellBack，
      // 这样同一套下钻逻辑在两端都有返回入口。
      return ValueListenableBuilder<int>(
        valueListenable: ShellBack.revision,
        builder: (context, _, _) {
          final back =
              ShellBack.handlerFor(widget.appId) ??
              (_fromMoreKey != null
                  ? () => setState(() => _fromMoreKey = null)
                  : null);
          // 多选态由内容页往上声明（NasBulkScope），外壳只负责把底部 tab 换掉
          return AnimatedBuilder(
            animation: _bulk,
            builder: (context, _) {
              final bulk = _bulk.spec;
              return NasBulkScope(
                notifier: _bulk,
                child: NasAppScaffold(
                  title: _showingMorePage ? tr('nav.more') : _title,
                  onHome: widget.showHome ? AppNavShell.onExitToHome : null,
                  showHome: widget.showHome,
                  homeTooltip: tr('nav.home'),
                  onBack: back,
                  items: _mobileTabItems,
                  selectedId: _key,
                  activeTabId: _mobileTab,
                  aliases: _spec.mobileTabAliases,
                  onSelect: _onMobileTabTap,
                  bulkBar: bulk == null ? null : NasBulkBar(spec: bulk),
                  body: _mobileBody(),
                ),
              );
            },
          );
        },
      );
    }

    // 桌面端：按「布局」（theme.layout）切换二级导航机箱；内容页组件全部共用。
    //   sideDouble    左侧 112px 紧凑二级栏（默认）
    //   topBar        内容区顶部横向胶囊条（配合 AppShell 顶部一体栏）
    //   sideFlyout    左上角一个「菜单」按钮，点开以浮层列出二级项，不常驻占宽
    //   singleSidebar 208px 单列树形侧栏（一级 App + 二级项在同一列）
    //   dock          内容区顶部居中横向胶囊条（配合底部悬浮 Dock）
    final contentTree = KeyedSubtree(
      key: ValueKey('${widget.appId}:$_key'),
      child: widget.content(_key),
    );
    return ValueListenableBuilder<String>(
      valueListenable: AppSettings.instance.layoutId,
      builder: (context, layoutId, _) {
        final kind = NasLayoutRegistry.kindOf(layoutId);
        final groups = buildNavGroups(
          spec: _spec,
          translate: tr,
          dynamic: widget.dynamic,
          conditions: widget.conditions,
        );
        // 单列树形侧栏由 AppShell 渲染：把这里算好的真实分组（动态库 + 条件项）同步过去。
        // 用 postFrame 发布，避免在 build 期间触发 AppShell 的 ValueListenableBuilder 重建。
        if (mounted) {
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (mounted) AppNavBridge.publishGroups(widget.appId, groups);
          });
        }
        switch (kind) {
          case NasLayoutKind.sideDouble:
            return ValueListenableBuilder<bool>(
              valueListenable: AppSettings.instance.firstLevelNames,
              builder: (context, showNames, _) => Scaffold(
                backgroundColor: Colors.transparent,
                body: Row(
                  children: [
                    NasSubNav(
                      groups: groups,
                      selectedId: _key,
                      onSelect: _select,
                      width: 112,
                      title: showNames ? _title : null,
                      // 测试用：一级栏与二级栏的菜单项 id 会重名（`home`），key 前加 app 区分
                      debugLabel: widget.appId,
                    ),
                    Expanded(child: contentTree),
                  ],
                ),
              ),
            );
          case NasLayoutKind.topBar:
            // 顶部一体栏：二级胶囊条紧贴在一级菜单通栏下面（AppShell 已隐藏模块大标题卡）
            return Scaffold(
              backgroundColor: Colors.transparent,
              body: Column(
                children: [
                  NasSubTabs(
                    groups: groups,
                    selectedId: _key,
                    onSelect: _select,
                    debugLabel: widget.appId,
                  ),
                  Expanded(child: contentTree),
                ],
              ),
            );
          case NasLayoutKind.dock:
            // 底部悬浮 Dock：二级胶囊也浮到底部，挂在 AppShell 一级 Dock 上方
            return Scaffold(
              backgroundColor: Colors.transparent,
              body: Column(
                children: [
                  Expanded(child: contentTree),
                  Padding(
                    padding: const EdgeInsets.only(top: 6, bottom: 2),
                    child: NasPanel(
                      radius: 22,
                      padding: const EdgeInsets.symmetric(
                        horizontal: 4,
                        vertical: 1,
                      ),
                      child: NasSubTabs(
                        groups: groups,
                        selectedId: _key,
                        onSelect: _select,
                        debugLabel: widget.appId,
                        centered: true,
                        height: 36,
                      ),
                    ),
                  ),
                ],
              ),
            );
          case NasLayoutKind.sideFlyout:
            return Scaffold(
              backgroundColor: Colors.transparent,
              body: Column(
                children: [
                  SizedBox(
                    height: 38,
                    child: Align(
                      alignment: Alignment.centerLeft,
                      child: Padding(
                        padding: const EdgeInsets.symmetric(horizontal: 4),
                        child: Material(
                          color: context.nasStyle.navIndicator,
                          borderRadius: BorderRadius.circular(999),
                          clipBehavior: Clip.antiAlias,
                          child: InkWell(
                            onTap: () =>
                                setState(() => _flyoutOpen = !_flyoutOpen),
                            child: Padding(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 12,
                                vertical: 6,
                              ),
                              child: Row(
                                mainAxisSize: MainAxisSize.min,
                                children: [
                                  Icon(
                                    _flyoutOpen ? Icons.close : Icons.menu,
                                    size: 16,
                                    color: Theme.of(context)
                                        .colorScheme
                                        .primary,
                                  ),
                                  const SizedBox(width: 6),
                                  Text(
                                    _title,
                                    style: TextStyle(
                                      fontSize: 13,
                                      fontWeight: FontWeight.w600,
                                      color: Theme.of(context)
                                          .colorScheme
                                          .primary,
                                    ),
                                  ),
                                ],
                              ),
                            ),
                          ),
                        ),
                      ),
                    ),
                  ),
                  Expanded(
                    child: Stack(
                      children: [
                        Positioned.fill(child: contentTree),
                        if (_flyoutOpen)
                          Positioned(
                            left: 4,
                            top: 0,
                            child: FlyoutPanel(
                              groups: groups,
                              selectedId: _key,
                              debugLabel: widget.appId,
                              onSelect: (id) {
                                setState(() => _flyoutOpen = false);
                                _select(id);
                              },
                            ),
                          ),
                      ],
                    ),
                  ),
                ],
              ),
            );
          case NasLayoutKind.singleSidebar:
            // 单列树形侧栏由 AppShell 直接渲染（一级 + 二级同列，覆盖工作台等非 AppNavShell 页面）；
            // 这里只负责内容区。
            return Scaffold(
              backgroundColor: Colors.transparent,
              body: contentTree,
            );
        }
      },
    );
  }
}

/// sideFlyout 布局的二级浮层：分组 + 二级项列表，点一项自动收起。
class FlyoutPanel extends StatelessWidget {
  const FlyoutPanel({
    super.key,
    required this.groups,
    required this.selectedId,
    required this.debugLabel,
    required this.onSelect,
  });

  final List<NasNavGroup> groups;
  final String selectedId;
  final String debugLabel;
  final ValueChanged<String> onSelect;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final indicator = context.nasStyle.navIndicator;
    return NasPanel(
      radius: 16,
      padding: const EdgeInsets.all(8),
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 190, maxHeight: 440),
        child: SingleChildScrollView(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              for (var gi = 0; gi < groups.length; gi++) ...[
                if (gi > 0 &&
                    (groups[gi].title.isNotEmpty ||
                        groups[gi - 1].title.isNotEmpty))
                  Padding(
                    padding: const EdgeInsets.fromLTRB(8, 4, 8, 2),
                    child: Container(
                      height: 1,
                      color: scheme.onSurface.withValues(alpha: 0.08),
                    ),
                  ),
                if (groups[gi].title.isNotEmpty)
                  Padding(
                    padding: const EdgeInsets.fromLTRB(8, 8, 8, 4),
                    child: Text(
                      groups[gi].title,
                      style: TextStyle(
                        fontSize: 11,
                        letterSpacing: 0.6,
                        fontWeight: FontWeight.w600,
                        color: scheme.onSurfaceVariant,
                      ),
                    ),
                  ),
                for (final e in groups[gi].entries)
                  Padding(
                    padding: const EdgeInsets.symmetric(vertical: 1),
                    child: Material(
                      color: e.id == selectedId
                          ? indicator
                          : Colors.transparent,
                      borderRadius: BorderRadius.circular(10),
                      clipBehavior: Clip.antiAlias,
                      child: InkWell(
                        key: NasSideNav.keyOf(debugLabel, e.id),
                        onTap: () => onSelect(e.id),
                        child: SizedBox(
                          height: 32,
                          child: Padding(
                            padding: const EdgeInsets.symmetric(horizontal: 8),
                            child: Row(
                              children: [
                                Icon(
                                  e.icon,
                                  size: 15,
                                  color: e.id == selectedId
                                      ? scheme.primary
                                      : scheme.onSurface.withValues(
                                          alpha: 0.72,
                                        ),
                                ),
                                const SizedBox(width: 7),
                                Expanded(
                                  child: Text(
                                    e.label,
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: TextStyle(
                                      fontSize: 13,
                                      fontWeight: e.id == selectedId
                                          ? FontWeight.w600
                                          : FontWeight.w500,
                                      color: e.id == selectedId
                                          ? scheme.primary
                                          : scheme.onSurface.withValues(
                                              alpha: 0.78,
                                            ),
                                    ),
                                  ),
                                ),
                              ],
                            ),
                          ),
                        ),
                      ),
                    ),
                  ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

/// singleSidebar 布局的 208px 单列树形侧栏：一级 App 分组列出，
/// 当前 App 展开显示它的二级项（与二级选择同一套 key / 回调）。
class TreeSidebar extends StatefulWidget {
  const TreeSidebar({
    super.key,
    required this.appId,
    required this.groups,
    required this.selectedId,
    required this.onSelectSecondary,
    this.showAppNames = true,
  });

  final String appId;
  final List<NasNavGroup> groups;
  final String selectedId;
  final ValueChanged<String> onSelectSecondary;

  /// 是否显示一级（App）名字；关掉后一级行只留图标
  final bool showAppNames;

  @override
  State<TreeSidebar> createState() => _TreeSidebarState();
}

class _TreeSidebarState extends State<TreeSidebar> {
  final ScrollController _controller = ScrollController();
  final Map<String, GlobalKey> _appKeys = {};

  GlobalKey _keyFor(String appId) => _appKeys.putIfAbsent(appId, GlobalKey.new);

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) => _revealCurrent());
  }

  @override
  void didUpdateWidget(covariant TreeSidebar oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.appId != widget.appId ||
        oldWidget.selectedId != widget.selectedId) {
      WidgetsBinding.instance.addPostFrameCallback((_) => _revealCurrent());
    }
  }

  /// 切 App / 切二级项后把当前行滚进视口：展开长菜单（如影视 9 项）后
  /// 底部应用会被挤出折叠区，用户必须摸黑滚动才能看到（2026-12-18 实测）。
  void _revealCurrent() {
    if (!mounted) return;
    final appCtx = _appKeys[widget.appId]?.currentContext;
    if (appCtx == null) return;
    Scrollable.ensureVisible(
      appCtx,
      alignment: 0.12,
      duration: const Duration(milliseconds: 160),
      curve: Curves.easeOut,
    );
  }

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final appId = widget.appId;
    final groups = widget.groups;
    final selectedId = widget.selectedId;
    final onSelectSecondary = widget.onSelectSecondary;
    final scheme = Theme.of(context).colorScheme;
    final apps = visibleAppsForCurrentUser(
      AppRegistry.apps.where((a) => a.available),
    );
    // 宽度按二级菜单 4 个汉字来定（126）：再省一截横向空间给内容区，超长标签省略号收尾
    return SizedBox(
      width: 126,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(8, 8, 4, 6),
            child: Row(
              children: [
                Image.asset(
                  'assets/branding/app_icon.png',
                  width: 22,
                  height: 22,
                  cacheWidth: 66,
                  filterQuality: FilterQuality.medium,
                ),
                const SizedBox(width: 6),
                Flexible(
                  child: Text(
                    'ColaNasOs',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: 13,
                      fontWeight: FontWeight.w700,
                      color: scheme.onSurface,
                    ),
                  ),
                ),
              ],
            ),
          ),
          Expanded(
            child: Scrollbar(
              controller: _controller,
              thumbVisibility: false,
              thickness: 3,
              radius: const Radius.circular(2),
              child: ListView(
                controller: _controller,
                padding: const EdgeInsets.only(bottom: 8),
                children: [
                  for (final group in AppGroup.values) ...[
                    Builder(
                      builder: (context) {
                        final inGroup = <AppDescriptor>[
                          for (final a in apps)
                            if (AppVisuals.groupOf(a.id) == group) a,
                        ];
                        if (inGroup.isEmpty) return const SizedBox.shrink();
                        return Padding(
                          padding: const EdgeInsets.fromLTRB(10, 10, 4, 4),
                          child: Text(
                            tr(group.i18nKey),
                            style: TextStyle(
                              fontSize: 12,
                              letterSpacing: 0.4,
                              fontWeight: FontWeight.w600,
                              color: scheme.onSurfaceVariant,
                            ),
                          ),
                        );
                      },
                    ),
                    for (final a in apps)
                      if (AppVisuals.groupOf(a.id) == group) ...[
                        KeyedSubtree(
                          key: _keyFor(a.id),
                          child: Padding(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 4,
                              vertical: 1,
                            ),
                            child: Material(
                              color: a.id == appId
                                  ? context.nasStyle.navIndicator
                                  : Colors.transparent,
                              borderRadius: BorderRadius.circular(10),
                              clipBehavior: Clip.antiAlias,
                              child: InkWell(
                                key: NasSideNav.keyOf('app', a.id),
                                onTap: () => AppNavShell.onOpenApp?.call(a.id),
                                child: SizedBox(
                                  height: 34,
                                  child: Padding(
                                    padding: const EdgeInsets.symmetric(
                                      horizontal: 8,
                                    ),
                                    child: Row(
                                      mainAxisAlignment: widget.showAppNames
                                          ? MainAxisAlignment.start
                                          : MainAxisAlignment.center,
                                      children: [
                                        Icon(
                                          AppVisuals.iconFor(a.icon),
                                          size: 17,
                                          color: a.id == appId
                                              ? scheme.primary
                                              : scheme.onSurface.withValues(
                                                  alpha: 0.78,
                                                ),
                                        ),
                                        if (widget.showAppNames) ...[
                                          const SizedBox(width: 6),
                                          Expanded(
                                            child: Text(
                                              tr(a.nameKey),
                                              maxLines: 1,
                                              overflow: TextOverflow.ellipsis,
                                              style: TextStyle(
                                                // 一级字号比二级（14）更大且加粗，层级一眼可分
                                                fontSize: 15,
                                                fontWeight: a.id == appId
                                                    ? FontWeight.w800
                                                    : FontWeight.w700,
                                                color: a.id == appId
                                                    ? scheme.onSurface
                                                    : scheme.onSurface
                                                        .withValues(
                                                          alpha: 0.85,
                                                        ),
                                              ),
                                            ),
                                          ),
                                        ],
                                      ],
                                    ),
                                  ),
                                ),
                              ),
                            ),
                          ),
                        ),
                        if (a.id == appId)
                          // 二级菜单按分组渲染：分组标题 + 分隔线，条目多的 App（如相册）不再糊成一列
                          for (var gi = 0; gi < groups.length; gi++) ...[
                            if (gi > 0 &&
                                (groups[gi].title.isNotEmpty ||
                                    groups[gi - 1].title.isNotEmpty))
                              Padding(
                                padding: const EdgeInsets.fromLTRB(8, 6, 6, 2),
                                child: Container(
                                  height: 1,
                                  color: scheme.onSurface.withValues(
                                    alpha: 0.08,
                                  ),
                                ),
                              ),
                            if (groups[gi].title.isNotEmpty)
                              Padding(
                                padding: const EdgeInsets.fromLTRB(20, 7, 6, 3),
                                child: Text(
                                  groups[gi].title,
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  style: TextStyle(
                                    fontSize: 11,
                                    letterSpacing: 0.4,
                                    fontWeight: FontWeight.w600,
                                    color: scheme.onSurfaceVariant,
                                  ),
                                ),
                              ),
                            for (final e in groups[gi].entries)
                              Padding(
                                padding: const EdgeInsets.only(
                                  left: 8,
                                  right: 2,
                                  top: 1,
                                  bottom: 1,
                                ),
                                child: Material(
                                  color: e.id == selectedId
                                      ? context.nasStyle.navIndicator
                                      : Colors.transparent,
                                  borderRadius: BorderRadius.circular(9),
                                  clipBehavior: Clip.antiAlias,
                                  child: InkWell(
                                    key: NasSideNav.keyOf(appId, e.id),
                                    onTap: () => onSelectSecondary(e.id),
                                    child: SizedBox(
                                      height: 32,
                                      child: Padding(
                                        padding: const EdgeInsets.symmetric(
                                          horizontal: 8,
                                        ),
                                        child: Row(
                                          children: [
                                            Icon(
                                              e.icon,
                                              size: 15,
                                              color: e.id == selectedId
                                                  ? scheme.primary
                                                  : scheme.onSurface.withValues(
                                                      alpha: 0.66,
                                                    ),
                                            ),
                                            const SizedBox(width: 6),
                                            Expanded(
                                              child: Text(
                                                e.label,
                                                maxLines: 1,
                                                overflow: TextOverflow.ellipsis,
                                                style: TextStyle(
                                                  fontSize: 14,
                                                  fontWeight: e.id == selectedId
                                                      ? FontWeight.w600
                                                      : FontWeight.w500,
                                                  color: e.id == selectedId
                                                      ? scheme.primary
                                                      : scheme.onSurface
                                                            .withValues(
                                                              alpha: 0.76,
                                                            ),
                                                ),
                                              ),
                                            ),
                                          ],
                                        ),
                                      ),
                                    ),
                                  ),
                                ),
                              ),
                          ],
                      ],
                  ],
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }
}
