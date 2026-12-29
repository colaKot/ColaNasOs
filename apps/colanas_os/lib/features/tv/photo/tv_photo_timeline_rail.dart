import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../../core/session.dart';
import '../tv_focus.dart';
import 'tv_photo_feed.dart';
import 'tv_photo_widgets.dart';

/// 右侧「年月」索引栏的一条：`2026年10月 · 1,120 张`。
class TvRailMonthEntry {
  const TvRailMonthEntry({
    required this.year,
    required this.month,
    required this.count,
  });

  final int year;
  final int month;
  final int count;

  String get key => '$year-$month';
  String get label => tvMonthLabel(year, month);
}

/// 索引栏的数据控制器：一条倒序的 `YYYY年M月` 连续列表。
///
/// - 年份集合来自首页 summary.heat.byYear（兜底 `photoYearCovers()`）；
/// - 某年的月份来自 `photoCalendar(year)`，只保留 `count > 0` 的月、按倒序；
/// - 以「当前视图年月」为锚加载锚年 + 下一年；滚到尾部再按年懒加载，
///   缓存按年命中（design §5.4）。
class TvPhotoRailController extends ChangeNotifier {
  TvPhotoRailController({ApiClient? client})
    : _client = client ?? ApiSession.instance.client;

  final ApiClient _client;

  List<int> _years = const <int>[];
  final Map<int, List<PhotoCalendarMonth>> _months =
      <int, List<PhotoCalendarMonth>>{};
  List<TvRailMonthEntry> _entries = const <TvRailMonthEntry>[];

  int _topIndex = 0;
  int _bottomIndex = -1;
  int _epoch = 0;

  bool loading = false;
  bool loadingOlder = false;
  bool loadingNewer = false;
  bool loadFailed = false;

  List<int> get years => _years;
  List<TvRailMonthEntry> get entries => _entries;
  bool get hasOlderYears => _bottomIndex + 1 < _years.length;
  bool get hasNewerYears => _topIndex > 0;

  /// 设置年份集合（倒序，仅 count>0）。集合变了才重置锚点。
  void setYears(List<int> years) {
    final next = [...years]..sort((a, b) => b.compareTo(a));
    if (_listEquals(next, _years)) return;
    _years = next;
    _topIndex = 0;
    _bottomIndex = -1;
    _entries = const <TvRailMonthEntry>[];
    _months.clear();
    _epoch += 1;
    notifyListeners();
  }

  static bool _listEquals(List<int> a, List<int> b) {
    if (a.length != b.length) return false;
    for (var i = 0; i < a.length; i += 1) {
      if (a[i] != b[i]) return false;
    }
    return true;
  }

  int _indexOfYear(int year) => _years.indexOf(year);

  Future<bool> _loadYear(int index) async {
    if (index < 0 || index >= _years.length) return false;
    final year = _years[index];
    if (_months.containsKey(year)) return true;
    try {
      final res = await _client.photoCalendar(year: year);
      final months = [...res.months]..sort((a, b) => b.month.compareTo(a.month));
      _months[year] = [
        for (final month in months)
          if (month.count > 0) month,
      ];
      return true;
    } catch (_) {
      return false;
    }
  }

  void _rebuildEntries() {
    if (_years.isEmpty || _bottomIndex < _topIndex) {
      _entries = const <TvRailMonthEntry>[];
      return;
    }
    final list = <TvRailMonthEntry>[];
    for (var i = _topIndex; i <= _bottomIndex && i < _years.length; i += 1) {
      final year = _years[i];
      final months = _months[year];
      if (months == null) break;
      for (final month in months) {
        list.add(
          TvRailMonthEntry(year: year, month: month.month, count: month.count),
        );
      }
    }
    _entries = list;
  }

  /// 以「某年某月」为锚重建可见窗口：加载锚年 + 下一个更早年份。
  Future<void> anchor({required int year, int? month}) async {
    if (_years.isEmpty) return;
    _epoch += 1;
    final my = _epoch;
    var idx = _indexOfYear(year);
    if (idx < 0) {
      // 没有照片的年份（不在 years 里）：落到更早的第一个年份。
      idx = _years.indexWhere((y) => y <= year);
      if (idx < 0) idx = _years.length - 1;
    }
    _topIndex = idx;
    _bottomIndex = idx - 1;
    loading = true;
    loadFailed = false;
    notifyListeners();

    var ok = await _loadYear(idx);
    if (my != _epoch) return;
    if (ok) {
      _bottomIndex = idx;
      if (idx + 1 < _years.length) {
        final ok2 = await _loadYear(idx + 1);
        if (my != _epoch) return;
        if (ok2) _bottomIndex = idx + 1;
      }
    }
    loading = false;
    loadFailed = !ok;
    _rebuildEntries();
    notifyListeners();
  }

  /// 滚到列表尾部时：再加载下一个更早年份的月份（一次最多 12 条）。
  Future<void> ensureOlder() async {
    if (loadingOlder || loading || !hasOlderYears) return;
    final my = _epoch;
    loadingOlder = true;
    notifyListeners();
    final target = _bottomIndex + 1;
    final ok = await _loadYear(target);
    if (my != _epoch) return;
    if (ok) _bottomIndex = target;
    loadingOlder = false;
    loadFailed = !ok;
    _rebuildEntries();
    notifyListeners();
  }

  /// 滚到列表头部（比锚年还新）时：加载上一个更新年份。
  Future<void> ensureNewer() async {
    if (loadingNewer || loading || !hasNewerYears) return;
    final my = _epoch;
    loadingNewer = true;
    notifyListeners();
    final target = _topIndex - 1;
    final ok = await _loadYear(target);
    if (my != _epoch) return;
    if (ok) _topIndex = target;
    loadingNewer = false;
    loadFailed = !ok;
    _rebuildEntries();
    notifyListeners();
  }
}

/// 时间轴右侧常驻的单列「年月」索引栏（设计稿 §5.4）。
///
/// 纯展示 + 焦点环；键盘逻辑（← / 返回回网格、↑↓ 线性加速）由时间轴页拦截。
class TvPhotoTimelineRail extends StatelessWidget {
  const TvPhotoTimelineRail({
    super.key,
    required this.controller,
    required this.focusNodes,
    required this.currentYear,
    required this.currentMonth,
    required this.focusedKey,
    required this.onJump,
    required this.onFocusedEntry,
    this.focusNodePrefix = 'tv-rail',
  });

  final TvPhotoRailController controller;
  final Map<String, FocusNode> focusNodes;

  /// 当前视图（网格当前那张）的年月；`year <= 0` 表示未知不高亮。
  final int currentYear;
  final int currentMonth;

  /// 焦点在索引栏内时对应条目 key；不在栏内为 null。
  final String? focusedKey;

  final void Function(TvRailMonthEntry entry) onJump;
  final void Function(TvRailMonthEntry entry) onFocusedEntry;
  final String focusNodePrefix;

  FocusNode _nodeFor(TvRailMonthEntry entry) => focusNodes.putIfAbsent(
    entry.key,
    () => FocusNode(debugLabel: '$focusNodePrefix-${entry.key}'),
  );

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    return AnimatedBuilder(
      animation: controller,
      builder: (context, _) {
        final entries = controller.entries;
        final focusedEntry = focusedKey == null
            ? null
            : entries.where((e) => e.key == focusedKey).firstOrNull;
        return Container(
          width: m.px(160),
          decoration: BoxDecoration(
            color: Colors.white.withValues(alpha: 0.055),
            borderRadius: BorderRadius.circular(m.px(16)),
            border: Border.all(color: Colors.white.withValues(alpha: 0.08)),
          ),
          padding: EdgeInsets.symmetric(horizontal: m.px(6), vertical: m.px(8)),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              SizedBox(
                height: m.px(24),
                child: Padding(
                  padding: EdgeInsets.symmetric(horizontal: m.px(8)),
                  child: Align(
                    alignment: Alignment.centerLeft,
                    child: Text(
                      tr('tv.photo.timeline.railHeader'),
                      style: TextStyle(
                        fontSize: m.px(11),
                        fontWeight: FontWeight.w600,
                        letterSpacing: 2,
                        color: scheme.onSurfaceVariant.withValues(alpha: 0.85),
                      ),
                    ),
                  ),
                ),
              ),
              Expanded(
                child: entries.isEmpty
                    ? Center(
                        child: controller.loading || controller.loadingOlder
                            ? Text(
                                tr('tv.photo.timeline.railLoading'),
                                style: TextStyle(
                                  fontSize: m.px(12),
                                  color: scheme.onSurfaceVariant,
                                ),
                              )
                            : TvPhotoRetryRow(
                                label: tr('tv.photo.common.retry'),
                                onRetry: () => controller.anchor(
                                  year: currentYear > 0 ? currentYear : 0,
                                  month: currentMonth,
                                ),
                              ),
                      )
                    : ShaderMask(
                        // 底部渐隐：表示下面还有更早的年份。
                        shaderCallback: (rect) => LinearGradient(
                          begin: Alignment.topCenter,
                          end: Alignment.bottomCenter,
                          colors: [
                            Colors.white,
                            Colors.white,
                            Colors.white.withValues(alpha: 0.0),
                          ],
                          stops: const [0.0, 0.94, 1.0],
                        ).createShader(rect),
                        blendMode: BlendMode.dstIn,
                        child: SingleChildScrollView(
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.stretch,
                            children: [
                              for (var i = 0; i < entries.length; i += 1) ...[
                                if (i > 0 && entries[i].year != entries[i - 1].year)
                                  Container(
                                    height: 1,
                                    margin: EdgeInsets.symmetric(
                                      horizontal: m.px(8),
                                      vertical: m.px(4),
                                    ),
                                    color: Colors.white.withValues(alpha: 0.10),
                                  ),
                                _buildEntry(
                                  context,
                                  m,
                                  entry: entries[i],
                                  isCurrent:
                                      entries[i].year == currentYear &&
                                      entries[i].month == currentMonth,
                                ),
                              ],
                              if (controller.loadingOlder && controller.hasOlderYears)
                                SizedBox(
                                  height: m.px(28),
                                  child: Center(
                                    child: Text(
                                      tr('tv.photo.timeline.railLoading'),
                                      style: TextStyle(
                                        fontSize: m.px(11),
                                        color: scheme.onSurfaceVariant,
                                      ),
                                    ),
                                  ),
                                ),
                            ],
                          ),
                        ),
                      ),
              ),
              SizedBox(height: m.px(6)),
              if (focusedEntry != null)
                Container(
                  padding: EdgeInsets.symmetric(
                    horizontal: m.px(6),
                    vertical: m.px(6),
                  ),
                  decoration: BoxDecoration(
                    color: scheme.primary.withValues(alpha: 0.20),
                    borderRadius: BorderRadius.circular(m.px(9)),
                    border: Border.all(
                      color: scheme.primary.withValues(alpha: 0.5),
                    ),
                  ),
                  child: Text(
                    tr('tv.photo.timeline.railJumpMonth', {
                      'year': focusedEntry.year,
                      'month': focusedEntry.month,
                    }),
                    textAlign: TextAlign.center,
                    style: TextStyle(
                      fontSize: m.px(12),
                      fontWeight: FontWeight.w700,
                      color: const Color(0xFFDCE8FF),
                      height: 1.35,
                    ),
                  ),
                )
              else
                Padding(
                  padding: EdgeInsets.symmetric(vertical: m.px(4)),
                  child: Text(
                    tr('tv.photo.timeline.railTip'),
                    textAlign: TextAlign.center,
                    style: TextStyle(
                      fontSize: m.px(11.5),
                      color: scheme.onSurfaceVariant.withValues(alpha: 0.85),
                    ),
                  ),
                ),
            ],
          ),
        );
      },
    );
  }

  Widget _buildEntry(
    BuildContext context,
    TvMetrics m, {
    required TvRailMonthEntry entry,
    required bool isCurrent,
  }) {
    final scheme = Theme.of(context).colorScheme;
    return Padding(
      padding: EdgeInsets.symmetric(vertical: m.px(1)),
      child: TvFocusCard(
        focusNode: _nodeFor(entry),
        radius: m.px(9),
        focusScale: 1.04,
        onTap: () => onJump(entry),
        onFocused: () => onFocusedEntry(entry),
        child: Container(
          height: m.px(32),
          padding: EdgeInsets.symmetric(horizontal: m.px(8)),
          decoration: BoxDecoration(
            color: isCurrent
                ? scheme.primary.withValues(alpha: 0.16)
                : Colors.transparent,
            borderRadius: BorderRadius.circular(m.px(9)),
            border: isCurrent
                ? Border.all(color: scheme.primary.withValues(alpha: 0.38))
                : null,
          ),
          child: Row(
            children: [
              if (isCurrent) ...[
                Container(
                  width: m.px(5),
                  height: m.px(5),
                  decoration: const BoxDecoration(
                    color: Color(0xFF7FA8FF),
                    shape: BoxShape.circle,
                  ),
                ),
                SizedBox(width: m.px(6)),
              ],
              Expanded(
                child: Text(
                  entry.label,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: m.px(14),
                    fontWeight: FontWeight.w600,
                    color: isCurrent ? Colors.white : scheme.onSurface.withValues(alpha: 0.78),
                    fontFeatures: const [FontFeature.tabularFigures()],
                  ),
                ),
              ),
              SizedBox(width: m.px(4)),
              Text(
                entry.count >= 10000
                    ? '${(entry.count / 10000).toStringAsFixed(1)}w'
                    : entry.count.toString().replaceAllMapped(
                        RegExp(r'(\d)(?=(\d{3})+$)'),
                        (m) => '${m[1]},',
                      ),
                style: TextStyle(
                  fontSize: m.px(11),
                  fontWeight: FontWeight.w500,
                  color: isCurrent
                      ? Colors.white.withValues(alpha: 0.72)
                      : scheme.onSurfaceVariant.withValues(alpha: 0.8),
                  fontFeatures: const [FontFeature.tabularFigures()],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}