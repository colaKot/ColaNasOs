import 'dart:async';

import 'package:colanas_os/features/tv/photo/tv_photo_feed.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:nas_core/nas_core.dart';

PhotoItem item(String id, int takenAt) => PhotoItem(
  id: id,
  libraryId: 'lib',
  path: '/photos/$id.jpg',
  takenAt: takenAt,
  size: 100,
  width: 100,
  height: 100,
  mime: 'image/jpeg',
  favorite: false,
  mediaKind: 'image',
  durationMs: null,
  liveKind: '',
);

/// 假后端：与 `src/modules/photo/routes/timeline.ts` 同口径的排序与游标。
///   desc: taken_at DESC, id ASC；asc: taken_at ASC, id ASC；
///   游标条件两个方向都是 taken_at 严格大于/小于 OR (= AND id > cur.id)。
class FakePhotoServer {
  FakePhotoServer(Iterable<PhotoItem> items) : all = [...items];

  final List<PhotoItem> all;

  PhotoTimelineResponse _page(
    List<PhotoItem> rows, {
    String? cursor,
    bool asc = false,
    required int limit,
  }) {
    var list = [...rows];
    final cur = decodeTvCursor(cursor);
    if (cur != null) {
      list = list.where((e) {
        if (asc) {
          return e.takenAt > cur.takenAt ||
              (e.takenAt == cur.takenAt && e.id.compareTo(cur.id) > 0);
        }
        return e.takenAt < cur.takenAt ||
            (e.takenAt == cur.takenAt && e.id.compareTo(cur.id) > 0);
      }).toList();
    }
    list.sort((a, b) {
      final t = asc ? a.takenAt.compareTo(b.takenAt) : b.takenAt.compareTo(a.takenAt);
      if (t != 0) return t;
      return a.id.compareTo(b.id);
    });
    final page = list.take(limit).toList();
    final next = list.length > limit ? encodeTvCursor(page.last.takenAt, page.last.id) : null;
    return PhotoTimelineResponse(items: page, nextCursor: next);
  }

  Future<PhotoTimelineResponse> timeline({String? cursor, String? order, int? limit}) async =>
      _page(all, cursor: cursor, asc: order == 'asc', limit: limit ?? 60);

  Future<PhotoTimelineResponse> range({int? from, int? to, int? limit}) async {
    final rows = all.where((e) {
      if (from != null && e.takenAt < from) return false;
      if (to != null && e.takenAt > to) return false;
      return true;
    }).toList();
    return _page(rows, asc: false, limit: limit ?? 60);
  }
}

void main() {
  group('游标', () {
    test('与服务端 encodeCursor 同格式（base64url 无填充）', () {
      expect(encodeTvCursor(1700000000, 'abc'), 'MTcwMDAwMDAwMHxhYmM');
      final decoded = decodeTvCursor('MTcwMDAwMDAwMHxhYmM');
      expect(decoded, isNotNull);
      expect(decoded!.takenAt, 1700000000);
      expect(decoded.id, 'abc');
    });

    test('非法游标返回 null', () {
      expect(decodeTvCursor('!!!'), isNull);
      expect(decodeTvCursor(''), isNull);
    });
  });

  group('年月区间', () {
    test('月份闭区间长度正确（含闰年 2 月与跨年 12 月）', () {
      final feb = tvMonthRangeSec(2026, 2);
      expect(feb.to - feb.from + 1, 28 * 86400);
      final feb24 = tvMonthRangeSec(2024, 2);
      expect(feb24.to - feb24.from + 1, 29 * 86400);
      final dec = tvMonthRangeSec(2025, 12);
      final jan1 = DateTime(2026, 1, 1).millisecondsSinceEpoch ~/ 1000;
      expect(dec.to + 1, jan1);
      expect(dec.from, DateTime(2025, 12, 1).millisecondsSinceEpoch ~/ 1000);
    });

    test('年份区间（闰年 366 天）', () {
      final y = tvYearRangeSec(2024);
      expect(y.to - y.from + 1, 366 * 86400);
      expect(y.from, DateTime(2024, 1, 1).millisecondsSinceEpoch ~/ 1000);
      expect(y.to + 1, DateTime(2025, 1, 1).millisecondsSinceEpoch ~/ 1000);
    });
  });

  group('按天分组', () {
    test('同一自然日合并、未知日期（takenAt=0）归最后一组', () {
      final t1 = DateTime(2026, 12, 26, 10, 0).millisecondsSinceEpoch ~/ 1000;
      final t2 = DateTime(2026, 12, 26, 8, 0).millisecondsSinceEpoch ~/ 1000;
      final t3 = DateTime(2026, 12, 25, 23, 0).millisecondsSinceEpoch ~/ 1000;
      final groups = tvGroupPhotosByDay([
        item('a', t1),
        item('b', t2),
        item('c', t3),
        item('d', 0),
      ]);
      expect(groups.length, 3);
      expect(groups[0].date, DateTime(2026, 12, 26));
      expect(groups[0].items.map((e) => e.id), ['a', 'b']);
      expect(groups[1].date, DateTime(2026, 12, 25));
      expect(groups[2].date, isNull);
      expect(groups[2].items.map((e) => e.id), ['d']);
    });
  });

  group('TvTimelineFeed', () {
    List<PhotoItem> linear(int n) => [
      for (var i = 0; i < n; i += 1) item('p${i.toString().padLeft(3, '0')}', 1000 - i),
    ];

    test('首载 + 向下续翻 + 到底', () async {
      final srv = FakePhotoServer(linear(130));
      final feed = TvTimelineFeed(timeline: srv.timeline, range: srv.range);
      await feed.loadInitial();
      expect(feed.items.length, 120);
      expect(feed.items.first.id, 'p000');
      expect(feed.hasOlder, isTrue);
      expect(feed.hasNewer, isFalse);
      await feed.loadOlder();
      expect(feed.items.length, 130);
      expect(feed.items.last.id, 'p129');
      expect(feed.hasOlder, isFalse);
    });

    test('jumpTo 锚定窗口 → 向上 prepend → 向下接续，整条流不重不漏', () async {
      final srv = FakePhotoServer(linear(130));
      final feed = TvTimelineFeed(timeline: srv.timeline, range: srv.range);
      await feed.loadInitial();
      final from = 1000 - 70;
      final to = 1000 - 50;
      await feed.jumpTo(from: from, to: to);
      expect(feed.items.length, 21);
      expect(feed.items.first.id, 'p050');
      expect(feed.items.last.id, 'p070');
      expect(feed.hasNewer, isTrue);
      expect(feed.hasOlder, isTrue);

      await feed.loadNewer();
      expect(feed.items.first.id, 'p000');
      expect(feed.hasNewer, isFalse);
      expect(feed.items.length, 71);

      await feed.loadOlder();
      expect(feed.items.length, 130);
      expect(feed.items.last.id, 'p129');
      final ids = feed.items.map((e) => e.id).toList();
      expect(ids.toSet().length, 130);
    });

    test('同秒多张：跳转后向上续翻按 id 去重', () async {
      // 同秒 4 张（a..d）+ 前后各几张
      final rows = <PhotoItem>[
        item('z1', 1100),
        item('z2', 1100),
        item('s1', 1000),
        item('s2', 1000),
        item('s3', 1000),
        item('s4', 1000),
        item('o1', 900),
        item('o2', 800),
      ];
      final srv = FakePhotoServer(rows);
      final feed = TvTimelineFeed(timeline: srv.timeline, range: srv.range);
      await feed.jumpTo(from: 1000, to: 1000);
      expect(feed.items.map((e) => e.id), ['s1', 's2', 's3', 's4']);
      await feed.loadNewer();
      final ids = feed.items.map((e) => e.id).toList();
      expect(ids, ['z1', 'z2', 's1', 's2', 's3', 's4']);
      expect(ids.toSet().length, ids.length);
    });

    test('epoch：跳转后晚到的旧响应被丢弃', () async {
      final srv = FakePhotoServer(linear(130));
      final slow = Completer<PhotoTimelineResponse>();
      var calls = 0;
      final feed = TvTimelineFeed(
        timeline: srv.timeline,
        range: ({int? from, int? to, int? limit}) {
          calls += 1;
          if (calls == 1) return slow.future;
          return srv.range(from: from, to: to, limit: limit);
        },
      );
      await feed.loadInitial();
      final firstJump = feed.jumpTo(from: 1000 - 70, to: 1000 - 50);
      await feed.jumpTo(from: 1000 - 20, to: 1000 - 10);
      expect(feed.items.first.id, 'p010');
      slow.complete(PhotoTimelineResponse(items: [item('old', 1)], nextCursor: null));
      await firstJump;
      // 旧响应晚到，不应覆盖新窗口
      expect(feed.items.first.id, 'p010');
      expect(feed.items.length, 11);
    });
  });

  group('TvHoldRepeater 线性加速', () {
    final r = TvHoldRepeater(onStep: (_) {});
    test('间隔随连发时间线性缩短并封顶', () {
      expect(r.intervalAt(Duration.zero), const Duration(milliseconds: 160));
      expect(r.intervalAt(const Duration(milliseconds: 1500)), const Duration(milliseconds: 95));
      expect(r.intervalAt(const Duration(seconds: 3)), const Duration(milliseconds: 30));
      expect(r.intervalAt(const Duration(seconds: 10)), const Duration(milliseconds: 30));
      expect(r.intervalAt(const Duration(milliseconds: 500)).inMilliseconds, 138);
      var prev = r.intervalAt(Duration.zero);
      for (var ms = 100; ms <= 3500; ms += 100) {
        final cur = r.intervalAt(Duration(milliseconds: ms));
        expect(cur <= prev, isTrue);
        prev = cur;
      }
    });
  });
}
