import 'package:colanas_os/features/sync/sync_filter_rules.dart';
import 'package:colanas_os/features/sync/sync_fs.dart';
import 'package:flutter_test/flutter_test.dart';

/// 过滤规则语义的回归测试：客户端和服务端（`plan.ts`）必须同一口径，
/// 这里锁住「非锚定 / 根锚定 / 取反 / 注释」四种最容易写错的行为。
void main() {
  group('规则匹配', () {
    test('不以 / 开头的规则匹配任意层级', () {
      const exclude = <String>['node_modules/'];
      expect(inSyncScope('node_modules/a.js', const [], exclude), isFalse);
      expect(inSyncScope('项目/node_modules/a.js', const [], exclude), isFalse);
      expect(inSyncScope('node_modulesx/a.js', const [], exclude), isTrue);
    });

    test('以 / 开头的规则只匹配根目录', () {
      const exclude = <String>['/dist/'];
      expect(inSyncScope('dist/a.js', const [], exclude), isFalse);
      expect(inSyncScope('项目/dist/a.js', const [], exclude), isTrue);
    });

    test('! 重新包含，后面的规则覆盖前面的', () {
      const exclude = <String>['*.log', '!important.log'];
      expect(inSyncScope('a.log', const [], exclude), isFalse);
      expect(inSyncScope('important.log', const [], exclude), isTrue);
      expect(inSyncScope('x/important.log', const [], exclude), isTrue);
    });

    test('注释行不参与匹配', () {
      const exclude = <String>['# ===== 开发环境 =====', '.git/'];
      expect(inSyncScope('.git/config', const [], exclude), isFalse);
      expect(inSyncScope('# 开发环境/x', const [], exclude), isTrue);
    });

    test('包含规则是白名单', () {
      const include = <String>['src/'];
      expect(inSyncScope('src/a.ts', include, const []), isTrue);
      expect(inSyncScope('docs/a.md', include, const []), isFalse);
      expect(inSyncScope('x/src/a.ts', include, const []), isTrue);
    });
  });

  group('目录勾选 ⇄ 规则', () {
    test('取消勾选写入根锚定排除规则', () {
      final rules = toggleDirRule(const <String>[], '项目/dist', excluded: true);
      expect(rules, contains('/项目/dist/'));
      expect(isDirExcludedByRules(rules, '项目/dist'), isTrue);
      expect(isDirExcludedByRules(rules, '其它/dist'), isFalse);
    });

    test('父目录被排除时，勾选子目录补一条取反', () {
      var rules = toggleDirRule(const <String>[], '项目', excluded: true);
      rules = toggleDirRule(rules, '项目/src', excluded: false);
      expect(isDirExcludedByRules(rules, '项目/src'), isFalse);
      expect(isDirExcludedByRules(rules, '项目/dist'), isTrue);
      expect(hasNestedDirRule(rules, '项目'), isTrue);
    });

    test('取消勾选父目录会清掉子项的取反', () {
      var rules = toggleDirRule(const <String>[], '项目', excluded: true);
      rules = toggleDirRule(rules, '项目/src', excluded: false);
      rules = toggleDirRule(rules, '项目', excluded: true);
      expect(rules.any(isRuleNegated), isFalse);
      expect(isDirExcludedByRules(rules, '项目/src'), isTrue);
    });

    test('默认规则带分类注释且去重', () {
      final defaults = defaultSyncExcludeRules();
      expect(defaults.any(isRuleComment), isTrue);
      final once = addSyncRules(const <String>[], defaults);
      final twice = addSyncRules(once, defaults);
      expect(twice.length, once.length);
      expect(once, contains('node_modules/'));
    });
  });

  group('导入合并辅助', () {
    test('sameSyncRuleList 忽略注释与空白，只看有效规则顺序', () {
      expect(
        sameSyncRuleList(
          <String>['# a', 'node_modules/', 'dist/'],
          <String>['node_modules/', ' dist/ '],
        ),
        isTrue,
      );
      expect(
        sameSyncRuleList(
          <String>['dist/', '!dist/keep'],
          <String>['!dist/keep', 'dist/'],
        ),
        isFalse,
      );
    });

    test('removeRuleLines 精确移除导入块，保留其余规则', () {
      const added = <String>['# ===== .gitignore =====', 'build/'];
      expect(
        removeRuleLines(
          <String>['dist/', ...added, '*.log'],
          added,
        ),
        <String>['dist/', '*.log'],
      );
    });

    test('appendSyncRules 统计重复与超限', () {
      final r = appendSyncRules(
        <String>['node_modules/', 'dist/'],
        <String>['node_modules/', 'a/', 'b/', 'c/'],
        max: 4,
      );
      expect(r.rules, <String>['node_modules/', 'dist/', 'a/', 'b/']);
      expect(r.added, <String>['a/', 'b/']);
      expect(r.duplicates, 1);
      expect(r.overflow, 1);
    });
  });

  group('预览与校验', () {    test('统计被排除的文件数与体积', () {
      final preview = computeFilterPreview(
        const <SyncLocalEntry>[
          SyncLocalEntry(path: 'a.txt', size: 10, mtimeMs: 0),
          SyncLocalEntry(path: 'node_modules/b.js', size: 100, mtimeMs: 0),
          SyncLocalEntry(path: 'c.log', size: 1, mtimeMs: 0),
        ],
        include: const <String>[],
        exclude: const <String>['node_modules/', '*.log'],
        filter: const SyncFilterConfig(),
      );
      expect(preview.files, 2);
      expect(preview.bytes, 101);
    });

    test('规则校验拦住..与超长', () {
      expect(validateSyncRule('../etc/passwd'), 'sync.filter.ruleDotDot');
      expect(
        validateSyncRule('a' * (kSyncRuleMaxLength + 1)),
        'sync.filter.ruleTooLong',
      );
      expect(validateSyncRule('node_modules/'), isNull);
      expect(validateSyncRule('# 注释'), isNull);
    });
  });
}
