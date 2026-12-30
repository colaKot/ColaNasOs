import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:colanas_os/features/tv/photo/tv_photo_slideshow_progress.dart';
import 'package:colanas_os/features/tv/photo/tv_photo_viewer_page.dart';
import 'package:colanas_os/features/tv/tv_focus.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';

// 1x1 透明 PNG：让 NetworkImage 在测试里能成功解码，避免 400 异常。
final Uint8List _kPng = base64Decode(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=',
);

class _FakeHttpOverrides extends HttpOverrides {
  @override
  HttpClient createHttpClient(SecurityContext? context) => _FakeHttpClient();
}

class _FakeHttpClient implements HttpClient {
  @override
  bool autoUncompress = true;

  @override
  Future<HttpClientRequest> getUrl(Uri url) async => _FakeRequest();

  @override
  dynamic noSuchMethod(Invocation invocation) => null;
}

class _FakeRequest implements HttpClientRequest {
  @override
  final HttpHeaders headers = _FakeHeaders();

  @override
  Future<HttpClientResponse> close() async => _FakeResponse();

  @override
  dynamic noSuchMethod(Invocation invocation) => null;
}

class _FakeHeaders implements HttpHeaders {
  @override
  void add(String name, Object value, {bool preserveHeaderCase = false}) {}

  @override
  dynamic noSuchMethod(Invocation invocation) => null;
}

class _FakeResponse implements HttpClientResponse {
  @override
  int get statusCode => 200;

  @override
  int get contentLength => _kPng.length;

  @override
  HttpClientResponseCompressionState get compressionState =>
      HttpClientResponseCompressionState.notCompressed;

  @override
  StreamSubscription<List<int>> listen(
    void Function(List<int> event)? onData, {
    Function? onError,
    void Function()? onDone,
    bool? cancelOnError,
  }) {
    return Stream<List<int>>.fromIterable(<List<int>>[_kPng]).listen(
      onData,
      onError: onError,
      onDone: onDone,
      cancelOnError: cancelOnError,
    );
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => null;
}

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

Widget _wrap(Widget child) => MaterialApp(
  theme: ThemeData.dark(),
  home: TvMetricsScope(
    metrics: const TvMetrics(1),
    child: SizedBox(width: 1920, height: 1080, child: child),
  ),
);

Future<void> _pumpViewer(
  WidgetTester tester, {
  required List<PhotoItem> items,
  Duration slideInterval = const Duration(milliseconds: 300),
}) async {
  tester.view.physicalSize = const Size(1920, 1080);
  tester.view.devicePixelRatio = 1.0;
  addTearDown(tester.view.reset);
  await tester.pumpWidget(_wrap(TvPhotoViewerPage(
    source: TvViewerSource(items: items, title: 'test'),
    initialIndex: 0,
    slideInterval: slideInterval,
  )));
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 20));
}

Future<void> _disposeViewer(WidgetTester tester) async {
  await tester.pumpWidget(const SizedBox());
  await tester.pump();
}

Key _imgKey(String id) => ValueKey('tv-photo-viewer-image-$id');

void main() {
  setUp(() {
    HttpOverrides.global = _FakeHttpOverrides();
  });

  final items = <PhotoItem>[
    _photo('p1', 1700000000),
    _photo('p2', 1700000100),
    _photo('p3', 1700000200),
  ];

  testWidgets('切图：新图淡入期间旧图保留，动画结束后只剩新图', (tester) async {
    await _pumpViewer(tester, items: items);
    expect(find.byKey(_imgKey('p1')), findsOneWidget);

    await tester.sendKeyEvent(LogicalKeyboardKey.arrowRight);
    await tester.pump(const Duration(milliseconds: 60));
    expect(find.byKey(_imgKey('p1')), findsOneWidget);
    expect(find.byKey(_imgKey('p2')), findsOneWidget);

    await tester.pump(const Duration(milliseconds: 400));
    expect(find.byKey(_imgKey('p1')), findsNothing);
    expect(find.byKey(_imgKey('p2')), findsOneWidget);

    await _disposeViewer(tester);
  });

  testWidgets('连按：去抖只处理有效步，不抛异常', (tester) async {
    await _pumpViewer(tester, items: items);
    for (var i = 0; i < 3; i += 1) {
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowRight);
      await tester.pump(const Duration(milliseconds: 40));
    }
    await tester.pump(const Duration(milliseconds: 500));
    expect(find.byKey(_imgKey('p2')), findsOneWidget);
    expect(find.byKey(_imgKey('p3')), findsNothing);
    await _disposeViewer(tester);
  });

  testWidgets('幻灯片：OK 出现进度条并平滑推进、循环、手动退出与再按停止', (tester) async {
    await _pumpViewer(tester, items: items);
    final progressFinder = find.byKey(
      const ValueKey('tv-photo-viewer-slideshow-progress'),
    );
    expect(progressFinder, findsNothing);

    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(progressFinder, findsOneWidget);
    await tester.pump(const Duration(milliseconds: 150));
    final progressWidget = tester.widget<TvSlideshowProgress>(progressFinder);
    expect(progressWidget.index, 0);
    expect(progressWidget.total, 3);
    expect(progressWidget.progress.value, greaterThan(0.3));
    expect(progressWidget.progress.value, lessThan(0.8));

    // 300ms 后自增到第 2 张
    await tester.pump(const Duration(milliseconds: 200));
    expect(find.text('2 / 3'), findsOneWidget);
    expect(find.byKey(_imgKey('p2')), findsOneWidget);

    // 继续走到第 3 张，再回到第 1 张
    await tester.pump(const Duration(milliseconds: 320));
    expect(find.text('3 / 3'), findsOneWidget);
    await tester.pump(const Duration(milliseconds: 320));
    expect(find.text('1 / 3'), findsOneWidget);

    // 播放中手动 →：退出幻灯片（进度条消失）并前进一张
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowRight);
    await tester.pump(const Duration(milliseconds: 30));
    expect(progressFinder, findsNothing);
    expect(find.text('2 / 3'), findsOneWidget);
    await tester.pump(const Duration(milliseconds: 500));
    expect(find.text('2 / 3'), findsOneWidget);

    // 再按 OK 开始，再按一次停止
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(progressFinder, findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(progressFinder, findsNothing);
    await tester.pump(const Duration(milliseconds: 500));
    expect(find.text('2 / 3'), findsOneWidget);
    await _disposeViewer(tester);
  });
}