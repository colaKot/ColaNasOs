import 'package:colanas_os/features/sync/sync_filter_rules.dart';
import 'package:colanas_os/features/sync/sync_fs.dart';
import 'package:colanas_os/features/sync/sync_ignore_import.dart';
import 'package:flutter_test/flutter_test.dart';

class _FakeIgnoreFs extends Fake implements SyncFs {
  _FakeIgnoreFs({
    this.files = const <String, String>{},
    this.svn = '',
    bool canSync = true,
  }) : _canSync = canSync;

  final Map<String, String> files;
  final String svn;
  final bool _canSync;
  int readCalls = 0;
  int svnCalls = 0;

  @override
  bool get canSync => _canSync;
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
