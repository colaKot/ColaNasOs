import 'dart:io';

import 'package:colanas_os/core/i18n_setup.dart';
import 'package:colanas_os/core/session.dart';
import 'package:colanas_os/core/settings_store.dart';
import 'package:colanas_os/features/tv/photo/tv_photo_saver_settings.dart';
import 'package:colanas_os/features/tv/photo/tv_photo_screensaver_page.dart';
import 'package:colanas_os/features/tv/photo/tv_photo_transition.dart';
import 'package:colanas_os/features/tv/tv_focus.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';

import 'tv_photo_test_support.dart';

class _SaverFakeTransport implements Transport {
  _SaverFakeTransport(this.items);
  final List<PhotoItem> items;

  @override
  Future<ApiResponse> send(
    String method,
    Uri url, {
    Map<String, String>? headers,
    List<int>? body,
  }) async {
    if (url.path == '/api/v1/photo/timeline') {
      return jsonResponse(
        PhotoTimelineResponse(items: items, nextCursor: null).toJson(),
      );
    }
    return jsonResponse(const <String, dynamic>{}, status: 404);
  }

  @override
  void close() {}
}

const _settingKeys = <String>[
  'tv.photo.saver.source',
  'tv.photo.saver.interval',
  'tv.photo.saver.kenBurns',
  'tv.photo.saver.fade',
];

Future<void> _clearSettings() async {
  final store = SettingsStore.instance;
  for (final k in _settingKeys) {
    await store.setString(k, null);
    await store.setInt(k, null);
    await store.setBool(k, null);
  }
}

Future<void> _openSaver(
  WidgetTester tester, {
  TvPhotoSaverSettings? settings,
  int seed = 3,
}) async {
  tester.view.physicalSize = const Size(1920, 1080);
  tester.view.devicePixelRatio = 1.0;
  addTearDown(tester.view.reset);
  final page = TvPhotoScreensaverPage(
    initialSettings: settings ?? const TvPhotoSaverSettings(),
    randomSeed: seed,
  );
  await tester.pumpWidget(MaterialApp(
    theme: ThemeData.dark(),
    home: TvMetricsScope(
      metrics: const TvMetrics(1),
      child: Builder(
        builder: (context) => Scaffold(
          body: Center(
            child: TextButton(
              onPressed: () => Navigator.of(context).push(
                MaterialPageRoute<void>(
                  fullscreenDialog: true,
                  builder: (_) => page,
                ),
              ),
              child: const Text('open-saver'),
            ),
          ),
        ),
      ),
    ),
  ));
  await tester.tap(find.text('open-saver'));
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 50));
}

String? _currentPhotoId() {
  final finder = find.byWidgetPredicate((w) {
    final k = w.key;
    return k is ValueKey<String> && k.value.startsWith('tv-saver-photo-');
  });
  final elems = finder.evaluate();
  if (elems.isEmpty) return null;
  final key = elems.last.widget.key! as ValueKey<String>;
  return key.value.substring('tv-saver-photo-'.length);
}

bool _focusOn(TvFocusCard card) => card.focusNode?.hasFocus ?? false;

Future<void> _dispose(WidgetTester tester) async {
  await tester.pumpWidget(const SizedBox());
  await tester.pump();
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  late ApiClient oldClient;
  final items = <PhotoItem>[
    for (var i = 0; i < 5; i += 1) testPhoto('p$i'),
    testPhoto('v0', kind: 'video'),
  ];

  setUpAll(() async {
    await initI18n();
    HttpOverrides.global = FakeHttpOverrides();
  });

  setUp(() async {
    oldClient = ApiSession.instance.client;
    await _clearSettings();
    ApiSession.instance.client = ApiClient(
      baseUrl: 'http://test',
      transport: _SaverFakeTransport(items),
    );
  });

  tearDown(() async {
    ApiSession.instance.client = oldClient;
    await _clearSettings();
  });

  testWidgets('Hub 首屏：4 来源 + 3 设置 + 开始播放，初始焦点在已选来源', (tester) async {
    await _openSaver(tester);
    expect(find.byKey(const ValueKey('tv-saver-source-all')), findsOneWidget);
    expect(find.byKey(const ValueKey('tv-saver-source-journey')), findsOneWidget);
    expect(find.byKey(const ValueKey('tv-saver-source-onThisDay')), findsOneWidget);
    expect(find.byKey(const ValueKey('tv-saver-source-people')), findsOneWidget);
    expect(find.byKey(const ValueKey('tv-saver-interval')), findsOneWidget);
    expect(find.byKey(const ValueKey('tv-saver-kenburns')), findsOneWidget);
    expect(find.byKey(const ValueKey('tv-saver-fade')), findsOneWidget);
    expect(find.byKey(const ValueKey('tv-saver-start')), findsOneWidget);
    final allCard = tester.widget<TvFocusCard>(
      find.byKey(const ValueKey('tv-saver-source-all')),
    );
    expect(_focusOn(allCard), isTrue);
    await _dispose(tester);
  });

  testWidgets('Hub 方向键可从来源到设置与开始，返回可退出 Hub', (tester) async {
    await _openSaver(tester);
    expect(
      FocusManager.instance.primaryFocus?.debugLabel,
      'tv-saver-source-all',
    );
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.pump();
    final downLabel = FocusManager.instance.primaryFocus?.debugLabel;
    expect(
      downLabel,
      anyOf('tv-saver-interval', 'tv-saver-kenburns', 'tv-saver-fade'),
    );
    // 一路按 ↓ 能走到「开始播放」
    for (var i = 0; i < 3; i += 1) {
      if (FocusManager.instance.primaryFocus?.debugLabel == 'tv-saver-start') {
        break;
      }
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
      await tester.pump();
    }
    expect(FocusManager.instance.primaryFocus?.debugLabel, 'tv-saver-start');

    // Hub 返回退出页面
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.text('open-saver'), findsOneWidget);
    expect(find.byType(TvPhotoScreensaverPage), findsNothing);
    await _dispose(tester);
  });

  testWidgets('Hub 设置：OK 切换并写入 SettingsStore', (tester) async {
    await _openSaver(tester);
    final intervalCard = tester.widget<TvFocusCard>(
      find.byKey(const ValueKey('tv-saver-interval')),
    );
    intervalCard.focusNode!.requestFocus();
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(find.text('每 15 秒'), findsOneWidget);
    expect(SettingsStore.instance.getInt('tv.photo.saver.interval'), 15);

    final kbCard = tester.widget<TvFocusCard>(
      find.byKey(const ValueKey('tv-saver-kenburns')),
    );
    kbCard.focusNode!.requestFocus();
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(find.text('关'), findsOneWidget);
    expect(SettingsStore.instance.getBool('tv.photo.saver.kenBurns'), isFalse);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(SettingsStore.instance.getBool('tv.photo.saver.kenBurns'), isTrue);

    final fadeCard = tester.widget<TvFocusCard>(
      find.byKey(const ValueKey('tv-saver-fade')),
    );
    fadeCard.focusNode!.requestFocus();
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(SettingsStore.instance.getBool('tv.photo.saver.fade'), isFalse);
    await _dispose(tester);
  });

  testWidgets('开始播放：自动按间隔换图，暂停/恢复与手动切图', (tester) async {
    await _openSaver(tester);
    final startCard = tester.widget<TvFocusCard>(
      find.byKey(const ValueKey('tv-saver-start')),
    );
    startCard.focusNode!.requestFocus();
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    final first = _currentPhotoId();
    expect(first, isNotNull);
    expect(first, isNot('v0'));

    // 默认 8 秒一张
    await tester.pump(const Duration(seconds: 8));
    await tester.pump(const Duration(milliseconds: 500));
    final second = _currentPhotoId();
    expect(second, isNot(first));

    // 暂停：超过 8 秒不换图
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(find.text('已暂停'), findsOneWidget);
    await tester.pump(const Duration(seconds: 9));
    expect(_currentPhotoId(), second);

    // 暂停中手动 →：立即换一张且仍暂停
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowRight);
    await tester.pump(const Duration(milliseconds: 500));
    final third = _currentPhotoId();
    expect(third, isNot(second));
    expect(find.text('已暂停'), findsOneWidget);
    await tester.pump(const Duration(seconds: 9));
    expect(_currentPhotoId(), third);

    // 恢复：继续计时并换图
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    await tester.pump(const Duration(seconds: 8));
    await tester.pump(const Duration(milliseconds: 500));
    expect(_currentPhotoId(), isNot(third));
    await _dispose(tester);
  });

  testWidgets('设置生效：5 秒间隔 + 关 Ken Burns + 关淡入淡出', (tester) async {
    await _openSaver(
      tester,
      settings: const TvPhotoSaverSettings(
        intervalSec: 5,
        kenBurns: false,
        fade: false,
      ),
    );
    final startCard = tester.widget<TvFocusCard>(
      find.byKey(const ValueKey('tv-saver-start')),
    );
    startCard.focusNode!.requestFocus();
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    final first = _currentPhotoId();
    expect(first, isNotNull);
    final kb = tester.widget<TvPhotoKenBurns>(find.byType(TvPhotoKenBurns));
    expect(kb.animate, isFalse);
    final sw = tester.widget<AnimatedSwitcher>(find.byType(AnimatedSwitcher));
    expect(sw.duration, Duration.zero);

    await tester.pump(const Duration(seconds: 5));
    await tester.pump(const Duration(milliseconds: 20));
    expect(_currentPhotoId(), isNot(first));
    await _dispose(tester);
  });

  testWidgets('返回退出屏保页', (tester) async {
    await _openSaver(tester);
    final startCard = tester.widget<TvFocusCard>(
      find.byKey(const ValueKey('tv-saver-start')),
    );
    startCard.focusNode!.requestFocus();
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.text('open-saver'), findsOneWidget);
    expect(find.byType(TvPhotoScreensaverPage), findsNothing);
    await _dispose(tester);
  });
}