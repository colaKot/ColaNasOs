import 'dart:convert';
import 'dart:io';

import 'package:colanas_os/core/app_settings.dart';
import 'package:colanas_os/core/session.dart';
import 'package:colanas_os/features/settings/settings_page.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

/// 设置 → 外观页回归（2026-12-18 改版）：
/// 顶部一条「底色 / 配色 / 字体 / 语言」胶囊行，下面依次是布局画廊与风格画廊；
/// 窄窗口（约 820 内容宽）下也不能溢出。
void main() {
  setUpAll(_loadZh);

  setUp(() {
    ApiSession.instance.baseUrl = 'http://127.0.0.1:9';
    ApiSession.instance.isAdminFromServer = true;
  });

  tearDown(() {
    ApiSession.instance.isAdminFromServer = false;
    AppSettings.instance.layoutId.value = NasLayoutRegistry.defaultId;
  });

  testWidgets('顶部偏好行在布局/风格上方，窄屏不溢出', (tester) async {
    for (final width in [1000.0, 1440.0]) {
      tester.view.physicalSize = Size(width, 900);
      tester.view.devicePixelRatio = 1.0;
      AppSettings.instance.layoutId.value = NasLayoutRegistry.defaultId;

      await tester.pumpWidget(
        MaterialApp(
          key: ValueKey('w-$width'),
          theme: NasTheme.styled(styleId: 'soda'),
          home: const Scaffold(body: SettingsPage()),
        ),
      );
      await tester.pump();
      if (find.byType(AlertDialog).evaluate().isNotEmpty) {
        await tester.tap(find.byType(FilledButton).first);
        await tester.pump(const Duration(milliseconds: 32));
      }

      // 进入「外观」分组
      final appearance = find.byKey(NasSideNav.keyOf('settings', 'appearance'));
      expect(appearance, findsOneWidget);
      await tester.tap(appearance);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 32));
      expect(tester.takeException(), isNull, reason: '$width 外观页渲染异常');

      final modeLabel = find.text('底色模式');
      final fontLabel = find.text('界面字体');
      final layoutTitle = find.text('布局');
      final styleTitle = find.text('界面风格');
      expect(modeLabel, findsOneWidget);
      expect(fontLabel, findsOneWidget);
      expect(layoutTitle, findsOneWidget);
      expect(styleTitle, findsOneWidget);

      // 顶部偏好行（底色 / 字体）位于布局、风格画廊之上
      final yMode = tester.getTopLeft(modeLabel).dy;
      final yLayout = tester.getTopLeft(layoutTitle).dy;
      final yStyle = tester.getTopLeft(styleTitle).dy;
      expect(yMode, lessThan(yLayout), reason: '$width 偏好行应在布局之上');
      expect(yLayout, lessThan(yStyle), reason: '$width 布局应在风格之上');

      // 偏好行所有胶囊都在同一行（dy 相同）
      final yScheme = tester.getTopLeft(find.text('配色')).dy;
      final yLang = tester.getTopLeft(find.text('语言')).dy;
      expect(yScheme, yMode, reason: '$width 配色胶囊应和底色同一行');
      expect(yLang, yMode, reason: '$width 语言胶囊应和底色同一行');

      await tester.pump(const Duration(seconds: 2));
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump();
    }
  });
}

void _loadZh() {
  final file = File('../../packages/nas_core/lib/l10n/zh-CN.json');
  final json = jsonDecode(file.readAsStringSync()) as Map<String, dynamic>;
  final messages = (json['messages'] as Map).map(
    (k, v) => MapEntry(k.toString(), '$v'),
  );
  I18n.instance.useForTest('zh-CN', messages);
}