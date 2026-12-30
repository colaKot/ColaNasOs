import 'dart:io';

import 'package:colanas_os/core/i18n_setup.dart';
import 'package:colanas_os/core/session.dart';
import 'package:colanas_os/core/settings_store.dart';
import 'package:colanas_os/features/tv/photo/tv_photo_screensaver_page.dart';
import 'package:colanas_os/features/tv/tv_focus.dart';
import 'package:colanas_os/features/tv/tv_profile_section.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';

import 'tv_photo_test_support.dart';

class _ProfileFakeTransport implements Transport {
  _ProfileFakeTransport(this.items);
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

Future<void> _pumpProfile(WidgetTester tester, {required bool canPhoto}) async {
  tester.view.physicalSize = const Size(1920, 1080);
  tester.view.devicePixelRatio = 1.0;
  addTearDown(tester.view.reset);
  await tester.pumpWidget(MaterialApp(
    theme: ThemeData.dark(),
    home: TvMetricsScope(
      metrics: const TvMetrics(1),
      child: Scaffold(
        body: SizedBox(
          width: 1920,
          height: 1080,
          child: TvProfileSection(canPhoto: canPhoto),
        ),
      ),
    ),
  ));
  await tester.pump();
}

Future<void> _dispose(WidgetTester tester) async {
  await tester.pumpWidget(const SizedBox());
  await tester.pump();
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  late ApiClient oldClient;

  setUpAll(() async {
    await initI18n();
    HttpOverrides.global = FakeHttpOverrides();
  });

  setUp(() async {
    oldClient = ApiSession.instance.client;
    await _clearSettings();
    ApiSession.instance.client = ApiClient(
      baseUrl: 'http://test',
      transport: _ProfileFakeTransport([testPhoto('p1')]),
    );
  });

  tearDown(() async {
    ApiSession.instance.client = oldClient;
    await _clearSettings();
  });

  testWidgets('无相册权限时不显示屏保行', (tester) async {
    await _pumpProfile(tester, canPhoto: false);
    expect(find.byKey(const ValueKey('tv-profile-saver-row')), findsNothing);
    expect(find.text('屏保'), findsNothing);
    await _dispose(tester);
  });

  testWidgets('有相册权限显示屏保行与默认摘要', (tester) async {
    await _pumpProfile(tester, canPhoto: true);
    final row = find.byKey(const ValueKey('tv-profile-saver-row'));
    expect(row, findsOneWidget);
    expect(find.text('屏保'), findsOneWidget);
    expect(find.text('全部照片 · 每 8 秒'), findsOneWidget);
    final card = tester.widget<TvFocusCard>(
      find.descendant(of: row, matching: find.byType(TvFocusCard)),
    );
    expect(card.focusNode, isNotNull);
    await _dispose(tester);
  });

  testWidgets('打开屏保中心改间隔返回后摘要刷新并回焦屏保行', (tester) async {
    await _pumpProfile(tester, canPhoto: true);
    final row = find.byKey(const ValueKey('tv-profile-saver-row'));
    final card = tester.widget<TvFocusCard>(
      find.descendant(of: row, matching: find.byType(TvFocusCard)),
    );
    card.focusNode!.requestFocus();
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 350));

    expect(find.byType(TvPhotoScreensaverPage), findsOneWidget);
    expect(find.byKey(const ValueKey('tv-saver-start')), findsOneWidget);

    final intervalCard = tester.widget<TvFocusCard>(
      find.byKey(const ValueKey('tv-saver-interval')),
    );
    intervalCard.focusNode!.requestFocus();
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(SettingsStore.instance.getInt('tv.photo.saver.interval'), 15);

    final nav = Navigator.of(tester.element(find.byType(TvPhotoScreensaverPage)));
    nav.pop();
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));

    expect(find.byType(TvPhotoScreensaverPage), findsNothing);
    expect(find.text('全部照片 · 每 15 秒'), findsOneWidget);
    expect(FocusManager.instance.primaryFocus?.debugLabel, 'tv-profile-saver');
    await _dispose(tester);
  });
}