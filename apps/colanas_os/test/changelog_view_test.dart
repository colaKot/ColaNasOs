import 'dart:convert';
import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:nas_core/nas_core.dart';

import 'package:colanas_os/features/update/changelog_model.dart';
import 'package:colanas_os/features/update/changelog_view.dart';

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

  Widget host(Widget child) => MaterialApp(
        home: Scaffold(
          body: SingleChildScrollView(
            padding: const EdgeInsets.all(16),
            child: child,
          ),
        ),
      );

  testWidgets('更新日志默认折叠，点开后默认只展开最新版本', (tester) async {
    tester.view.devicePixelRatio = 1.0;
    tester.view.physicalSize = const Size(1200, 4000);
    addTearDown(tester.view.reset);

    // 版本与条目取自当前内置日志，避免每次发版（新增最新版本）就要改测试常量。
    final entries = builtinChangelog();
    final latest = entries[0];
    final older = entries[1];
    final latestSnippet = latest.changes.first.description.substring(0, 6);
    final olderSnippet = older.changes.first.description.substring(0, 6);

    await tester.pumpWidget(host(const ChangelogSection()));
    await tester.pumpAndSettle();

    expect(find.text('v${latest.version}'), findsNothing);
    await tester.tap(find.text('更新日志'));
    await tester.pumpAndSettle();

    expect(find.byType(ChangelogView), findsOneWidget);
    expect(find.text('v${latest.version}'), findsOneWidget);
    expect(find.text('v${older.version}'), findsOneWidget);
    expect(find.text('新版本'), findsOneWidget);
    // 最新版本展开：最新版的条目可见
    expect(find.textContaining(latestSnippet), findsOneWidget);
    // 旧版本默认折叠：旧一版的独有条目不可见
    expect(find.textContaining(olderSnippet), findsNothing);

    // 点旧一版标题行可展开
    await tester.tap(find.text('v${older.version}'));
    await tester.pumpAndSettle();
    expect(find.textContaining(olderSnippet), findsOneWidget);
  });

  testWidgets('分类筛选、取消筛选与展开/收起所有', (tester) async {
    tester.view.devicePixelRatio = 1.0;
    tester.view.physicalSize = const Size(1200, 4000);
    addTearDown(tester.view.reset);

    final entries = builtinChangelog('1.13.0');
    await tester.pumpWidget(host(ChangelogView(entries: entries)));
    await tester.pumpAndSettle();

    // 默认只展开最新
    expect(find.textContaining('Trip/Stop/Leg'), findsNothing);

    // 点「性能」筛选：只剩 1.12.0 与 1.9.0，且自动展开
    final perfPill = find.text('性能').first;
    await tester.tap(perfPill);
    await tester.pumpAndSettle();
    expect(find.text('v1.12.0'), findsOneWidget);
    expect(find.text('v1.9.0'), findsOneWidget);
    expect(find.text('v1.13.0'), findsNothing);
    expect(find.textContaining('避免 fs.watch 反复重扫'), findsOneWidget);

    // 再点一次取消筛选
    await tester.tap(find.text('性能').first);
    await tester.pumpAndSettle();
    expect(find.text('v1.13.0'), findsOneWidget);

    // 展开所有
    await tester.tap(find.text('展开所有'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Trip/Stop/Leg'), findsOneWidget);
    expect(find.textContaining('那年今日、记忆、动态照片'), findsOneWidget);

    // 收起所有
    await tester.tap(find.text('收起所有'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Trip/Stop/Leg'), findsNothing);
    expect(find.textContaining('家城市自动屏蔽'), findsNothing);
  });

  testWidgets('筛选结果为空显示提示', (tester) async {
    tester.view.devicePixelRatio = 1.0;
    tester.view.physicalSize = const Size(1200, 2000);
    addTearDown(tester.view.reset);

    final custom = normalizeChangelog([
      {
        'version': '2.0.0',
        'date': '2026-01-01',
        'changes': [
          ['feat', '新功能', '说明'],
        ],
      },
    ], currentVersion: '2.0.0');
    await tester.pumpWidget(host(ChangelogView(entries: custom)));
    await tester.pumpAndSettle();

    await tester.tap(find.text('破坏性变更'));
    await tester.pumpAndSettle();
    expect(find.text('该分类下暂无记录'), findsOneWidget);
  });
}