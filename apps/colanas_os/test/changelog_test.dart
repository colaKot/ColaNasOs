import 'package:flutter_test/flutter_test.dart';

import 'package:colanas_os/core/app_version.dart';
import 'package:colanas_os/features/update/changelog_model.dart';

void main() {
  final entries = builtinChangelog(kAppVersion);

  test('内置条目分类合法、版本从新到旧且仅最新一条标记为最新', () {
    expect(entries, isNotEmpty);
    final versions = entries.map((e) => e.version.split('.').map(int.parse).toList()).toList();
    for (var i = 1; i < versions.length; i++) {
      final a = versions[i - 1];
      final b = versions[i];
      final cmp = a[0] != b[0]
          ? a[0] - b[0]
          : a[1] != b[1]
              ? a[1] - b[1]
              : a[2] - b[2];
      expect(cmp, greaterThan(0), reason: '${entries[i - 1].version} 应排在 ${entries[i].version} 之前');
    }
    expect(entries.where((e) => e.isLatest).length, 1);
    expect(entries.first.isLatest, isTrue);
    for (final e in entries) {
      for (final c in e.changes) {
        expect(kChangelogCategories, contains(c.category));
        expect(kChangelogMainCategories, contains(c.category));
        expect(c.title, isNotEmpty);
        expect(c.description, isNotEmpty);
      }
    }
  });

  test('每个版本总字数 ≤ 300', () {
    for (final e in entries) {
      expect(e.charCount, lessThanOrEqualTo(300), reason: 'v${e.version} 字数 ${e.charCount}');
      expect(e.charCount, greaterThan(0));
    }
  });

  test('版本内按分类顺序分组并计数', () {
    for (final e in entries) {
      final total = e.groups.fold<int>(0, (s, g) => s + g.count);
      expect(total, e.changeCount);
      var lastOrder = -1;
      for (final g in e.groups) {
        final order = kChangelogCategories.indexOf(g.category);
        expect(order, greaterThan(lastOrder));
        lastOrder = order;
        expect(g.count, g.changes.length);
        expect(g.changes.every((c) => c.category == g.category), isTrue);
      }
    }
  });

  test('全局分类总数与筛选结果正确', () {
    final totals = changelogCategoryTotals(entries);
    final allChanges = entries.fold<int>(0, (s, e) => s + e.changeCount);
    expect(totals.values.fold<int>(0, (s, v) => s + v), allChanges);
    expect(totals.keys.toList(), kChangelogCategories);

    final perf = filterChangelog(entries, 'perf');
    expect(perf, isNotEmpty);
    for (final e in perf) {
      expect(e.changes.every((c) => c.category == 'perf'), isTrue);
      expect(e.groups.length, 1);
      expect(e.groups.first.category, 'perf');
    }
    expect(perf.length, lessThan(entries.length));
    expect(
      perf.fold<int>(0, (s, e) => s + e.changeCount),
      totals['perf'],
    );

    // 无匹配分类 → 空列表；null → 原样返回
    expect(filterChangelog(entries, 'nonexistent'), isEmpty);
    expect(filterChangelog(entries, null), same(entries));
  });

  test('旧格式纯字符串与未知分类兜底解析不报错', () {
    final raw = [
      {
        'version': '1.2.0',
        'date': '2026-01-02',
        'changes': [
          '旧格式条目一',
          ['fix', '修复标题', '修复说明'],
          ['unknown-cat', '未知分类', '兜底到其他'],
        ],
      },
      {
        'version': '1.10.0',
        'changes': ['旧格式条目二'],
      },
    ];
    final normalized = normalizeChangelog(raw, currentVersion: '1.10.0');
    expect(normalized.map((e) => e.version).toList(), ['1.10.0', '1.2.0']);
    expect(normalized.first.isLatest, isTrue);
    expect(normalized.last.isLatest, isFalse);

    final legacy = normalized.last;
    expect(legacy.changeCount, 3);
    final other = legacy.groups.firstWhere((g) => g.category == 'other');
    expect(other.count, 2);
    expect(other.changes.first.title, isEmpty);
    expect(other.changes.first.description, '旧格式条目一');
    final fix = legacy.groups.firstWhere((g) => g.category == 'fix');
    expect(fix.changes.single.title, '修复标题');
    expect(legacy.groups.map((g) => g.category).toList(), ['fix', 'other']);
  });
}