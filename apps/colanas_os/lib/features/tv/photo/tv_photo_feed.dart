import 'dart:async';
import 'dart:convert';

import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

/// TV 相册的纯逻辑层：游标、年月区间、按天分组、feed、线性加速连发。
///
/// 与设计稿 §5.4 / §7.3 对齐：
/// - 时间轴是同一条全局流（`taken_at DESC, id ASC`）的一段窗口；
/// - 游标 `base64url("<takenAt秒>|<id>")`，与服务端 `src/modules/photo/util.ts`
///   的 `encodeCursor/decodeCursor` 完全同格式（去掉 `=` 填充）；
/// - 跳月用 `photoSearch(from,to)` 锚定，向下 `photoTimeline(cursor)`，
///   向上 `photoTimeline(order:'asc', cursor)` 反转 prepend。

// ---------------------------------------------------------------------------
// 游标
// ---------------------------------------------------------------------------

/// 与服务端 `encodeCursor(takenAt, id)` 同格式的游标（无 `=` 填充）。
String encodeTvCursor(int takenAt, String id) {
  final raw = utf8.encode('$takenAt|$id');
  return base64Url.encode(raw).replaceAll('=', '');
}

/// 解游标；非法返回 null。与服务端 `decodeCursor` 的规则一致。
({int takenAt, String id})? decodeTvCursor(String? cursor) {
  if (cursor == null || cursor.isEmpty) return null;
  var text = cursor;
  while (text.length % 4 != 0) {
    text += '=';
  }
  try {
    final decoded = utf8.decode(base64Url.decode(text));
    final sep = decoded.lastIndexOf('|');
    if (sep <= 0 || sep >= decoded.length - 1) return null;
    final takenAt = int.tryParse(decoded.substring(0, sep));
    final id = decoded.substring(sep + 1);
    if (takenAt == null || id.isEmpty) return null;
    return (takenAt: takenAt, id: id);
  } catch (_) {
    return null;
  }
}

// ---------------------------------------------------------------------------
// 年月区间（unix 秒，闭区间）
// ---------------------------------------------------------------------------

/// 某年某月的闭区间：from = 当月 1 日 00:00:00，to = 次月 1 日 00:00:00 − 1s。
({int from, int to}) tvMonthRangeSec(int year, int month) {
  final start = DateTime(year, month, 1);
  final end = DateTime(year, month + 1, 1);
  return (
    from: start.millisecondsSinceEpoch ~/ 1000,
    to: end.millisecondsSinceEpoch ~/ 1000 - 1,
  );
}

/// 某年的闭区间：from = 1 月 1 日 00:00:00，to = 次年 1 月 1 日 − 1s。
({int from, int to}) tvYearRangeSec(int year) {
  final start = DateTime(year, 1, 1);
  final end = DateTime(year + 1, 1, 1);
  return (
    from: start.millisecondsSinceEpoch ~/ 1000,
    to: end.millisecondsSinceEpoch ~/ 1000 - 1,
  );
}

// ---------------------------------------------------------------------------
// 按天分组与文案
// ---------------------------------------------------------------------------

class TvPhotoDayGroup {
  const TvPhotoDayGroup({required this.date, required this.items});

  /// 本地自然日 00:00；`null` 表示「未知日期」（takenAt <= 0）。
  final DateTime? date;
  final List<PhotoItem> items;
}

DateTime? tvPhotoLocalDate(PhotoItem item) {
  if (item.takenAt <= 0) return null;
  final d = DateTime.fromMillisecondsSinceEpoch(item.takenAt * 1000);
  return DateTime(d.year, d.month, d.day);
}

/// 按本地自然日切组：相邻同一天合并（跨页 / 跨窗口边界也合并）；
/// `takenAt <= 0` 归「未知日期」组（保持原顺序，服务端排在最后）。
List<TvPhotoDayGroup> tvGroupPhotosByDay(Iterable<PhotoItem> items) {
  final groups = <TvPhotoDayGroup>[];
  int? lastKey;
  for (final item in items) {
    final date = tvPhotoLocalDate(item);
    final key = date == null ? 0 : date.year * 10000 + date.month * 100 + date.day;
    if (groups.isEmpty || key != lastKey) {
      groups.add(TvPhotoDayGroup(date: date, items: <PhotoItem>[item]));
      lastKey = key;
    } else {
      groups.last.items.add(item);
    }
  }
  return groups;
}

String tvWeekdayLabel(DateTime d) => switch (d.weekday) {
  DateTime.monday => tr('tv.photo.weekday.mon'),
  DateTime.tuesday => tr('tv.photo.weekday.tue'),
  DateTime.wednesday => tr('tv.photo.weekday.wed'),
  DateTime.thursday => tr('tv.photo.weekday.thu'),
  DateTime.friday => tr('tv.photo.weekday.fri'),
  DateTime.saturday => tr('tv.photo.weekday.sat'),
  _ => tr('tv.photo.weekday.sun'),
};

String tvFormatYmd(DateTime d) => tr('tv.photo.date.ymd', {
  'year': d.year,
  'month': d.month,
  'day': d.day,
});

/// 日期头：`2026年12月26日 · 周六 · 32 张`；未知日期：`未知日期 · 2 张`。
String tvDayHeaderLabel(DateTime? date, int count) {
  if (date == null) {
    return '${tr('tv.photo.timeline.unknownDate')} · '
        '${tr('tv.photo.common.count', {'count': count})}';
  }
  return tr('tv.photo.timeline.dayHeader', {
    'date': tvFormatYmd(date),
    'weekday': tvWeekdayLabel(date),
    'count': count,
  });
}

/// 年月标题：`2026年12月`。
String tvMonthLabel(int year, int month) =>
    tr('tv.photo.timeline.railItem', {'year': year, 'month': month});

/// 视频时长：`0:12` / `12:05` / `1:02:03`。
String tvFormatDuration(int durationMs) {
  final total = (durationMs / 1000).round();
  final h = total ~/ 3600;
  final m = (total % 3600) ~/ 60;
  final s = total % 60;
  String two(int n) => n.toString().padLeft(2, '0');
  if (h > 0) return '$h:${two(m)}:${two(s)}';
  return '$m:${two(s)}';
}

/// `2026.10.01` 紧凑日期（旅程卡片用，纯数字分隔）。
String tvDotDate(int unixSec) {
  if (unixSec <= 0) return '';
  final d = DateTime.fromMillisecondsSinceEpoch(unixSec * 1000);
  String two(int n) => n.toString().padLeft(2, '0');
  return '${d.year}.${two(d.month)}.${two(d.day)}';
}

String tvDateRangeLabel(int startAt, int endAt) {
  final a = tvDotDate(startAt);
  final b = tvDotDate(endAt);
  if (a.isEmpty) return b;
  if (b.isEmpty) return a;
  return tr('tv.photo.date.range', {'start': a, 'end': b});
}

// ---------------------------------------------------------------------------
// TvPhotoFeed：只向后的通用 feed（人物 / 旅程帧 / 查看器）
// ---------------------------------------------------------------------------

class TvPhotoFeedPage {
  const TvPhotoFeedPage({required this.items, this.nextCursor});
  final List<PhotoItem> items;
  final String? nextCursor;
}

typedef TvPhotoFeedLoader = Future<TvPhotoFeedPage> Function(String? cursor);

class TvPhotoFeed {
  TvPhotoFeed({
    this.title = '',
    this.subtitle,
    required this.loader,
    List<PhotoItem>? initialItems,
    String? initialNextCursor,
  }) {
    if (initialItems != null && initialItems.isNotEmpty) {
      addAll(initialItems);
      hasMore = initialNextCursor != null;
      _nextCursor = initialNextCursor;
    }
  }

  final String title;
  final String? subtitle;

  /// 翻页加载器（入参 cursor，null 表示首页）。
  final TvPhotoFeedLoader loader;

  final List<PhotoItem> items = <PhotoItem>[];
  final Set<String> _ids = <String>{};
  String? _nextCursor;
  bool loading = false;
  bool hasMore = true;

  /// 追加去重；返回新增条数。
  int addAll(Iterable<PhotoItem> incoming) {
    var added = 0;
    for (final item in incoming) {
      if (_ids.add(item.id)) {
        items.add(item);
        added += 1;
      }
    }
    return added;
  }

  /// 加载下一页并追加；返回是否有新增。
  Future<bool> loadMore() async {
    if (loading || !hasMore) return false;
    loading = true;
    try {
      final page = await loader(_nextCursor);
      final added = addAll(page.items);
      _nextCursor = page.nextCursor;
      hasMore = page.nextCursor != null;
      return added > 0;
    } finally {
      loading = false;
    }
  }
}

// ---------------------------------------------------------------------------
// TvTimelineFeed：全局时间流的一段连续窗口（可跳转、可上下双向续翻）
// ---------------------------------------------------------------------------

typedef TvTimelineFetcher =
    Future<PhotoTimelineResponse> Function({String? cursor, String? order, int? limit});
typedef TvRangeFetcher =
    Future<PhotoTimelineResponse> Function({int? from, int? to, int? limit});

class TvTimelineFeed {
  TvTimelineFeed({required this.timeline, required this.range});

  final TvTimelineFetcher timeline;
  final TvRangeFetcher range;

  static const int pageSize = 120;

  final List<PhotoItem> items = <PhotoItem>[];
  final Set<String> _ids = <String>{};

  bool hasOlder = true;
  bool hasNewer = false;
  bool loadingOlder = false;
  bool loadingNewer = false;

  /// 每次跳转 / 重新加载 +1；旧 epoch 的晚到响应直接丢弃。
  int epoch = 0;

  int get length => items.length;
  bool get isEmpty => items.isEmpty;

  void _replaceAll(Iterable<PhotoItem> incoming) {
    items.clear();
    _ids.clear();
    for (final item in incoming) {
      if (_ids.add(item.id)) items.add(item);
    }
  }

  void _prepend(List<PhotoItem> incoming) {
    final fresh = <PhotoItem>[];
    for (final item in incoming) {
      if (_ids.add(item.id)) fresh.add(item);
    }
    if (fresh.isNotEmpty) items.insertAll(0, fresh);
  }

  /// 首屏：全局最新一页。
  Future<void> loadInitial() async {
    epoch += 1;
    final my = epoch;
    loadingOlder = false;
    loadingNewer = false;
    hasNewer = false;
    final res = await timeline(limit: pageSize);
    if (my != epoch) return;
    _replaceAll(res.items);
    hasOlder = res.nextCursor != null;
  }

  /// 跳到某月（from/to 为 unix 秒闭区间）：用区间最新一页替换当前窗口。
  Future<void> jumpTo({required int from, required int to}) async {
    epoch += 1;
    final my = epoch;
    loadingOlder = false;
    loadingNewer = false;
    final res = await range(from: from, to: to, limit: pageSize);
    if (my != epoch) return;
    _replaceAll(res.items);
    // 区间页的 nextCursor 只说明「本月还有更多」；向下续翻不带范围，
    // 所以只要窗口非空就允许尝试，下一次返回空再置 false。
    hasOlder = res.items.isNotEmpty;
    hasNewer = res.items.isNotEmpty;
  }

  /// 向下（更旧）：`photoTimeline(cursor: last)`，不带任何范围。
  Future<bool> loadOlder() async {
    if (loadingOlder || !hasOlder || items.isEmpty) return false;
    loadingOlder = true;
    final my = epoch;
    final last = items.last;
    try {
      final res = await timeline(
        cursor: encodeTvCursor(last.takenAt, last.id),
        limit: pageSize,
      );
      if (my != epoch) return false;
      final before = items.length;
      for (final item in res.items) {
        if (_ids.add(item.id)) items.add(item);
      }
      if (res.items.isEmpty) {
        hasOlder = false;
      } else {
        hasOlder = res.nextCursor != null;
      }
      return items.length > before;
    } finally {
      if (my == epoch) loadingOlder = false;
    }
  }

  /// 向上（更新）：`photoTimeline(order:'asc', cursor: first)` → 反转 prepend。
  Future<bool> loadNewer() async {
    if (loadingNewer || !hasNewer || items.isEmpty) return false;
    loadingNewer = true;
    final my = epoch;
    final first = items.first;
    try {
      final res = await timeline(
        order: 'asc',
        cursor: encodeTvCursor(first.takenAt, first.id),
        limit: pageSize,
      );
      if (my != epoch) return false;
      final before = items.length;
      // 升序结果重排成全局顺序（taken_at DESC, id ASC）再 prepend：
      // 同秒多张在 asc / desc 两个方向次键都是 id ASC，直接反转会把同秒顺序倒过来。
      final ordered = [...res.items]..sort((a, b) {
        final t = b.takenAt.compareTo(a.takenAt);
        if (t != 0) return t;
        return a.id.compareTo(b.id);
      });
      _prepend(ordered);
      final added = items.length - before;
      if (res.items.isEmpty || added == 0) {
        hasNewer = false;
      } else {
        hasNewer = res.items.length >= pageSize;
      }
      return added > 0;
    } finally {
      if (my == epoch) loadingNewer = false;
    }
  }
}

// ---------------------------------------------------------------------------
// TvHoldRepeater：按住方向键的线性加速连发（只给时间轴年月索引栏用）
// ---------------------------------------------------------------------------

/// 时间轴右侧年月索引栏按住 ↑↓ 时的线性加速器（设计稿 §5.4）。
///
/// 按下第一下由调用方立即处理；之后：
/// - 按住满 [firstDelay] 后开始连发；
/// - 连发间隔 `intervalAt(t) = max(minInterval, startInterval − (start−min)/ramp × t)`，
///   即 160ms/条 → 3 秒内线性缩短到 30ms/条封顶；
/// - 松开（[stop]）立即取消，不再触发；换方向重新起速。
class TvHoldRepeater {
  TvHoldRepeater({
    required this.onStep,
    this.firstDelay = const Duration(milliseconds: 350),
    this.startInterval = const Duration(milliseconds: 160),
    this.minInterval = const Duration(milliseconds: 30),
    this.rampDuration = const Duration(seconds: 3),
  });

  final void Function(int direction) onStep;
  final Duration firstDelay;
  final Duration startInterval;
  final Duration minInterval;
  final Duration rampDuration;

  int? _direction;
  Timer? _timer;
  DateTime? _repeatStart;

  int? get direction => _direction;
  bool get active => _direction != null;

  /// 连发开始 [sinceRepeatStart] 后的下一次推进间隔（纯函数，便于单测）。
  Duration intervalAt(Duration sinceRepeatStart) {
    final total = rampDuration.inMicroseconds;
    if (total <= 0) return minInterval;
    final t = sinceRepeatStart.inMicroseconds.clamp(0, total);
    final span = startInterval.inMicroseconds - minInterval.inMicroseconds;
    final value = startInterval.inMicroseconds - (span * t / total).round();
    return Duration(
      microseconds: value.clamp(minInterval.inMicroseconds, startInterval.inMicroseconds),
    );
  }

  /// 开始按住某方向（[direction]：-1 = ↑ 更新，1 = ↓ 更旧）。
  ///
  /// 同一方向重复调用会被忽略（忽略系统 KeyRepeatEvent）；换方向会先停掉旧的。
  void start(int direction) {
    if (_direction == direction) return;
    _cancelTimer();
    _direction = direction;
    _repeatStart = null;
    _timer = Timer(firstDelay, _tick);
  }

  void _tick() {
    final dir = _direction;
    if (dir == null) return;
    final now = DateTime.now();
    final start = _repeatStart ??= now;
    onStep(dir);
    _timer = Timer(intervalAt(now.difference(start)), _tick);
  }

  /// 松手：立即停止。
  void stop() {
    _cancelTimer();
    _direction = null;
    _repeatStart = null;
  }

  void _cancelTimer() {
    _timer?.cancel();
    _timer = null;
  }

  void dispose() => stop();
}