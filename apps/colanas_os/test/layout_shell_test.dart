import 'dart:convert';
import 'dart:io';

import 'package:colanas_os/core/app_settings.dart';
import 'package:colanas_os/core/session.dart';
import 'package:colanas_os/shell/app_shell.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

/// 5 种布局外壳（sideDouble / topBar / sideFlyout / singleSidebar / dock）的冒烟：
/// 每种布局都能用真实 AppShell 渲染「工作台 → 相册」，一级入口与二级入口都按
/// `nav:<scope>/<id>` 稳定 key 找得到，切换不抛异常。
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

  testWidgets('5 种布局都能渲染并切到相册，一级/二级入口可达', (tester) async {
    tester.view.physicalSize = const Size(1600, 1000);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    for (final option in NasLayoutRegistry.options) {
      AppSettings.instance.layoutId.value = option.id;
      await tester.pumpWidget(const MaterialApp(home: AppShell()));
      await tester.pump();
      // 首启引导弹窗会挡住点击：有就点掉
      if (find.byType(AlertDialog).evaluate().isNotEmpty) {
        await tester.tap(find.byType(FilledButton).first);
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 32));
      }
      expect(tester.takeException(), isNull, reason: '${option.id} 首屏渲染异常');

      // 一级入口：相册
      final appFinder = find.byKey(NasSideNav.keyOf('app', 'photo'));
      expect(appFinder, findsOneWidget, reason: '${option.id} 找不到一级入口 photo');
      await tester.ensureVisible(appFinder);
      await tester.tap(appFinder);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 32));
      expect(tester.takeException(), isNull, reason: '${option.id} 切到相册抛异常');

      // sideFlyout：二级菜单要先点「菜单」按钮才浮出
      if (option.id == 'sideFlyout') {
        final menuBtn = find.byIcon(Icons.menu);
        expect(menuBtn, findsOneWidget, reason: 'sideFlyout 找不到菜单按钮');
        await tester.tap(menuBtn);
        await tester.pump();
      }
      expect(
        find.byKey(NasSideNav.keyOf('photo', 'timeline')),
        findsOneWidget,
        reason: '${option.id} 找不到二级入口 timeline',
      );
      expect(tester.takeException(), isNull, reason: '${option.id} 二级菜单异常');

      // 卸载整棵树，让页面 dispose（避免 pending timer）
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