import 'package:colanas_os/features/sync/sync_filter_rules.dart';
import 'package:colanas_os/features/sync/sync_fs.dart';
import 'package:colanas_os/features/sync/sync_ignore_import.dart';
import 'package:flutter_test/flutter_test.dart';

class _FakeIgnoreFs extends Fake implements SyncFs {
  _FakeIgnoreFs({
    this.files = const <String, String>{},
    this.svn = '',
    this.canSync = true,
  });

  final Map<String, String> files;
  final String svn;
  @override
  final bool canSync;
  int readCalls = 0;
  int svnCalls = 0;
  @override
  Future<String?> readTextFile(String absPath, {int maxBytes = 262144}) async {
    readCalls += 1;
    return files[absPath];
  }

  @override
  Future<String?> svnIgnoreProperty(String rootDir) async {
    svnCalls += 1;
    return svn.trim().isEmpty ? null : svn;
  }
}

void main() {
  group('parseGitignoreText', () {
    test('注释/空行/根锚定/取反/转义/不支持行', () {
      final git = parseGitignoreText(
        '\uFEFF# comment\r\nnode_modules/\n*.log\n/src/gen\nsrc/generated\n'
        '!dist/keep\n**/cache\ndist/**\n\\#recycle\n[abc].log\n'
        'foo\\ bar\n../x\n',
      );
      expect(git.rules, [
        'node_modules/',
        '*.log',
        '/src/gen',
        '/src/generated',
        '!/dist/keep',
        '/**/cache',
        '/dist/**',
        r'\#recycle',
      ]);
      expect(git.skipped, ['[abc].log', r'foo\ bar', '../x']);
    });

    test('空文本与纯注释没有规则', () {
      expect(parseGitignoreText('\n# only comment\n   \n').rules, isEmpty);
    });

    test('超长规则进入 skipped', () {
      final long = '${'a' * (kSyncRuleMaxLength + 5)}/';
      final git = parseGitignoreText('$long\nkeep/');
      expect(git.rules, ['keep/']);
      expect(git.skipped, [long]);
    });
  });

  group('parseSvnIgnoreText', () {
    test('根目录子项锚定，跳过路径/取反/字符类', () {
      final svn = parseSvnIgnoreText(
        '# c\n*.tmp\nbin\nbuild/\n!literal\nsub/file\n[ab].log\n',
      );
      expect(svn.rules, ['/*.tmp', '/bin', '/build']);
      expect(svn.skipped, ['!literal', 'sub/file', '[ab].log']);
    });
  });

  group('mergeImportedRules', () {
    SyncIgnoreImportResult gitWith(List<String> rules, {List<String> skipped = const []}) =>
        SyncIgnoreImportResult(sources: [
          SyncIgnoreSource(
            id: 'gitignore',
            label: '.gitignore',
            rules: rules,
            skipped: skipped,
          ),
        ]);

    test('镜像到远端、去重默认规则并写来源注释头', () {
      final import = gitWith(
        <String>['node_modules/', 'build/', '!build/keep', '/gen/'],
        skipped: <String>['[a].log'],
      );
      final m = mergeImportedRules(
        exclude: <String>['node_modules/', 'dist/'],
        excludeRemote: <String>['node_modules/', 'dist/'],
        import: import,
      );
      expect(m.mirrored, isTrue);
      expect(m.exclude, <String>[
        'node_modules/',
        'dist/',
        '# ===== .gitignore =====',
        'build/',
        '!build/keep',
        '/gen/',
      ]);
      expect(m.excludeRemote, m.exclude);
      expect(m.addedLocal, <String>[
        '# ===== .gitignore =====',
        'build/',
        '!build/keep',
        '/gen/',
      ]);
      expect(m.addedRemote, m.addedLocal);
      expect(m.addedRuleCount, 3);
      expect(m.duplicateCount, 1);
      expect(m.overflowCount, 0);
      expect(m.skipped, <String>['[a].log']);
      expect(m.sourceLabels, <String>['.gitignore']);
    });

    test('远端已定制时只改本地', () {
      final m = mergeImportedRules(
        exclude: <String>['dist/'],
        excludeRemote: <String>['*.bak'],
        import: gitWith(<String>['build/']),
      );
      expect(m.mirrored, isFalse);
      expect(m.exclude, <String>['dist/', '# ===== .gitignore =====', 'build/']);
      expect(m.excludeRemote, <String>['*.bak']);
      expect(m.addedRemote, isEmpty);
    });

    test('100 条上限（含注释头）只放得下头 + 1 条规则', () {
      final existing = List<String>.generate(98, (i) => 'r$i/');
      final m = mergeImportedRules(
        exclude: existing,
        excludeRemote: existing,
        import: gitWith(<String>['a/', 'b/', 'c/']),
      );
      expect(m.exclude.length, kSyncRuleMaxCount);
      expect(m.exclude.sublist(98), <String>['# ===== .gitignore =====', 'a/']);
      expect(m.addedRuleCount, 1);
      expect(m.overflowCount, 2);
    });

    test('取反顺序：导入正向规则会替换同目标取反，保留不同目标的取反', () {
      final m = mergeImportedRules(
        exclude: <String>['!foo/', 'dist/'],
        excludeRemote: <String>['!foo/', 'dist/'],
        import: gitWith(<String>['foo/', '!dist/keep']),
      );
      expect(m.exclude, <String>[
        'dist/',
        '# ===== .gitignore =====',
        'foo/',
        '!dist/keep',
      ]);
    });

    test('全部重复时不写注释头', () {
      final m = mergeImportedRules(
        exclude: <String>['dist/'],
        excludeRemote: <String>['dist/'],
        import: gitWith(<String>['dist/']),
      );
      expect(m.exclude, <String>['dist/']);
      expect(m.addedLocal, isEmpty);
      expect(m.duplicateCount, 1);
      expect(m.sourceLabels, isEmpty);
    });

    test('toRemote 写入下载侧，两侧一致时镜像到上传侧', () {
      final m = mergeImportedRules(
        exclude: <String>['node_modules/', 'dist/'],
        excludeRemote: <String>['node_modules/', 'dist/'],
        import: gitWith(<String>['/Rust/target/', '*.tmp2']),
        toRemote: true,
      );
      expect(m.mirrored, isTrue);
      expect(m.exclude, <String>[
        'node_modules/',
        'dist/',
        '# ===== .gitignore =====',
        '/Rust/target/',
        '*.tmp2',
      ]);
      expect(m.excludeRemote, m.exclude);
      expect(m.addedLocal, m.addedRemote);
      expect(m.addedRemote, contains('/Rust/target/'));
    });

    test('toRemote 本地已定制时只写下载侧', () {
      final m = mergeImportedRules(
        exclude: <String>['dist/', 'custom.md'],
        excludeRemote: <String>['dist/'],
        import: gitWith(<String>['/Rust/target/']),
        toRemote: true,
      );
      expect(m.mirrored, isFalse);
      expect(m.exclude, <String>['dist/', 'custom.md']);
      expect(m.excludeRemote, <String>[
        'dist/',
        '# ===== .gitignore =====',
        '/Rust/target/',
      ]);
      expect(m.addedLocal, isEmpty);
      expect(m.addedRemote, isNotEmpty);
    });
  });

  group('readRemoteSyncIgnoreRules', () {
    test('读取远端根目录 .gitignore / .svnignore 并带远端来源标签', () async {
      final reads = <String>[];
      final res = await readRemoteSyncIgnoreRules((p) async {
        reads.add(p);
        if (p == 'G:/work/ColaNasOs/.gitignore') {
          return 'Rust/target/\nnode_modules/\n[bad].log\n';
        }
        if (p == 'G:/work/ColaNasOs/.svnignore') return '*.tmp\n';
        return null;
      }, 'G:/work/ColaNasOs/');
      expect(reads, [
        'G:/work/ColaNasOs/.gitignore',
        'G:/work/ColaNasOs/.svnignore',
      ]);
      expect(res.sources.map((s) => s.id).toList(), [
        'remote_gitignore',
        'remote_svnignore',
      ]);
      expect(res.sources.first.label, '远端 .gitignore');
      expect(res.sources.first.rules, contains('/Rust/target/'));
      expect(res.sources.first.skipped, <String>['[bad].log']);
      expect(res.sources[1].rules, <String>['/*.tmp']);
    });

    test('远端目录为空时不发读取请求', () async {
      var called = 0;
      final res = await readRemoteSyncIgnoreRules((p) async {
        called += 1;
        return null;
      }, '  ');
      expect(called, 0);
      expect(res.sources, isEmpty);
    });
  });

  group('readSyncIgnoreRules', () {
    test('依次读取 .gitignore、.svnignore、svn:ignore 并保留来源标签', () async {
      final fs = _FakeIgnoreFs(
        files: {
          r'C:\repo/.gitignore': 'node_modules/\n[bad].log\n',
          r'C:\repo/.svnignore': '*.tmp\n',
        },
        svn: '*.bak\nobj\n',
      );
      final res = await readSyncIgnoreRules(fs, r'C:\repo');
      expect(res.sources.map((s) => s.id).toList(), [
        'gitignore',
        'svnignore',
        'svn_property',
      ]);
      expect(res.sources.map((s) => s.label).toList(), [
        '.gitignore',
        '.svnignore',
        'svn:ignore',
      ]);
      expect(res.sources[0].rules, ['node_modules/']);
      expect(res.sources[0].skipped, ['[bad].log']);
      expect(res.sources[1].rules, ['/*.tmp']);
      expect(res.sources[2].rules, ['/*.bak', '/obj']);
      expect(res.nonEmpty.length, 3);
      expect(fs.svnCalls, 1);
    });

    test('空目录三个来源都为空', () async {
      final res = await readSyncIgnoreRules(_FakeIgnoreFs(), r'C:\empty');
      expect(res.sources.length, 3);
      expect(res.nonEmpty, isEmpty);
    });

    test('canSync=false 时不读取任何文件', () async {
      final fs = _FakeIgnoreFs(canSync: false);
      final res = await readSyncIgnoreRules(fs, r'C:\repo');
      expect(res.sources, isEmpty);
      expect(fs.readCalls, 0);
      expect(fs.svnCalls, 0);
    });
  });
}
