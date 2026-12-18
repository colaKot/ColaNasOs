/// 更新日志纯逻辑层（不依赖 Flutter / UI，可被单元测试直接覆盖）。
///
/// 数据源 [kRawChangelog] 由 `tool/gen-changelog.js` 从 `contracts/changelog.json` 生成。
/// 兼容旧格式（纯字符串条目归入 `other`）与未知分类（同样归入 `other`）。
library;

import 'changelog_data.g.dart';

/// 分类展示顺序（固定）：新功能、修复、性能、破坏性变更、升级提示、其他（兜底）。
const List<String> kChangelogCategories = [
  'feat',
  'fix',
  'perf',
  'breaking',
  'upgrade',
  'other',
];

/// 正式分类（5 个），不含兜底的 `other`。
const List<String> kChangelogMainCategories = ['feat', 'fix', 'perf', 'breaking', 'upgrade'];

/// 分类对应的 i18n 文案键（展示名在界面层通过 `tr()` 取，避免硬编码）。
String changelogCategoryKey(String category) => 'changelog.cat.$category';

/// 一条改动：分类 + 加粗短标题 + 说明。
class ChangelogChange {
  const ChangelogChange({
    required this.category,
    required this.title,
    required this.description,
  });

  final String category;
  final String title;
  final String description;

  /// 该条正文（标题 + 说明）字数，用于「每版 ≤ 300 字」约束。
  int get charCount => title.length + description.length;
}

/// 一个版本内按分类归组后的结果。
class ChangelogGroup {
  const ChangelogGroup({required this.category, required this.changes});

  final String category;
  final List<ChangelogChange> changes;

  int get count => changes.length;
}

/// 一个版本（仅正式大版本 X.Y.0）的全部改动。
class ChangelogVersion {
  const ChangelogVersion({
    required this.version,
    required this.date,
    required this.isLatest,
    required this.changes,
    required this.groups,
  });

  final String version;
  final String date;
  final bool isLatest;
  final List<ChangelogChange> changes;
  final List<ChangelogGroup> groups;

  int get changeCount => changes.length;

  /// 该版本总字数（全部条目标题 + 说明）。
  int get charCount => changes.fold(0, (s, c) => s + c.charCount);

  bool hasCategory(String category) => changes.any((c) => c.category == category);
}

/// 把原始数据统一成内部结构：兼容旧字符串条目与未知分类，按分类固定顺序分组并计数，
/// 版本按从新到旧排序；版本顺序中第一条（或与 currentVersion 匹配的那条）标记为最新。
List<ChangelogVersion> normalizeChangelog(
  Object? raw, {
  String currentVersion = '',
}) {
  final entries = <ChangelogVersion>[];
  if (raw is! List) return entries;

  for (final item in raw) {
    if (item is! Map) continue;
    final version = (item['version'] ?? '').toString().trim();
    if (version.isEmpty) continue;
    final date = (item['date'] ?? '').toString().trim();
    final rawChanges = item['changes'];
    final changes = <ChangelogChange>[];
    if (rawChanges is List) {
      for (final c in rawChanges) {
        final change = _parseChange(c);
        if (change != null) changes.add(change);
      }
    }
    entries.add(
      ChangelogVersion(
        version: version,
        date: date,
        isLatest: false,
        changes: changes,
        groups: _groupChanges(changes),
      ),
    );
  }

  entries.sort((a, b) => _compareVersionDesc(a.version, b.version));

  final latestIndex = entries.indexWhere((e) => e.version == currentVersion);
  final target = latestIndex >= 0 ? latestIndex : (entries.isEmpty ? -1 : 0);
  if (target < 0) return entries;

  return [
    for (var i = 0; i < entries.length; i++)
      ChangelogVersion(
        version: entries[i].version,
        date: entries[i].date,
        isLatest: i == target,
        changes: entries[i].changes,
        groups: entries[i].groups,
      ),
  ];
}

ChangelogChange? _parseChange(Object? raw) {
  if (raw is String) {
    final text = raw.trim();
    if (text.isEmpty) return null;
    // 旧格式（纯字符串列表）：兜底归入「其他」。
    return ChangelogChange(category: 'other', title: '', description: text);
  }
  if (raw is List) {
    if (raw.isEmpty) return null;
    final category = _normCategory(raw[0]);
    final title = raw.length > 1 ? '${raw[1] ?? ''}'.trim() : '';
    final desc = raw.length > 2 ? '${raw[2] ?? ''}'.trim() : '';
    if (title.isEmpty && desc.isEmpty) return null;
    return ChangelogChange(category: category, title: title, description: desc);
  }
  if (raw is Map) {
    final category = _normCategory(raw['category'] ?? raw['cat']);
    final title = '${raw['title'] ?? ''}'.trim();
    final desc = '${raw['description'] ?? raw['desc'] ?? ''}'.trim();
    if (title.isEmpty && desc.isEmpty) return null;
    return ChangelogChange(category: category, title: title, description: desc);
  }
  return null;
}

String _normCategory(Object? raw) {
  final key = '${raw ?? ''}'.trim().toLowerCase();
  if (kChangelogMainCategories.contains(key)) return key;
  return 'other';
}

List<ChangelogGroup> _groupChanges(List<ChangelogChange> changes) {
  final byCategory = <String, List<ChangelogChange>>{};
  for (final c in changes) {
    byCategory.putIfAbsent(c.category, () => []).add(c);
  }
  return [
    for (final cat in kChangelogCategories)
      if (byCategory[cat] != null)
        ChangelogGroup(category: cat, changes: List.unmodifiable(byCategory[cat]!)),
  ];
}

int _compareVersionDesc(String a, String b) {
  int parse(String v, int i) {
    final parts = v.split('.');
    return i < parts.length ? (int.tryParse(parts[i]) ?? 0) : 0;
  }

  for (var i = 0; i < 3; i++) {
    final d = parse(b, i) - parse(a, i);
    if (d != 0) return d;
  }
  return 0;
}

/// 各分类在全部版本里的总数，供顶部筛选胶囊使用（含 5 个分类与兜底的 other）。
Map<String, int> changelogCategoryTotals(List<ChangelogVersion> entries) {
  final totals = <String, int>{for (final c in kChangelogCategories) c: 0};
  for (final e in entries) {
    for (final c in e.changes) {
      totals[c.category] = (totals[c.category] ?? 0) + 1;
    }
  }
  return totals;
}

/// 按分类过滤：保留有匹配条目的版本，且版本内只保留该分类的分组。
List<ChangelogVersion> filterChangelog(
  List<ChangelogVersion> entries,
  String? activeKey,
) {
  if (activeKey == null || activeKey.isEmpty) return entries;
  final out = <ChangelogVersion>[];
  for (final e in entries) {
    final matched = e.changes.where((c) => c.category == activeKey).toList();
    if (matched.isEmpty) continue;
    out.add(
      ChangelogVersion(
        version: e.version,
        date: e.date,
        isLatest: e.isLatest,
        changes: matched,
        groups: _groupChanges(matched),
      ),
    );
  }
  return out;
}

/// 内置更新日志（已按 `kAppVersion` 标记最新版本）。
List<ChangelogVersion> builtinChangelog([String currentVersion = '']) =>
    normalizeChangelog(kRawChangelog, currentVersion: currentVersion);