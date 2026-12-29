import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../../core/session.dart';
import '../tv_focus.dart';
import 'tv_photo_feed.dart';
import 'tv_photo_grid.dart';
import 'tv_photo_timeline_rail.dart';
import 'tv_photo_viewer_page.dart';

/// 时间轴页：左侧连续照片流（6 列按天分组），右侧单列「年月」索引栏。
///
/// 设计稿 §5.4（v5）：
/// - 索引栏 = 一条连续的 `YYYY年M月` 列表，当前视图年月带圆点高亮；
/// - 网格最右列按 → 进栏（落在当前年月），`↑↓` 选月（**按住线性加速**），
///   `OK` 跳到该月最新一张（只挪位置，不是筛选），`←` / 返回 回网格；
/// - 跳转 = `photoSearch(from,to)` 锚定窗口；向下 `photoTimeline(cursor)`，
///   向上 `photoTimeline(order:'asc', cursor)` 重排后 prepend；同秒按 id 去重。
class TvPhotoTimelinePage extends StatefulWidget {
  const TvPhotoTimelinePage({
    super.key,
    required this.onOpenViewer,
    this.summary,
  });

  /// 首页已缓存的 summary（年份集合与统计串用；null 时自己兜底拉 year-covers）。
  final PhotoHomeSummary? summary;

  final void Function(TvViewerSource source, int index) onOpenViewer;

  @override
  State<TvPhotoTimelinePage> createState() => TvPhotoTimelinePageState();
}

class TvPhotoTimelinePageState extends State<TvPhotoTimelinePage> {
  static const int _columns = 6;

  ApiClient get _client => ApiSession.instance.client;

  late final TvTimelineFeed _feed;
  late final TvPhotoRailController _rail;
  late final TvHoldRepeater _repeater;
  final ScrollController _gridScroll = ScrollController();
  final Map<String, FocusNode> _tileNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _railNodes = <String, FocusNode>{};
  final FocusNode _pageFocus = FocusNode(
    debugLabel: 'tv-photo-timeline',
    canRequestFocus: false,
    skipTraversal: true,
  );
  final FocusNode _retryNode = FocusNode(debugLabel: 'tv-photo-load-retry');

  bool _initialLoading = true;
  bool _initialFailed = false;
  bool _olderFailed = false;
  bool _jumping = false;
  String? _jumpLabel;
  int _jumpSeq = 0;

  bool _focusInRail = false;
  String? _railFocusedKey;
  String? _focusedTileId;
  String? _gridFocusBeforeRail;
  int _currentYear = 0;
  int _currentMonth = 0;
  List<int> _years = const <int>[];

  @override
  void initState() {
    super.initState();
    _feed = TvTimelineFeed(
      timeline: ({cursor, order, limit}) => _client.photoTimeline(
        cursor: cursor,
        order: order,
        limit: limit,
      ),
      range: ({from, to, limit}) =>
          _client.photoSearch(from: from, to: to, limit: limit),
    );
    _rail = TvPhotoRailController(client: _client);
    _repeater = TvHoldRepeater(onStep: _railStep);
    _bootstrap();
  }

  @override
  void dispose() {
    _repeater.dispose();
    _rail.dispose();
    _gridScroll.dispose();
    for (final node in _tileNodes.values) {
      node.dispose();
    }
    for (final node in _railNodes.values) {
      node.dispose();
    }
    _pageFocus.dispose();
    _retryNode.dispose();
    super.dispose();
  }

  Future<List<int>> _loadYears() async {
    final summary = widget.summary;
    if (summary != null) {
      final years = <int>[];
      for (final row in summary.heat.byYear) {
        final year = (row['year'] as num?)?.toInt() ?? 0;
        final count = (row['count'] as num?)?.toInt() ?? 0;
        if (year > 0 && count > 0) years.add(year);
      }
      if (years.isNotEmpty) {
        years.sort((a, b) => b.compareTo(a));
        return years;
      }
    }
    try {
      final res = await _client.photoYearCovers();
      final years = <int>[];
      for (final y in res.years) {
        if (y.year > 0 && y.count > 0) years.add(y.year);
      }
      years.sort((a, b) => b.compareTo(a));
      return years;
    } catch (_) {
      return const <int>[];
    }
  }

  Future<void> _bootstrap() async {
    setState(() {
      _initialLoading = true;
      _initialFailed = false;
    });
    try {
      final yearsFuture = _loadYears();
      await _feed.loadInitial();
      final years = await yearsFuture;
      if (!mounted) return;
      _years = years;
      _rail.setYears(years);
      _updateCurrentFromItem(_feed.items.isNotEmpty ? _feed.items.first : null);
      setState(() {
        _initialLoading = false;
        _initialFailed = false;
      });
      if (_currentYear > 0) {
        unawaited(_rail.anchor(year: _currentYear, month: _currentMonth));
      }
      if (_feed.items.isNotEmpty) {
        final firstId = _feed.items.first.id;
        _focusedTileId ??= firstId;
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (!mounted) return;
          final node = _tileNodes.putIfAbsent(
            firstId,
            () => FocusNode(debugLabel: 'tv-photo-$firstId'),
          );
          if (_attached(node)) node.requestFocus();
        });
      }
    } catch (_) {
      if (!mounted) return;
      setState(() {
        _initialLoading = false;
        _initialFailed = true;
      });
    }
  }

  (int, int) _yearMonthOf(int takenAt) {
    if (takenAt <= 0) return (0, 0);
    final d = DateTime.fromMillisecondsSinceEpoch(takenAt * 1000);
    return (d.year, d.month);
  }

  void _updateCurrentFromItem(PhotoItem? item) {
    final (year, month) = item == null ? (0, 0) : _yearMonthOf(item.takenAt);
    _currentYear = year;
    _currentMonth = month;
  }

  void _onGridFocused(PhotoItem item, int index) {
    _focusInRail = false;
    _railFocusedKey = null;
    _focusedTileId = item.id;
    final (year, month) = _yearMonthOf(item.takenAt);
    if (year != _currentYear || month != _currentMonth) {
      if (mounted) {
        setState(() {
          _currentYear = year;
          _currentMonth = month;
        });
      }
      _maybeAnchorRail(year, month);
    }
  }

  void _maybeAnchorRail(int year, int month) {
    if (year <= 0 || _years.isEmpty) return;
    final key = '$year-$month';
    if (_rail.entries.any((e) => e.key == key)) return;
    final hasYearEntries = _rail.entries.any((e) => e.year == year);
    if (hasYearEntries) return;
    if (_rail.loading) return;
    unawaited(_rail.anchor(year: year, month: month));
  }

  /// 在照片瓦片之间按几何方向找下一张（只扫瓦片，**绝不扫右侧索引栏**）。
  ///
  /// 为什么自己不交给外壳的 `_moveContentRow` / `_moveContentColumn`：外壳扫全部
  /// `traversalDescendants`，右侧 32px 高的索引栏条目几何上也在「下一行 / 右侧」，
  /// 会被当成候选导致焦点斜跳进索引栏 —— 进栏必须只由最右列按 → 触发。
  /// FocusNode 还挂在活动 Element 上才可安全取 rect / requestFocus。
  ///
  /// 切月替换 `_feed.items` 或 ListView 回收旧行后，`_tileNodes` 里会残留
  /// 已 defunct 的节点：`node.context` 此时不为 null，但取 `node.rect` 会抛
  /// 「Cannot get renderObject of inactive element」，打断 `_onKey` 导致方向键失效。
  static bool _attached(FocusNode? node) {
    final ctx = node?.context;
    return ctx != null && ctx.mounted;
  }

  FocusNode? _findTileInDirection({required int dx, required int dy}) {
    final current = FocusManager.instance.primaryFocus;
    if (!_attached(current)) return null;
    final cur = current!.rect;
    if (cur.isEmpty || cur.width <= 0 || cur.height <= 0) return null;
    FocusNode? best;
    var bestPrimary = double.infinity;
    var bestSecondary = double.infinity;
    for (final node in _tileNodes.values) {
      if (node == current || !node.canRequestFocus || !_attached(node)) {
        continue;
      }
      final r = node.rect;
      if (r.isEmpty || r.width <= 0 || r.height <= 0) continue;
      if (dx != 0) {
        final overlap =
            (r.bottom < cur.bottom ? r.bottom : cur.bottom) -
            (r.top > cur.top ? r.top : cur.top);
        final minH = r.height < cur.height ? r.height : cur.height;
        if (overlap < minH * 0.5) continue;
        final d = dx < 0
            ? cur.center.dx - r.center.dx
            : r.center.dx - cur.center.dx;
        if (d < cur.width * 0.4) continue;
        final other = (r.center.dy - cur.center.dy).abs();
        if (d < bestPrimary - 1 ||
            (d <= bestPrimary + 1 && other < bestSecondary)) {
          best = node;
          bestPrimary = d;
          bestSecondary = other;
        }
      } else {
        final d = dy < 0
            ? cur.center.dy - r.center.dy
            : r.center.dy - cur.center.dy;
        if (d < cur.height * 0.4) continue;
        final other = (r.center.dx - cur.center.dx).abs();
        if (d < bestPrimary - 1 ||
            (d <= bestPrimary + 1 && other < bestSecondary)) {
          best = node;
          bestPrimary = d;
          bestSecondary = other;
        }
      }
    }
    return best;
  }

  // ---------------------------------------------------------------------------
  // 键位：时间轴页自己拦截（比外壳的 Focus 更靠近焦点，先拿到事件）
  // ---------------------------------------------------------------------------

  static bool _match(KeyEvent event, List<LogicalKeyboardKey> logical,
      List<PhysicalKeyboardKey> physical) {
    return logical.contains(event.logicalKey) ||
        physical.contains(event.physicalKey);
  }

  /// 只认方向键；OK / 返回 交回外壳处理。
  int _arrowOf(KeyEvent event) {
    const arrows = <List<Object>>[
      [LogicalKeyboardKey.arrowLeft, PhysicalKeyboardKey.arrowLeft],
      [LogicalKeyboardKey.arrowRight, PhysicalKeyboardKey.arrowRight],
      [LogicalKeyboardKey.arrowUp, PhysicalKeyboardKey.arrowUp],
      [LogicalKeyboardKey.arrowDown, PhysicalKeyboardKey.arrowDown],
    ];
    for (var i = 0; i < arrows.length; i += 1) {
      final pair = arrows[i];
      if (_match(
        event,
        [pair[0] as LogicalKeyboardKey],
        [pair[1] as PhysicalKeyboardKey],
      )) {
        return i; // 0 左 1 右 2 上 3 下
      }
    }
    return -1;
  }

  KeyEventResult _onKey(FocusNode node, KeyEvent event) {
    final arrow = _arrowOf(event);
    if (event is KeyUpEvent) {
      if (_repeater.active) {
        _repeater.stop();
        return _focusInRail ? KeyEventResult.handled : KeyEventResult.ignored;
      }
      return KeyEventResult.ignored;
    }
    if (arrow < 0) return KeyEventResult.ignored;
    final isDown = event is KeyDownEvent;
    final isRepeat = event is KeyRepeatEvent;

    if (_focusInRail) {
      if (arrow == 2 || arrow == 3) {
        // 忽略系统重复事件，自己用 TvHoldRepeater 按线性曲线推进。
        if (isRepeat) return KeyEventResult.handled;
        if (isDown) {
          final dir = arrow == 2 ? -1 : 1;
          _railStep(dir);
          _repeater.start(dir);
        }
        return KeyEventResult.handled;
      }
      if (arrow == 0) {
        if (isDown && !_jumping) _exitRail();
        return KeyEventResult.handled;
      }
      // → 在栏内不动
      return KeyEventResult.handled;
    }

    // 网格内（含底部重试行）：四个方向由本页在瓦片之间自己找下一张并消费事件，
    // 外壳的几何行/列移动不会把焦点扫进右侧索引栏。
    if (arrow == 0 || arrow == 1) {
      final target = _findTileInDirection(dx: arrow == 0 ? -1 : 1, dy: 0);
      if (target != null) {
        target.requestFocus();
        return KeyEventResult.handled;
      }
      if (arrow == 1) {
        // 同一行右边已经没有照片（含某天最后一行不满 6 列）→ 进索引栏。
        final focused = FocusManager.instance.primaryFocus;
        final id = _focusedTileId;
        if (focused != null && id != null && _tileNodes[id] == focused) {
          _enterRail();
        }
      }
      return KeyEventResult.handled;
    }
    if (arrow == 2) {
      final target = _findTileInDirection(dx: 0, dy: -1);
      if (target != null) {
        target.requestFocus();
        return KeyEventResult.handled;
      }
      // 网格第一行再按 ↑：若上面还有更新的照片（跳转过来的窗口），先补一页。
      final id = _focusedTileId;
      final index = id == null ? -1 : _feed.items.indexWhere((e) => e.id == id);
      if (index >= 0 && index < _columns && _feed.hasNewer) {
        unawaited(_loadNewer());
      }
      return KeyEventResult.handled;
    }
    // 下：瓦片 → 瓦片；↓ 到底且尾部是「加载失败，按 OK 重试」时落到重试行。
    final down = _findTileInDirection(dx: 0, dy: 1);
    if (down != null) {
      down.requestFocus();
    } else if (_olderFailed && _attached(_retryNode)) {
      _retryNode.requestFocus();
    }
    return KeyEventResult.handled;
  }

  // ---------------------------------------------------------------------------
  // 右侧索引栏：进出、选月、线性加速
  // ---------------------------------------------------------------------------

  Future<void> _enterRail() async {
    if (_years.isEmpty) return;
    var (year, month) = _currentYear > 0
        ? (_currentYear, _currentMonth)
        : (0, 0);
    if (year <= 0 && _feed.items.isNotEmpty) {
      (year, month) = _yearMonthOf(_feed.items.first.takenAt);
    }
    if (year <= 0) {
      // 未知日期：落到列表第一条
      if (_rail.entries.isEmpty) await _rail.anchor(year: _years.first);
      if (!mounted || _rail.entries.isEmpty) return;
    } else {
      final key = '$year-$month';
      if (!_rail.entries.any((e) => e.key == key) &&
          !_rail.entries.any((e) => e.year == year)) {
        await _rail.anchor(year: year, month: month);
      }
      if (!mounted) return;
    }
    final entries = _rail.entries;
    if (entries.isEmpty) return;
    final targetKey = year > 0 ? '$year-$month' : entries.first.key;
    final entry = entries.firstWhere(
      (e) => e.key == targetKey,
      orElse: () => entries.first,
    );
    _gridFocusBeforeRail =
        _focusedTileId ?? (_feed.items.isNotEmpty ? _feed.items.first.id : null);
    _focusInRail = true;
    _railFocusedKey = entry.key;
    setState(() {});
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      _railNodes[entry.key]?.requestFocus();
    });
  }

  void _onRailFocused(TvRailMonthEntry entry) {
    if (!mounted) return;
    if (!_focusInRail || _railFocusedKey != entry.key) {
      setState(() {
        _focusInRail = true;
        _railFocusedKey = entry.key;
      });
    }
  }

  void _exitRail() {
    // 跳月请求还没回来时不让焦点离开索引栏，避免网格替换时焦点丢失。
    if (_jumping) return;
    _repeater.stop();
    final id =
        _gridFocusBeforeRail ??
        _focusedTileId ??
        (_feed.items.isNotEmpty ? _feed.items.first.id : null);
    if (!mounted) return;
    setState(() {
      _focusInRail = false;
      _railFocusedKey = null;
    });
    if (id == null) return;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      final node = _tileNodes[id];
      if (node != null && _attached(node)) {
        node.requestFocus();
      }
    });
  }

  /// 切月后清掉已不在当前窗口里的旧 `_tileNodes`，避免跨月累积陈旧焦点节点。
  void _pruneStaleTileNodes() {
    if (!mounted) return;
    final live = _feed.items.map((e) => e.id).toSet();
    final stale = <String>[
      for (final id in _tileNodes.keys)
        if (!live.contains(id)) id,
    ];
    for (final id in stale) {
      final node = _tileNodes.remove(id);
      if (node != null && !_attached(node)) node.dispose();
    }
  }

  /// 外壳 Back 先问这里：焦点在索引栏内 → 先退回网格（不离开时间轴）。
  bool exitRailIfFocused() {
    if (!_focusInRail) return false;
    _exitRail();
    return true;
  }

  void _railStep(int dir) {
    final entries = _rail.entries;
    if (entries.isEmpty) return;
    final currentKey = _railFocusedKey;
    var index = currentKey == null
        ? -1
        : entries.indexWhere((e) => e.key == currentKey);
    if (index < 0) {
      index = 0;
    } else {
      index += dir;
    }
    if (index < 0) {
      if (_rail.hasNewerYears && !_rail.loadingNewer) {
        unawaited(_rail.ensureNewer());
      }
      return;
    }
    if (index >= entries.length) {
      if (_rail.hasOlderYears && !_rail.loadingOlder) {
        unawaited(_rail.ensureOlder());
      }
      return;
    }
    final target = entries[index];
    _railFocusedKey = target.key;
    _railNodes[target.key]?.requestFocus();
    // 连发时提前预取（≤6 条），单步时 ≤3 条。
    final remain = entries.length - 1 - index;
    final threshold = _repeater.active ? 6 : 3;
    if (_rail.hasOlderYears && remain <= threshold && !_rail.loadingOlder) {
      unawaited(_rail.ensureOlder());
    }
  }

  Future<void> _jumpToEntry(TvRailMonthEntry entry) async {
    _repeater.stop();
    final seq = ++_jumpSeq;
    final range = tvMonthRangeSec(entry.year, entry.month);
    setState(() {
      _jumping = true;
      _jumpLabel = tr('tv.photo.timeline.jumping', {
        'year': entry.year,
        'month': entry.month,
      });
      // 焦点留在右侧索引栏的选中月份上：可以继续 ↑↓ 换月、OK 直接跳，
      // 不把焦点甩到网格第一张照片（2026-12-29 用户反馈）。
      _focusInRail = true;
      _railFocusedKey = entry.key;
      _currentYear = entry.year;
      _currentMonth = entry.month;
    });
    try {
      await _feed.jumpTo(from: range.from, to: range.to);
    } catch (_) {
      if (mounted && seq == _jumpSeq) {
        setState(() {
          _jumping = false;
          _jumpLabel = null;
        });
      }
      return;
    }
    if (!mounted || seq != _jumpSeq) return;
    final first = _feed.items.isNotEmpty ? _feed.items.first : null;
    // 网格当前窗口已换成新月份：退出索引栏时落到该月第一张（不能留旧月份节点）。
    _focusedTileId = first?.id;
    _gridFocusBeforeRail = null;
    _olderFailed = false;
    setState(() {
      _jumping = false;
      _jumpLabel = null;
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || seq != _jumpSeq) return;
      if (_gridScroll.hasClients) _gridScroll.jumpTo(0);
      _pruneStaleTileNodes();
      // 焦点继续留在索引栏（用户此时可能已移到下一个月，不抢焦点）。
      if (!_focusInRail) return;
      final focused = FocusManager.instance.primaryFocus;
      if (focused != null && _railNodes.containsValue(focused)) return;
      final key = _railFocusedKey;
      if (key == null) return;
      final node = _railNodes[key];
      if (node != null && _attached(node)) node.requestFocus();
    });
  }

  // ---------------------------------------------------------------------------
  // 双向续翻
  // ---------------------------------------------------------------------------

  Future<void> _loadOlder() async {
    if (_feed.loadingOlder || !_feed.hasOlder) return;
    final future = _feed.loadOlder();
    if (mounted) setState(() => _olderFailed = false);
    try {
      await future;
      if (!mounted) return;
      setState(() {});
    } catch (_) {
      if (mounted) setState(() => _olderFailed = true);
    }
  }

  Future<void> _loadNewer() async {
    if (_feed.loadingNewer || !_feed.hasNewer || _feed.items.isEmpty) return;
    final oldOffset = _gridScroll.hasClients ? _gridScroll.offset : null;
    final oldMax = _gridScroll.hasClients
        ? _gridScroll.position.maxScrollExtent
        : null;
    final focusId = _focusedTileId;
    final future = _feed.loadNewer();
    if (mounted) setState(() {});
    final bool grew;
    try {
      grew = await future;
    } catch (_) {
      if (mounted) setState(() {});
      return;
    }
    if (!mounted) return;
    setState(() {});
    if (!grew) return;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      if (_gridScroll.hasClients && oldOffset != null && oldMax != null) {
        final newMax = _gridScroll.position.maxScrollExtent;
        final delta = newMax - oldMax;
        if (delta.abs() > 0.5) {
          _gridScroll.jumpTo((oldOffset + delta).clamp(0.0, newMax));
        }
      }
      if (focusId != null && !_focusInRail) {
        final node = _tileNodes[focusId];
        if (node != null && _attached(node)) node.requestFocus();
      }
    });
  }

  // ---------------------------------------------------------------------------
  // 构建
  // ---------------------------------------------------------------------------

  String _statsText() {
    final summary = widget.summary;
    final total = summary == null
        ? 0
        : summary.library.photos + summary.library.videos;
    if (total > 0 && _years.isNotEmpty) {
      return tr('tv.photo.timeline.count', {
        'count': total,
        'from': _years.last,
        'to': _years.first,
      });
    }
    return tr('tv.photo.timeline.all');
  }

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    return Focus(
      focusNode: _pageFocus,
      canRequestFocus: false,
      skipTraversal: true,
      onKeyEvent: _onKey,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          SizedBox(
            height: m.px(40),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.center,
              children: [
                Text(
                  tr('tv.photo.timeline.title'),
                  style: TextStyle(
                    fontSize: m.px(20),
                    fontWeight: FontWeight.w800,
                    color: scheme.onSurface,
                  ),
                ),
                SizedBox(width: m.px(14)),
                Expanded(
                  child: Text(
                    _statsText(),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: m.px(13),
                      color: scheme.onSurfaceVariant,
                    ),
                  ),
                ),
              ],
            ),
          ),
          SizedBox(height: m.px(8)),
          Expanded(
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Expanded(
                  child: Stack(
                    children: [
                      Positioned.fill(child: _buildGridArea(context, m)),
                      if (_jumping)
                        Positioned.fill(
                          child: IgnorePointer(
                            child: ColoredBox(
                              color: Colors.black.withValues(alpha: 0.30),
                              child: Align(
                                alignment: Alignment.topCenter,
                                child: Padding(
                                  padding: EdgeInsets.only(top: m.px(16)),
                                  child: DecoratedBox(
                                    decoration: BoxDecoration(
                                      color: Colors.black.withValues(alpha: 0.6),
                                      borderRadius: BorderRadius.circular(m.px(10)),
                                    ),
                                    child: Padding(
                                      padding: EdgeInsets.symmetric(
                                        horizontal: m.px(16),
                                        vertical: m.px(8),
                                      ),
                                      child: Text(
                                        _jumpLabel ?? '',
                                        style: TextStyle(
                                          fontSize: m.px(14),
                                          fontWeight: FontWeight.w600,
                                          color: Colors.white,
                                        ),
                                      ),
                                    ),
                                  ),
                                ),
                              ),
                            ),
                          ),
                        ),
                    ],
                  ),
                ),
                if (_years.isNotEmpty) ...[
                  SizedBox(width: m.px(14)),
                  TvPhotoTimelineRail(
                    controller: _rail,
                    focusNodes: _railNodes,
                    currentYear: _currentYear,
                    currentMonth: _currentMonth,
                    focusedKey: _focusInRail ? _railFocusedKey : null,
                    onJump: _jumpToEntry,
                    onFocusedEntry: _onRailFocused,
                  ),
                ],
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildGridArea(BuildContext context, TvMetrics m) {
    if (_initialLoading) {
      return const Center(child: CircularProgressIndicator());
    }
    if (_initialFailed && _feed.items.isEmpty) {
      return NasErrorState(
        message: tr('common.error'),
        onRetry: _bootstrap,
      );
    }
    if (_feed.items.isEmpty) {
      return NasEmptyState(
        title: tr('tv.photo.home.emptyTitle'),
        message: tr('tv.photo.home.emptyHint'),
        icon: Icons.photo_outlined,
      );
    }
    final endLabel = _feed.hasOlder
        ? null
        : (_olderFailed ? null : tr('tv.photo.timeline.earliest'));
    return TvPhotoGrid(
      items: _feed.items,
      columns: _columns,
      controller: _gridScroll,
      focusNodes: _tileNodes,
      focusNodePrefix: 'tv-photo',
      onOpen: (item, index) {
        widget.onOpenViewer(
          TvViewerSource(
            items: _feed.items,
            loadMore: _feed.loadOlder,
            title: tr('tv.photo.timeline.title'),
          ),
          index,
        );
      },
      onFocused: _onGridFocused,
      onLoadMore: _loadOlder,
      loadingMore: _feed.loadingOlder,
      hasMore: _feed.hasOlder,
      loadMoreFailed: _olderFailed,
      retryFocusNode: _retryNode,
      onRetryLoadMore: () {
        setState(() => _olderFailed = false);
        unawaited(_loadOlder());
      },
      endLabel: endLabel,
      topLoading: _feed.loadingNewer,
      topLoadingLabel: tr('tv.photo.timeline.loadingNewer'),
    );
  }
}