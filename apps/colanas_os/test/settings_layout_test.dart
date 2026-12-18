import 'dart:convert';
import 'dart:io';

import 'package:colanas_os/core/app_settings.dart';
import 'package:colanas_os/core/session.dart';
import 'package:colanas_os/shell/app_shell.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

/// 设置页的二级导航必须跟随 5 种布局：
/// - sideDouble：左侧 112px 紧凑二级栏（NasSubNav）
/// - singleSidebar：不再叠第二列，二级标签挂在 AppShell 的单列树形侧栏「设置」下（字号 14）
/// - sideFlyout：左上角菜单胶囊点开浮层
/// - topBar / dock：顶部横向胶囊（NasSubTabs）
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

  testWidgets('设置页在不同布局下的二级导航形态', (tester) async {
    tester.view.physicalSize = const Size(1600, 1000);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    for (final option in NasLayoutRegistry.options) {
      AppSettings.instance.layoutId.value = option.id;
      await tester.pumpWidget(const MaterialApp(home: AppShell()));
      await tester.pump();
      if (find.byType(AlertDialog).evaluate().isNotEmpty) {
        await tester.tap(find.byType(FilledButton).first);
        await tester.pump(const Duration(milliseconds: 32));
      }

      // 进设置
      final settingsApp = find.byKey(NasSideNav.keyOf('app', 'settings'));
      expect(settingsApp, findsOneWidget, reason: '${option.id} 找不到设置入口');
      await tester.ensureVisible(settingsApp);
      await tester.tap(settingsApp);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 32));
      expect(tester.takeException(), isNull, reason: '${option.id} 进设置异常');

      final appearanceKey = find.byKey(NasSideNav.keyOf('settings', 'appearance'));

      switch (option.id) {
        case 'sideDouble':
          expect(find.byType(NasSubNav), findsOneWidget);
          expect(appearanceKey, findsOneWidget);
        case 'singleSidebar':
          // 单列树形：二级标签在 AppShell 的 TreeSidebar 里，设置页自己不再画 NasSubNav
          expect(find.byType(NasSubNav), findsNothing,
              reason: 'singleSidebar 设置页不应再叠第二列');
          expect(appearanceKey, findsOneWidget);
          final t = tester.widget<Text>(
            find.descendant(of: appearanceKey, matching: find.byType(Text)),
          );
          expect(t.style?.fontSize, 14, reason: 'singleSidebar 二级字号应为 14');
        case 'sideFlyout':
          // 浮动二级：初始无二级项，点开菜单胶囊才出现
          expect(appearanceKey, findsNothing);
          final menuBtn = find.byIcon(Icons.menu);
          expect(menuBtn, findsOneWidget, reason: 'sideFlyout 设置页应有菜单按钮');
          await tester.tap(menuBtn);
          await tester.pump();
          expect(appearanceKey, findsOneWidget, reason: 'sideFlyout 浮层应列出设置标签');
        case 'topBar':
        case 'dock':
          expect(find.byType(NasSubTabs), findsOneWidget);
          expect(appearanceKey, findsOneWidget);
      }

      // 切到「外观」验证页面内容出来
      await tester.ensureVisible(appearanceKey);
      await tester.tap(appearanceKey, warnIfMissed: false);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 32));
      expect(tester.takeException(), isNull, reason: '${option.id} 切外观异常');
      expect(find.text('布局'), findsOneWidget,
          reason: '${option.id} 切到外观后应显示布局画廊');

      await tester.pump(const Duration(seconds: 7));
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