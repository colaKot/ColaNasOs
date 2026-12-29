import 'dart:convert';

import 'package:colanas_os/core/session.dart';
import 'package:colanas_os/features/tv/photo/tv_photo_timeline_page.dart';
import 'package:colanas_os/features/tv/tv_focus.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';

PhotoItem _photo(String id, int takenAt) => PhotoItem(
  id: id,
  libraryId: 'lib',
  path: '/photos/$id.jpg',
  takenAt: takenAt,
  size: 1024,
  width: 1600,
  height: 1200,
  mime: 'image/jpeg',
  favorite: false,
  mediaKind: 'image',
  durationMs: null,
  liveKind: '',
);

ApiResponse _json(Object data, {int status = 200}) => ApiResponse(
  statusCode: status,
  body: Uint8List.fromList(utf8.encode(jsonEncode(data))),
  headers: const {'content-type': 'application/json'},
);

class _FakeTimelineTransport implements Transport {
  _FakeTimelineTransport({required this.items, required this.jumpItems});

  final List<PhotoItem> items;
  final List<PhotoItem> jumpItems;

  @override
  Future<ApiResponse> send(
    String method,
    Uri url, {
    Map<String, String>? headers,
    List<int>? body,
  }) async {
    switch (url.path) {
      case '/api/v1/photo/timeline':
        if (url.queryParameters['cursor'] != null) {
          return _json(const <String, dynamic>{'items': [], 'nextCursor': null});
        }
        return _json(
          PhotoTimelineResponse(items: items, nextCursor: null).toJson(),
        );
      case '/api/v1/photo/search':
        return _json(
          PhotoTimelineResponse(items: jumpItems, nextCursor: null).toJson(),
        );
      case '/api/v1/photo/year-covers':
        return _json(const <String, dynamic>{
          'years': [
            {'year': 2026, 'count': 60, 'coverPath': null},
          ],
        });
      case '/api/v1/photo/calendar':
        return _json(const <String, dynamic>{
          'year': 2026,
          'total': 60,
          'months': [
            {'month': 12, 'count': 60, 'coverPath': null},
            {'month': 11, 'count': 12, 'coverPath': null},
            {'month': 10, 'count': 8, 'coverPath': null},
          ],
        });
      case '/api/v1/photo/home/summary':
        return _json(const <String, dynamic>{}, status: 404);
    }
    return _json(const <String, dynamic>{}, status: 404);
  }

  @override
  void close() {}
}

Widget _wrap(Widget child) => MaterialApp(
  theme: ThemeData.dark(),
  home: Scaffold(
    body: Center(
      child: SizedBox(
        width: 1920,
        height: 1080,
        child: TvMetricsScope(metrics: const TvMetrics(1), child: child),
      ),
    ),
  ),
);

void main() {
  late ApiClient oldClient;

  setUp(() {
    oldClient = ApiSession.instance.client;
  });

  tearDown(() {
    ApiSession.instance.client = oldClient;
  });

  testWidgets('时间轴：焦点在照片上按 ↓ 会移到下一行并滚动列表', (tester) async {
    tester.view.physicalSize = const Size(1920, 1080);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    final base = DateTime(2026, 12, 20, 12).millisecondsSinceEpoch ~/ 1000;
    final items = [
      for (var i = 0; i < 60; i += 1) _photo('p$i', base - i * 3600),
    ];
    ApiSession.instance.client = ApiClient(
      baseUrl: 'http://test',
      transport: _FakeTimelineTransport(items: items, jumpItems: items),
    );

    await tester.pumpWidget(
      _wrap(TvPhotoTimelinePage(onOpenViewer: (_, _) {})),
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 600));

    final firstFocus = FocusManager.instance.primaryFocus;
    expect(firstFocus?.debugLabel, 'tv-photo-p0');

    final listView = find.byType(ListView);
    expect(listView, findsOneWidget);
    final scrollable = tester.state<ScrollableState>(
      find.descendant(of: listView, matching: find.byType(Scrollable)).first,
    );
    expect(scrollable.position.pixels, 0);

    var prevFocus = firstFocus?.debugLabel;
    for (var i = 0; i < 8; i += 1) {
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 16));
      await tester.pump(const Duration(milliseconds: 400));
      final nextFocus = FocusManager.instance.primaryFocus;
      expect(nextFocus?.debugLabel, isNot(prevFocus));
      expect(nextFocus?.debugLabel, startsWith('tv-photo-p'));
      prevFocus = nextFocus?.debugLabel;
    }
    expect(scrollable.position.pixels, greaterThan(0));
  });

  testWidgets('时间轴：索引栏选月后焦点留在索引栏，可继续换月跳转', (tester) async {
    tester.view.physicalSize = const Size(1920, 1080);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    final dec = DateTime(2026, 12, 20, 12).millisecondsSinceEpoch ~/ 1000;
    final nov = DateTime(2026, 11, 12, 12).millisecondsSinceEpoch ~/ 1000;
    final items = [
      for (var i = 0; i < 30; i += 1) _photo('d$i', dec - i * 3600),
    ];
    final novItems = [
      for (var i = 0; i < 60; i += 1) _photo('n$i', nov - i * 3600),
    ];
    ApiSession.instance.client = ApiClient(
      baseUrl: 'http://test',
      transport: _FakeTimelineTransport(items: items, jumpItems: novItems),
    );

    await tester.pumpWidget(
      _wrap(TvPhotoTimelinePage(onOpenViewer: (_, _) {})),
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 600));

    // 走到第一行最右列（第 6 张）再按 → 进索引栏。
    for (var i = 0; i < 5; i += 1) {
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowRight);
      await tester.pump(const Duration(milliseconds: 50));
    }
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowRight);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 100));
    expect(FocusManager.instance.primaryFocus?.debugLabel, 'tv-rail-2026-12');

    // 下移到 2026 年 11 月并按 OK 跳转。
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.pump(const Duration(milliseconds: 100));
    expect(FocusManager.instance.primaryFocus?.debugLabel, 'tv-rail-2026-11');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));

    // 跳完焦点仍在索引栏 11 月，不跳到网格第一张。
    expect(FocusManager.instance.primaryFocus?.debugLabel, 'tv-rail-2026-11');

    // 还能继续往下选 10 月并按 OK。
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.pump(const Duration(milliseconds: 100));
    expect(FocusManager.instance.primaryFocus?.debugLabel, 'tv-rail-2026-10');

    // 从索引栏按 ← 回网格后，焦点在第一张；上下仍能移动并滚动列表。
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowLeft);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 100));
    final tileFocus = FocusManager.instance.primaryFocus;
    expect(tileFocus?.debugLabel, startsWith('tv-photo-n'));
    final listView = find.byType(ListView);
    final scrollable = tester.state<ScrollableState>(
      find.descendant(of: listView, matching: find.byType(Scrollable)).first,
    );
    for (var i = 0; i < 6; i += 1) {
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 16));
      await tester.pump(const Duration(milliseconds: 400));
    }
    expect(scrollable.position.pixels, greaterThan(0));
  });
}