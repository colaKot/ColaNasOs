import 'dart:convert';
import 'dart:io';

import 'package:colanas_os/features/sync/sync_filter_editor.dart';
import 'package:colanas_os/features/sync/sync_filter_rules.dart';
import 'package:colanas_os/features/sync/sync_fs.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

/// 过滤编辑器的布局冒烟测试：两棵树 + 双端规则在 1280×800 下都不能溢出。
///
/// 这个界面元素密（两棵目录树 + 三态复选框 + 四块文本规则 + 双端预览/测试），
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

/// 假的远端目录：只按「父路径 → 子文件夹名」返回，不发请求
class _FakeRemote extends SyncRemoteAccess {
  _FakeRemote({this.dirs = const <String, List<String>>{}});

  final Map<String, List<String>> dirs;
  int previews = 0;

  @override
  Future<List<String>> listDirs(String absPath) async =>
      dirs[absPath] ?? const <String>[];

  @override
  Future<Map<String, dynamic>> preview({
    required String remoteDir,
    required List<String> include,
    required List<String> exclude,
    required SyncFilterConfig filter,
  }) async {
    previews += 1;
    return <String, dynamic>{
      'files': 2,
      'bytes': 2048,
      'totalFiles': 10,
      'totalBytes': 10240,
      'truncated': false,
    };
  }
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
    String remoteDir = '',
    List<String> exclude = const <String>[],
    List<String>? excludeRemote,
    SyncFs? fs,
    SyncRemoteAccess? remote,
    double height = 620,
  }) async {
    tester.view.physicalSize = const Size(1440, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Center(
            child: SizedBox(
              width: 1040,
              height: height,
              child: SyncFilterEditor(
                localDir: localDir,
                remoteDir: remoteDir,
                include: const <String>[],
                exclude: exclude.isEmpty ? defaultSyncExcludeRules() : exclude,
                excludeRemote: excludeRemote ?? const <String>[],
                filter: const SyncFilterConfig(),
                fs: fs,
                remote: remote,
              ),
            ),
          ),
        ),
      ),
    );
    await tester.pump();
    // 假 fs 的 Future 在微任务里就完成，等两帧足够；
    // 不用 pumpAndSettle：加载态的转圈动画永远不会「停稳」。
    await tester.pump(const Duration(milliseconds: 50));
    await tester.pump(const Duration(milliseconds: 400));
    await tester.pump();
  }

  testWidgets('基础模式：本地/远端两棵树、快捷过滤、双端预览都能铺开', (tester) async {
    final fs = _FakeSyncFs(
      dirs: const <String, List<SyncDirNode>>{
        r'C:\sync': <SyncDirNode>[
          SyncDirNode(name: 'docs', path: 'docs'),
          SyncDirNode(name: '项目', path: '项目'),
        ],
      },
    );
    final remote = _FakeRemote(dirs: const <String, List<String>>{
      '/nas': <String>['Photos', 'Music'],
    });

    await pumpDialog(
      tester,
      localDir: r'C:\sync',
      remoteDir: '/nas',
      fs: fs,
      remote: remote,
    );

    expect(tester.takeException(), isNull);
    expect(find.text(tr('sync.filter.tree.local')), findsOneWidget);
    expect(find.text(tr('sync.filter.tree.remote')), findsOneWidget);
    expect(find.text('docs'), findsOneWidget);
    expect(find.text('项目'), findsOneWidget);
    expect(find.text('Photos'), findsOneWidget);
    expect(find.text('Music'), findsOneWidget);
    // 默认规则里有 *.tmp 与 node_modules/，两端的预览都要统计到 2 个文件
    final prefix = tr('sync.filter.preview.result').split('{').first;
    expect(find.textContaining(prefix), findsNWidgets(2));
    expect(remote.previews, greaterThan(0));
  });

  testWidgets('高级模式：双端规则与语法说明都能铺开', (tester) async {
    await pumpDialog(tester, localDir: '');

    await tester.tap(find.text(tr('sync.filter.mode.advanced')));
    await tester.pump();

    expect(tester.takeException(), isNull);
    expect(find.text(tr('sync.filter.localRules')), findsOneWidget);
    expect(find.text(tr('sync.filter.remoteRules')), findsOneWidget);
    expect(find.text(tr('sync.filter.include.title')), findsNWidgets(2));
    expect(find.text(tr('sync.filter.exclude.title')), findsNWidgets(2));
    expect(find.text(tr('sync.filter.syntax.priority')), findsOneWidget);
  });

  testWidgets('没有本地目录时给出提示而不是空白', (tester) async {
    await pumpDialog(tester, localDir: '');

    expect(tester.takeException(), isNull);
    expect(find.text(tr('sync.filter.tree.noDirHint')), findsOneWidget);
    expect(find.textContaining(tr('sync.filter.preview.noDir')), findsOneWidget);
    // 两头都没选目录时，远端那份提示也在
    expect(find.text(tr('sync.filter.tree.noRemoteHint')), findsOneWidget);
  });

  testWidgets('取消勾选本地目录后，只有本地排除规则里出现根锚定路径', (tester) async {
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
    // 切到高级模式，只有本地那份排除规则里有 /docs/
    await tester.tap(find.text(tr('sync.filter.mode.advanced')));
    await tester.pump();
    expect(
      find.byWidgetPredicate(
        (w) => w is EditableText && w.controller.text.contains('/docs/'),
      ),
      findsOneWidget,
    );
  });

  testWidgets('取消勾选远端目录只改远端规则', (tester) async {
    final remote = _FakeRemote(dirs: const <String, List<String>>{
      '/nas': <String>['Photos'],
    });

    await pumpDialog(tester, localDir: '', remoteDir: '/nas', remote: remote);
    expect(tester.takeException(), isNull);

    final row = find.ancestor(
      of: find.text('Photos'),
      matching: find.byType(InkWell),
    );
    await tester.tap(row.first);
    await tester.pump();

    await tester.tap(find.text(tr('sync.filter.mode.advanced')));
    await tester.pump();
    expect(tester.takeException(), isNull);
    expect(
      find.byWidgetPredicate(
        (w) => w is EditableText && w.controller.text.contains('/Photos/'),
      ),
      findsOneWidget,
    );
  });

  testWidgets('同步两端规则：本地那份会抄到远端', (tester) async {
    await pumpDialog(
      tester,
      localDir: '',
      exclude: const <String>['/docs/'],
      excludeRemote: const <String>['/music/'],
    );

    await tester.tap(find.text(tr('sync.filter.syncBoth')));
    await tester.pump();

    await tester.tap(find.text(tr('sync.filter.mode.advanced')));
    await tester.pump();
    expect(tester.takeException(), isNull);
    // 两份排除规则都变成 /docs/
    expect(
      find.byWidgetPredicate(
        (w) => w is EditableText && w.controller.text.contains('/docs/'),
      ),
      findsNWidgets(2),
    );
    expect(
      find.byWidgetPredicate(
        (w) => w is EditableText && w.controller.text.contains('/music/'),
      ),
      findsNothing,
    );
  });

  testWidgets('向导里的 540 高也放得下：两种模式都不溢出', (tester) async {
    final fs = _FakeSyncFs(
      dirs: const <String, List<SyncDirNode>>{
        r'C:\sync': <SyncDirNode>[SyncDirNode(name: 'docs', path: 'docs')],
      },
    );
    final remote = _FakeRemote(dirs: const <String, List<String>>{
      '/nas': <String>['Photos'],
    });
    await pumpDialog(
      tester,
      localDir: r'C:\sync',
      remoteDir: '/nas',
      fs: fs,
      remote: remote,
      height: 540,
    );
    expect(tester.takeException(), isNull);

    await tester.tap(find.text(tr('sync.filter.mode.advanced')));
    await tester.pump();
    expect(tester.takeException(), isNull);
  });

  testWidgets('父级外部更新 exclude 后，测试匹配与规则文本框同步刷新', (tester) async {
    tester.view.physicalSize = const Size(1440, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    late StateSetter setHost;
    var exclude = <String>['*.log'];
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Center(
            child: SizedBox(
              width: 1040,
              height: 620,
              child: StatefulBuilder(
                builder: (context, setState) {
                  setHost = setState;
                  return SyncFilterEditor(
                    localDir: '',
                    include: const <String>[],
                    exclude: exclude,
                    filter: const SyncFilterConfig(),
                  );
                },
              ),
            ),
          ),
        ),
      ),
    );
    await tester.pump();

    await tester.tap(find.text(tr('sync.filter.mode.advanced')));
    await tester.pump();
    final testField = find.byWidgetPredicate(
      (w) =>
          w is TextField &&
          w.decoration?.labelText == tr('sync.filter.test.label'),
    );
    await tester.enterText(testField, 'dist/a.js');
    await tester.pump();
    expect(find.textContaining(tr('sync.filter.test.synced')), findsOneWidget);

    setHost(() {
      exclude = <String>['*.log', '/dist/'];
    });
    await tester.pump();

    expect(
      find.textContaining(tr('sync.filter.test.excluded')),
      findsOneWidget,
    );
    expect(
      find.byWidgetPredicate(
        (w) => w is EditableText && w.controller.text.contains('/dist/'),
      ),
      findsWidgets,
    );
  });

  testWidgets('辅助过滤是独立弹窗，内容不铺在规则框外面', (tester) async {    await pumpDialog(tester, localDir: '');

    await tester.tap(find.text(tr('sync.filter.mode.advanced')));
    await tester.pump();

    await tester.tap(find.text(tr('sync.filter.aux.open')));
    await tester.pumpAndSettle();

    expect(tester.takeException(), isNull);
    expect(find.byType(AlertDialog), findsOneWidget);
    expect(find.text(tr('sync.filter.aux.title')), findsOneWidget);
    expect(find.text(tr('sync.wizard.filterHidden')), findsOneWidget);
  });
}
