import 'dart:convert';
import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:nas_core/nas_core.dart';

import 'package:colanas_os/features/settings/legal_dialog.dart';

Map<String, String> _loadZhMessages() {
  final data = jsonDecode(
    File('../../packages/nas_core/lib/l10n/zh-CN.json').readAsStringSync(),
  ) as Map<String, dynamic>;
  return (data['messages'] as Map<String, dynamic>).map(
    (k, v) => MapEntry(k, '$v'),
  );
}

void main() {
  setUpAll(() {
    I18n.instance.useForTest('zh-CN', _loadZhMessages());
  });

  testWidgets('关于页用户协议弹窗：两个页签可切换并可关闭', (tester) async {
    tester.view.devicePixelRatio = 1.0;
    tester.view.physicalSize = const Size(1200, 2000);
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Builder(
            builder: (context) => TextButton(
              onPressed: () => showLegalDialog(context),
              child: const Text('open-legal'),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.text('open-legal'));
    await tester.pumpAndSettle();

    expect(find.byType(LegalDialog), findsOneWidget);
    expect(find.text('用户协议与隐私政策'), findsOneWidget);
    expect(find.text('生效日期：2026年12月18日'), findsOneWidget);
    expect(find.textContaining('本协议是您与 ColaNasOs 项目'), findsOneWidget);

    await tester.tap(find.text('隐私政策'));
    await tester.pumpAndSettle();
    expect(find.textContaining('数据留在您自己的设备'), findsOneWidget);

    await tester.tap(find.text('关闭'));
    await tester.pumpAndSettle();
    expect(find.byType(LegalDialog), findsNothing);
  });
}