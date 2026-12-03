import 'dart:convert';
import 'dart:io';

import 'package:colanas_os/features/sync/sync_filter_dialog.dart';
import 'package:colanas_os/features/sync/sync_filter_rules.dart';
import 'package:colanas_os/features/sync/sync_fs.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

/// 过滤对话框的布局冒烟测试：两种模式在 1280×800 下都不能溢出。
///
/// 这个界面元素密（目录树 + 三态复选框 + 双栏文本规则 + 预览/测试），
/// 单靠 analyze 看不出 RenderFlex 溢出，必须真的铺一次。
///
/// 目录读写走假实现：`testWidgets` 跑在假时钟里，真 `dart:io` 的 Future
/// 不会在 `pump` 之间完成（会一直转圈），所以这里不碰真实磁盘。
class _FakeSyncFs extends Fake implements SyncFs {
  _FakeSyncFs({this.dirs = const <String, List<SyncDirNode>>{}});

  final Map<String, List<SyncDirNode>> dirs;

  @override
  bool get canSync => true;

  @override
  Future<List<SyncDirNode>> listDirs(String root, {int limit = 500}) async =>
      dirs[root] ?? const <SyncDirNode>[];

  @override
  Future<List<SyncLocalEntry>> scan(
    String root, {
    List<String> include = const <String>[],
    List<String> exclude = const <String>[],
    SyncFilterConfig filter = const SyncFilterConfig(),
    int limit = 0,
  }) async =>
      const <SyncLocalEntry>[
        SyncLocalEntry(path: 'a.tmp', size: 10, mtimeMs: 0),
        SyncLocalEntry(path: 'docs/readme.md', size: 100, mtimeMs: 0),
        SyncLocalEntry(path: 'node_modules/lib.js', size: 1000, mtimeMs: 0),
      ];
}

void main() {
  setUpAll(() {
    // 用真实中文文案铺页面：tr() 回退到键名时标签宽度和实际差很多，
    // 布局测试就失去意义（也容易误报溢出）。
    final file = File('../../packages/nas_core/lib/l10n/zh-CN.json');
    final json = jsonDecode(file.readAsStringSync()) as Map<String, dynamic>;
    final messages = (json['messages'] as Map)
        .map((k, v) => MapEntry(k.toString(), '$v'));
    I18n.instance.useForTest('zh-CN', messages);
  });

  Future<void> pumpDialog(
    WidgetTester tester, {
    required String localDir,
    SyncFs? fs,
  }) async {
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Builder(
            builder: (ctx) => Center(
              child: TextButton(
                onPressed: () => showSyncFilterDialog(
                  ctx,
                  localDir: localDir,
                  include: const <String>[],
                  exclude: defaultSyncExcludeRules(),
                  filter: const SyncFilterConfig(),
                  fs: fs,
                ),
                child: const Text('open'),
              ),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.text('open'));
    await tester.pump();
    // 假 fs 的 Future 在微任务里就完成，等两帧足够；
    // 不用 pumpAndSettle：加载态的转圈动画永远不会「停稳」。
    await tester.pump(const Duration(milliseconds: 50));
    await tester.pump(const Duration(milliseconds: 400));
    await tester.pump();
  }

  testWidgets('基础模式：目录树、快捷过滤、预览都能铺开', (tester) async {
    final fs = _FakeSyncFs(
      dirs: const <String, List<SyncDirNode>>{
        r'C:\sync': <SyncDirNode>[
          SyncDirNode(name: 'docs', path: 'docs'),
          SyncDirNode(name: '项目', path: '项目'),
        ],
      },
    );

    await pumpDialog(tester, localDir: r'C:\sync', fs: fs);

    expect(tester.takeException(), isNull);
    expect(find.text(tr('sync.filter.tree.title')), findsOneWidget);
    expect(find.text('docs'), findsOneWidget);
    expect(find.text('项目'), findsOneWidget);
    // 默认规则里有 *.tmp 与 node_modules/，预览要统计到 2 个文件
    final prefix = tr('sync.filter.preview.result').split('{').first;
    expect(find.textContaining(prefix), findsOneWidget);
  });

  testWidgets('高级模式：双栏规则与语法说明都能铺开', (tester) async {
    await pumpDialog(tester, localDir: '');

    await tester.tap(find.text(tr('sync.filter.mode.advanced')));
    await tester.pump();

    expect(tester.takeException(), isNull);
    expect(find.text(tr('sync.filter.include.title')), findsOneWidget);
    expect(find.text(tr('sync.filter.exclude.title')), findsOneWidget);
    expect(find.text(tr('sync.filter.syntax.priority')), findsOneWidget);
  });

  testWidgets('没有本地目录时给出提示而不是空白', (tester) async {
    await pumpDialog(tester, localDir: '');

    expect(tester.takeException(), isNull);
    expect(find.text(tr('sync.filter.tree.noDirHint')), findsOneWidget);
    expect(find.text(tr('sync.filter.preview.noDir')), findsOneWidget);
  });

  testWidgets('取消勾选目录后排除规则里出现根锚定路径', (tester) async {
    final fs = _FakeSyncFs(
      dirs: const <String, List<SyncDirNode>>{
        r'C:\sync': <SyncDirNode>[SyncDirNode(name: 'docs', path: 'docs')],
      },
    );

    await pumpDialog(tester, localDir: r'C:\sync', fs: fs);
    expect(tester.takeException(), isNull);

    final row = find.ancestor(
      of: find.text('docs'),
      matching: find.byType(InkWell),
    );
    await tester.tap(row.first);
    await tester.pump();

    expect(tester.takeException(), isNull);
    // 切到高级模式，排除规则里应该有 /docs/
    await tester.tap(find.text(tr('sync.filter.mode.advanced')));
    await tester.pump();
    expect(
      find.byWidgetPredicate(
        (w) => w is EditableText && w.controller.text.contains('/docs/'),
      ),
      findsOneWidget,
    );
  });
}
