import 'dart:convert';

import 'package:colanas_os/core/session.dart';
import 'package:colanas_os/features/tv/photo/tv_photo_timeline_page.dart';
import 'package:colanas_os/features/tv/tv_focus.dart';
import 'package:colanas_os/features/tv/tv_shell.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';

class _ShellFakeTransport implements Transport {
  @override
  Future<ApiResponse> send(
    String method,
    Uri url, {
    Map<String, String>? headers,
    List<int>? body,
  }) async {
    final path = url.path;
    if (path == '/api/v1/video/libraries') {
      return _json({'items': <dynamic>[]});
    }
    if (path == '/api/v1/video/collections') {
      return _json({'items': <dynamic>[]});
    }
    return _json(<String, dynamic>{}, status: 404);
  }

  ApiResponse _json(Object data, {int status = 200}) => ApiResponse(
    statusCode: status,
    body: Uint8List.fromList(utf8.encode(jsonEncode(data))),
    headers: const {'content-type': 'application/json'},
  );

  @override
  void close() {}
}

void main() {
  testWidgets('相册首页时间轴长按钮切换到顶部时间轴 tab', (tester) async {
    tester.view.physicalSize = const Size(1920, 1080);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    final oldClient = ApiSession.instance.client;
    final oldAdmin = ApiSession.instance.isAdminFromServer;
    ApiSession.instance.isAdminFromServer = true;
    ApiSession.instance.client = ApiClient(
      baseUrl: 'http://test',
      transport: _ShellFakeTransport(),
    );
    addTearDown(() {
      ApiSession.instance.client = oldClient;
      ApiSession.instance.isAdminFromServer = oldAdmin;
    });

    await tester.pumpWidget(
      MaterialApp(
        theme: ThemeData.dark(),
        home: const Scaffold(
          body: Center(
            child: SizedBox(
              width: 1920,
              height: 1080,
              child: TvMetricsScope(
                metrics: TvMetrics(1),
                child: TvShell(),
              ),
            ),
          ),
        ),
      ),
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));

    // 默认落在「影视首页」tab（tabs: 搜索/音乐/相册/时间轴/影视首页/...）。
    // 左移两次到「相册」tab。
    expect(FocusManager.instance.primaryFocus?.debugLabel, startsWith('tv-tab-'));
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowLeft);
    await tester.pump(const Duration(milliseconds: 100));
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowLeft);
    await tester.pump(const Duration(milliseconds: 100));
    expect(FocusManager.instance.primaryFocus?.debugLabel, 'tv-tab-photo');

    // 下键进相册首页内容。
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.pump(const Duration(milliseconds: 300));

    final topEntry = find.byKey(
      const ValueKey<String>('tv-photo-home-timeline-top'),
    );
    expect(topEntry, findsOneWidget);
    await tester.ensureVisible(topEntry);
    final fad = tester.widget<FocusableActionDetector>(
      find.descendant(of: topEntry, matching: find.byType(FocusableActionDetector)).first,
    );
    fad.focusNode!.requestFocus();
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));

    expect(find.byType(TvPhotoTimelinePage), findsOneWidget);
    final tlTab = tester.widget(find.byKey(const ValueKey<String>('tab-photo-timeline')));
    expect((tlTab as dynamic).selected, isTrue);
    expect(FocusManager.instance.primaryFocus?.debugLabel, isNot('tv-tab-photo'));
  });
}