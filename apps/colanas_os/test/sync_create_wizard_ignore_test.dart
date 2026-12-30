import 'dart:convert';
import 'dart:io';

import 'package:colanas_os/core/session.dart';
import 'package:colanas_os/features/sync/sync_create_wizard.dart';
import 'package:colanas_os/features/sync/sync_fs.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

class _FakeWizardFs extends Fake implements SyncFs {
  _FakeWizardFs(this.files);

  final Map<String, String> files;

  @override
  bool get canSync => true;

  @override
  Future<String?> readTextFile(String absPath, {int maxBytes = 262144}) async =>
      files[absPath];

  @override
  Future<String?> svnIgnoreProperty(String rootDir) async => null;

  @override
  Future<List<SyncLocalEntry>> scan(
    String root, {
    List<String> include = const <String>[],
    List<String> exclude = const <String>[],
    SyncFilterConfig filter = const SyncFilterConfig(),
    int limit = 0,
  }) async =>
      const <SyncLocalEntry>[];

  @override
  Future<List<SyncDirNode>> listDirs(String root, {int limit = 500}) async =>
      const <SyncDirNode>[];
}

class _FakeSaveTransport implements Transport {
  Map<String, dynamic>? savedBody;

  ApiResponse _ok(Object payload) => ApiResponse(
        statusCode: 200,
        body: utf8.encode(jsonEncode(payload)),
        headers: const {'content-type': 'application/json'},
      );

  @override
  Future<ApiResponse> send(
    String method,
    Uri url, {
    Map<String, String>? headers,
    List<int>? body,
  }) async {
    final path = url.path;
    if (path.endsWith('/sync/probe')) {
      return _ok(<String, dynamic>{
        'allowed': true,
        'exists': true,
        'writable': true,
      });
    }
    if (path.endsWith('/sync/tasks/upsert') && method == 'POST') {
      final decoded = jsonDecode(utf8.decode(body!)) as Map<String, dynamic>;
      savedBody = decoded;
      return _ok(decoded);
    }
    return _ok(<String, dynamic>{});
  }

  @override
  void close() {}
}

void main() {
  setUpAll(() {
    final file = File('../../packages/nas_core/lib/l10n/zh-CN.json');
    final json = jsonDecode(file.readAsStringSync()) as Map<String, dynamic>;
    final messages = (json['messages'] as Map)
        .map((k, v) => MapEntry(k.toString(), '$v'));
    I18n.instance.useForTest('zh-CN', messages);
  });

  Future<void> openFilterStep(
    WidgetTester tester,
    SyncFs fs, {
    Future<String?> Function(String absPath)? remoteIgnoreReader,
  }) async {
    tester.view.physicalSize = const Size(1440, 1000);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SyncCreateWizard(
            fs: fs,
            remoteIgnoreReader: remoteIgnoreReader,
          ),
        ),
      ),
    );
    await tester.pump();
    await tester.tap(find.text(tr('sync.wizard.next')));
    await tester.pump();
    await tester.enterText(
      find.byWidgetPredicate(
        (w) =>
            w is TextField &&
            w.decoration?.labelText == tr('sync.wizard.name'),
      ),
      'repo',
    );
    await tester.tap(find.text(tr('sync.wizard.next')));
    await tester.pump();
  }

  Finder localDirField() => find.byWidgetPredicate(
        (w) =>
            w is TextField &&
            w.decoration?.labelText == tr('sync.filter.tree.local'),
      );

  Finder remoteDirField() => find.byWidgetPredicate(
        (w) =>
            w is TextField &&
            w.decoration?.labelText == tr('sync.filter.tree.remote'),
      );

  Future<void> enterLocalDir(WidgetTester tester, String dir) async {
    await tester.enterText(localDirField(), dir);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 700));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
  }

  Future<void> enterRemoteDir(WidgetTester tester, String dir) async {
    await tester.enterText(remoteDirField(), dir);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 700));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
  }

  Finder ruleEditorsContaining(String text) => find.byWidgetPredicate(
        (w) => w is EditableText && w.controller.text.contains(text),
      );

  testWidgets('输入本地目录后自动导入 .gitignore、镜像到远端并可撤销', (tester) async {
    final fs = _FakeWizardFs(<String, String>{
      r'C:\repo/.gitignore': 'gen_dir/\n*.tmp2\n/secret/\n',
    });
    await openFilterStep(tester, fs);
    await enterLocalDir(tester, r'C:\repo');

    expect(
      find.textContaining(
        tr('sync.ignore.imported', {
          'sources': '.gitignore',
          'count': '3',
        }),
      ),
      findsOneWidget,
    );
    expect(find.text(tr('sync.ignore.reimport')), findsOneWidget);
    expect(find.text(tr('sync.ignore.undo')), findsOneWidget);

    await tester.tap(find.text(tr('sync.filter.mode.advanced')));
    await tester.pump();
    // 本地与远端各一份规则（镜像）
    expect(ruleEditorsContaining('gen_dir/'), findsNWidgets(2));
    expect(ruleEditorsContaining('/secret/'), findsNWidgets(2));

    await tester.tap(find.text(tr('sync.ignore.undo')));
    await tester.pump();
    expect(
      find.textContaining(
        tr('sync.ignore.imported', {
          'sources': '.gitignore',
          'count': '3',
        }),
      ),
      findsNothing,
    );
    expect(ruleEditorsContaining('gen_dir/'), findsNothing);
    expect(ruleEditorsContaining('/secret/'), findsNothing);
  });

  testWidgets('忽略文件里的规则全部与默认规则重复时不误报未发现', (tester) async {
    final fs = _FakeWizardFs(<String, String>{
      r'C:\repo/.gitignore': 'node_modules/\n',
    });
    await openFilterStep(tester, fs);
    await enterLocalDir(tester, r'C:\repo');

    expect(
      find.textContaining(
        tr('sync.ignore.duplicates', {'count': '1'}),
      ),
      findsOneWidget,
    );
    expect(find.text(tr('sync.ignore.none')), findsNothing);
  });

  testWidgets('刚输入目录就点保存也会等待忽略文件导入后落库', (tester) async {
    final transport = _FakeSaveTransport();
    final oldClient = ApiSession.instance.client;
    ApiSession.instance.client = ApiClient(
      baseUrl: 'http://127.0.0.1:9',
      transport: transport,
      tokenProvider: () async => 'test-token',
    );
    addTearDown(() => ApiSession.instance.client = oldClient);

    final fs = _FakeWizardFs(<String, String>{
      r'C:\repo/.gitignore': 'gen_dir/\n*.tmp2\n/secret/\n',
    });
    await openFilterStep(tester, fs);
    // 过滤步骤直接下一步 → 版本控制 → 目录步骤
    await tester.tap(find.text(tr('sync.wizard.next')));
    await tester.pump();
    await tester.tap(find.text(tr('sync.wizard.next')));
    await tester.pump();

    await tester.enterText(
      find.byWidgetPredicate(
        (w) =>
            w is TextField &&
            w.decoration?.labelText == tr('sync.localDir'),
      ),
      r'C:\repo',
    );
    await tester.enterText(
      find.byWidgetPredicate(
        (w) =>
            w is TextField &&
            w.decoration?.labelText == tr('sync.remoteDir'),
      ),
      'G:/nas/repo',
    );
    await tester.pump();
    // 不等 600ms 去抖，立刻保存
    await tester.tap(find.text(tr('common.save')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    final saved = transport.savedBody;
    expect(saved, isNotNull);
    final exclude = (saved!['exclude'] as List).cast<String>();
    expect(exclude, contains('gen_dir/'));
    expect(exclude, contains('/secret/'));
    expect(exclude.where((e) => !e.startsWith('#')).length, lessThanOrEqualTo(100));
  });

  testWidgets('本地没有忽略文件时读取远端根目录 .gitignore 并镜像到两端', (tester) async {
    final fs = _FakeWizardFs(const <String, String>{});
    await openFilterStep(
      tester,
      fs,
      remoteIgnoreReader: (p) async => p == 'G:/work/ColaNasOs/.gitignore'
          ? 'gen_dir/\n/secret/\n'
          : null,
    );
    await enterLocalDir(tester, r'C:\empty');
    await enterRemoteDir(tester, 'G:/work/ColaNasOs');

    expect(
      find.textContaining(
        tr('sync.ignore.imported', {
          'sources': '远端 .gitignore',
          'count': '2',
        }),
      ),
      findsOneWidget,
    );
    await tester.tap(find.text(tr('sync.filter.mode.advanced')));
    await tester.pump();
    expect(ruleEditorsContaining('gen_dir/'), findsNWidgets(2));
    expect(ruleEditorsContaining('/secret/'), findsNWidgets(2));
  });

  testWidgets('远端根目录刚输入就点保存也会等待远端忽略文件导入', (tester) async {
    final transport = _FakeSaveTransport();
    final oldClient = ApiSession.instance.client;
    ApiSession.instance.client = ApiClient(
      baseUrl: 'http://127.0.0.1:9',
      transport: transport,
      tokenProvider: () async => 'test-token',
    );
    addTearDown(() => ApiSession.instance.client = oldClient);

    final fs = _FakeWizardFs(const <String, String>{});
    await openFilterStep(
      tester,
      fs,
      remoteIgnoreReader: (p) async => p == 'G:/work/ColaNasOs/.gitignore'
          ? '/Rust/target/\n*.tmp2\n'
          : null,
    );
    await tester.tap(find.text(tr('sync.wizard.next')));
    await tester.pump();
    await tester.tap(find.text(tr('sync.wizard.next')));
    await tester.pump();

    await tester.enterText(
      find.byWidgetPredicate(
        (w) =>
            w is TextField &&
            w.decoration?.labelText == tr('sync.localDir'),
      ),
      r'C:\empty',
    );
    await tester.enterText(
      find.byWidgetPredicate(
        (w) =>
            w is TextField &&
            w.decoration?.labelText == tr('sync.remoteDir'),
      ),
      'G:/work/ColaNasOs',
    );
    await tester.pump();
    await tester.tap(find.text(tr('common.save')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    final saved = transport.savedBody;
    expect(saved, isNotNull);
    final exclude = (saved!['exclude'] as List).cast<String>();
    final excludeRemote = (saved['excludeRemote'] as List).cast<String>();
    expect(exclude, contains('/Rust/target/'));
    expect(excludeRemote, contains('/Rust/target/'));
    expect(exclude, contains('*.tmp2'));
  });

  testWidgets('更换目录时移除上一次自动导入的规则并导入新目录', (tester) async {
    final fs = _FakeWizardFs(<String, String>{
      r'C:\a/.gitignore': 'old_dir/\n',
      r'C:\b/.gitignore': 'new_dir/\n',
    });
    await openFilterStep(tester, fs);
    await enterLocalDir(tester, r'C:\a');
    await tester.tap(find.text(tr('sync.filter.mode.advanced')));
    await tester.pump();
    expect(ruleEditorsContaining('old_dir/'), findsNWidgets(2));

    await enterLocalDir(tester, r'C:\b');
    expect(ruleEditorsContaining('old_dir/'), findsNothing);
    expect(ruleEditorsContaining('new_dir/'), findsNWidgets(2));
  });
}
