import 'package:nas_ui/nas_ui.dart';

import 'sync_fs.dart';

/// 服务端 `exclude` 数组的硬上限（`src/modules/sync/util.ts` 的 maxItems）
const int kSyncRuleMaxCount = 100;

/// 单条规则长度上限（服务端 maxLength）
const int kSyncRuleMaxLength = 256;

/// 一组常用排除规则（界面「快捷过滤」按它分块勾选）
class SyncRuleCategory {
  const SyncRuleCategory({required this.titleKey, required this.rules});

  final String titleKey;
  final List<String> rules;
}

/// 常用排除规则清单：都是「任意层级」写法 —— 规则不以 `/` 开头，
/// 所以 `node_modules/` 能命中 `项目/node_modules`，不用逐个路径写。
const List<SyncRuleCategory> syncRuleCategories = <SyncRuleCategory>[
  SyncRuleCategory(
    titleKey: 'sync.filter.cat.meta',
    rules: <String>[
      '.DS_Store',
      '._*',
      '.Spotlight-V100/',
      '.Trashes/',
      'Thumbs.db',
      'desktop.ini',
      'System Volume Information/',
      r'$RECYCLE.BIN/',
    ],
  ),
  SyncRuleCategory(
    titleKey: 'sync.filter.cat.temp',
    rules: <String>[
      '*.tmp',
      '*.temp',
      '*.log',
      '*.bak',
      '*.swp',
      '*~',
      r'~$*',
      '*.crdownload',
      '*.part',
    ],
  ),
  SyncRuleCategory(
    titleKey: 'sync.filter.cat.dev',
    rules: <String>[
      'node_modules/',
      '.git/',
      '.svn/',
      '.idea/',
      '.vscode/',
      'dist/',
      'build/',
      '.cache/',
    ],
  ),
  SyncRuleCategory(
    titleKey: 'sync.filter.cat.nas',
    rules: <String>[
      '@eaDir/',
      // `#` 开头是注释，Synology 的回收站要转义后才能当规则
      r'\#recycle/',
      '.synology/',
    ],
  ),
];

/// 系统默认排除规则（按分类带注释行，首次创建任务时自动填入）
List<String> defaultSyncExcludeRules() {
  final out = <String>[];
  for (final category in syncRuleCategories) {
    out.add('# ===== ${tr(category.titleKey)} =====');
    out.addAll(category.rules);
  }
  return out;
}

/// 规则列表 → 文本框内容
String joinRuleLines(List<String> rules) => rules.join('\n');

/// 文本框内容 → 规则列表（去空行、去首尾空白，注释行保留）
List<String> parseRuleLines(String text) => text
    .split(RegExp(r'\r?\n'))
    .map((e) => e.trim())
    .where((e) => e.isNotEmpty)
    .toList();

/// 两条规则是否等价（取反方向要一致，首尾斜杠忽略）
bool sameSyncRule(String a, String b) =>
    isRuleNegated(a) == isRuleNegated(b) && ruleTarget(a) == ruleTarget(b);

/// 是否已存在等价规则
bool hasSyncRule(List<String> rules, String rule) =>
    rules.any((r) => sameSyncRule(r, rule));

/// [appendSyncRules] 的结果：最终列表 + 统计（供导入忽略规则提示用）。
class SyncRuleAppendResult {
  const SyncRuleAppendResult({
    required this.rules,
    required this.added,
    required this.duplicates,
    required this.overflow,
  });

  final List<String> rules;
  final List<String> added;
  final int duplicates;
  final int overflow;
}

/// 追加规则并给出统计：同目标同方向去重；追加正向规则时移除同目标取反；
/// 最多 [max] 条（注释行不参与追加，也不计入统计）。
SyncRuleAppendResult appendSyncRules(
  List<String> rules,
  Iterable<String> add, {
  int max = kSyncRuleMaxCount,
}) {
  final out = <String>[...rules];
  final added = <String>[];
  var duplicates = 0;
  var overflow = 0;
  for (final raw in add) {
    final rule = raw.trim();
    if (rule.isEmpty || rule.startsWith('#')) continue;
    final target = ruleTarget(rule);
    if (target.isEmpty) continue;
    final negated = isRuleNegated(rule);
    if (out.any(
      (r) => ruleTarget(r) == target && isRuleNegated(r) == negated,
    )) {
      duplicates += 1;
      continue;
    }
    if (out.length >= max) {
      overflow += 1;
      continue;
    }
    if (!negated) {
      out.removeWhere((r) => ruleTarget(r) == target && isRuleNegated(r));
    }
    out.add(rule);
    added.add(rule);
  }
  return SyncRuleAppendResult(
    rules: out,
    added: added,
    duplicates: duplicates,
    overflow: overflow,
  );
}

/// 追加规则：同目标去重；追加正向规则时会顺手去掉同目标的取反写法，
/// 否则 `!x` 排在后面会把刚加上的 `x` 顶掉。
List<String> addSyncRules(List<String> rules, Iterable<String> add) =>
    appendSyncRules(rules, add).rules;

/// 两条规则列表的有效规则是否完全一致（忽略注释、空行与首尾空白，顺序敏感）。
bool sameSyncRuleList(List<String> a, List<String> b) {
  List<String> effective(List<String> src) => src
      .map((e) => e.trim())
      .where((e) => e.isNotEmpty && !e.startsWith('#'))
      .toList();
  final ea = effective(a);
  final eb = effective(b);
  if (ea.length != eb.length) return false;
  for (var i = 0; i < ea.length; i += 1) {
    if (ea[i] != eb[i]) return false;
  }
  return true;
}

/// 精确移除若干整行（用于撤销/切换目录时移除上一次自动导入的规则块）。
List<String> removeRuleLines(List<String> rules, Iterable<String> lines) {
  final targets = lines.map((e) => e.trim()).where((e) => e.isNotEmpty).toSet();
  if (targets.isEmpty) return <String>[...rules];
  return rules.where((r) => !targets.contains(r.trim())).toList();
}

/// 移除规则（同目标的取反写法一起清掉）
List<String> removeSyncRules(List<String> rules, Iterable<String> remove) {
  final targets = remove
      .map(ruleTarget)
      .where((e) => e.isNotEmpty)
      .toSet();
  if (targets.isEmpty) return rules;
  return rules.where((r) => !targets.contains(ruleTarget(r))).toList();
}

/// 规则校验：返回错误文案的 i18n 键，合法返回 null
String? validateSyncRule(String rule) {
  final t = rule.trim();
  if (t.isEmpty || t.startsWith('#')) return null;
  if (t.length > kSyncRuleMaxLength) return 'sync.filter.ruleTooLong';
  final target = ruleTarget(t);
  if (target.isEmpty) return 'sync.filter.ruleEmpty';
  if (target == '..' || target.startsWith('../') || target.contains('/../')) {
    return 'sync.filter.ruleDotDot';
  }
  return null;
}

/// 一组规则里第一处问题的 i18n 键（给高级模式底部提示用）
String? validateSyncRules(List<String> rules) {
  for (final rule in rules) {
    final error = validateSyncRule(rule);
    if (error != null) return error;
  }
  if (rules.length > kSyncRuleMaxCount) return 'sync.filter.ruleTooMany';
  return null;
}

/// 目录自身是否被排除规则命中（不含祖先判断：调用方传入的已是相对根的路径，
/// 祖先规则同样会命中子路径，所以这里就是「整体状态」）
bool isDirExcludedByRules(List<String> exclude, String dirPath) =>
    SyncRuleSet(exclude: exclude).excludeHit(dirPath) != null;

/// 目录下是否还有针对子项的规则（用来显示三态的「半选」）
bool hasNestedDirRule(List<String> exclude, String dirPath) {
  final path = ruleTarget(dirPath);
  if (path.isEmpty) return false;
  final prefix = '$path/';
  return exclude.any((r) => ruleTarget(r).startsWith(prefix));
}

/// 勾选 / 取消勾选目录，返回新的排除规则列表。
///
/// - 取消勾选：写入 `/相对路径/`（根锚定 + 结尾斜杠，只影响这一层），
///   并清掉子项里的「重新包含」，否则这个目录又会变成部分同步。
/// - 勾选：先删掉这条路径的正反规则；若仍被祖先或通配规则排除，
///   再补一条 `!/相对路径/` 把它捞回来（规则从上到下、后面的覆盖前面的）。
List<String> toggleDirRule(
  List<String> exclude,
  String dirPath, {
  required bool excluded,
}) {
  final path = ruleTarget(dirPath);
  if (path.isEmpty) return exclude;
  final out = <String>[...exclude];
  out.removeWhere((r) => ruleTarget(r) == path);
  if (excluded) {
    out.removeWhere(
      (r) => isRuleNegated(r) && ruleTarget(r).startsWith('$path/'),
    );
    out.add('/$path/');
    return out;
  }
  // 勾选：只有仍被别的规则排除时才需要取反
  if (isDirExcludedByRules(out, path)) out.add('!/$path/');
  return out;
}

/// 按当前规则统计会排除多少文件（目录索引由调用方一次扫描后复用）
SyncFilterPreview computeFilterPreview(
  List<SyncLocalEntry> entries, {
  required List<String> include,
  required List<String> exclude,
  required SyncFilterConfig filter,
  bool truncated = false,
}) {
  final rules = SyncRuleSet(include: include, exclude: exclude);
  var files = 0;
  var bytes = 0;
  for (final e in entries) {
    if (!rules.allows(e.path) || filterExcluded(e.path, e.size, filter)) {
      files += 1;
      bytes += e.size;
    }
  }
  return SyncFilterPreview(
    files: files,
    bytes: bytes,
    scanned: entries.length,
    truncated: truncated,
  );
}
