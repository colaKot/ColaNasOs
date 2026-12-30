import 'sync_filter_rules.dart';
import 'sync_fs.dart';

/// 单个忽略来源解析出的同步规则与跳过的原始行。
class SyncIgnorePatterns {
  const SyncIgnorePatterns({required this.rules, required this.skipped});

  final List<String> rules;
  final List<String> skipped;
}

/// 一个忽略来源（.gitignore / .svnignore / svn:ignore）。
class SyncIgnoreSource {
  const SyncIgnoreSource({
    required this.id,
    required this.label,
    required this.rules,
    required this.skipped,
  });

  final String id;
  final String label;
  final List<String> rules;
  final List<String> skipped;

  String get header => '# ===== $label =====';
}

/// 一次目录读取得到的全部忽略来源（顺序固定，含空来源）。
class SyncIgnoreImportResult {
  const SyncIgnoreImportResult({required this.sources});

  final List<SyncIgnoreSource> sources;

  List<SyncIgnoreSource> get nonEmpty =>
      sources.where((s) => s.rules.isNotEmpty).toList();
}

/// `.gitignore` 文本 → 同步排除规则。
///
/// 语义对齐：无内部斜杠的规则任意层级匹配；含内部斜杠的规则补前导 `/`
/// 根锚定（git 里相对 .gitignore 所在目录）；保留 `!` 取反与顺序；
/// `[abc]` 字符类、额外反斜杠转义、`..`、超长规则跳过并记入 skipped。
SyncIgnorePatterns parseGitignoreText(String text) {
  final rules = <String>[];
  final skipped = <String>[];
  final clean = text.startsWith('\uFEFF') ? text.substring(1) : text;
  for (final raw in clean.split(RegExp(r'\r?\n'))) {
    final line = raw.trim();
    if (line.isEmpty || line.startsWith('#')) continue;
    final negated = line.startsWith('!');
    var body = (negated ? line.substring(1) : line).trim();
    if (body.isEmpty) {
      skipped.add(line);
      continue;
    }
    final literalEscaped = body.startsWith(r'\#') || body.startsWith(r'\!');
    if (literalEscaped) {
      final rest = body.substring(2);
      if (rest.contains('\\') ||
          rest.contains('[') ||
          rest.contains(']') ||
          rest.contains('/')) {
        skipped.add(line);
        continue;
      }
    } else if (body.contains('\\') || body.contains('[') || body.contains(']')) {
      skipped.add(line);
      continue;
    }
    final dirOnly = body.endsWith('/');
    final core = dirOnly ? body.substring(0, body.length - 1) : body;
    if (core.isEmpty) {
      skipped.add(line);
      continue;
    }
    if (!literalEscaped && !body.startsWith('/') && core.contains('/')) {
      body = '/$body';
    }
    final rule = '${negated ? '!' : ''}$body';
    if (validateSyncRule(rule) != null) {
      skipped.add(line);
      continue;
    }
    rules.add(rule);
  }
  return SyncIgnorePatterns(rules: rules, skipped: skipped);
}

/// `.svnignore` / `svn:ignore` 文本 → 同步排除规则。
///
/// SVN 忽略项只匹配设置属性那一层的直接子项，因此统一加前导 `/` 根锚定。
/// SVN 不支持取反；行首 `!`、含路径 `/`、字符类、反斜杠的行跳过。
SyncIgnorePatterns parseSvnIgnoreText(String text) {
  final rules = <String>[];
  final skipped = <String>[];
  final clean = text.startsWith('\uFEFF') ? text.substring(1) : text;
  for (final raw in clean.split(RegExp(r'\r?\n'))) {
    final line = raw.trim();
    if (line.isEmpty || line.startsWith('#')) continue;
    if (line.startsWith('!') ||
        line.contains('\\') ||
        line.contains('[') ||
        line.contains(']')) {
      skipped.add(line);
      continue;
    }
    final core = line.endsWith('/') ? line.substring(0, line.length - 1) : line;
    if (core.isEmpty || core.contains('/')) {
      skipped.add(line);
      continue;
    }
    final rule = '/$core';
    if (validateSyncRule(rule) != null) {
      skipped.add(line);
      continue;
    }
    rules.add(rule);
  }
  return SyncIgnorePatterns(rules: rules, skipped: skipped);
}

/// 读取同步根目录的 `.gitignore`、`.svnignore` 与 `svn:ignore` 并解析成规则。
Future<SyncIgnoreImportResult> readSyncIgnoreRules(
  SyncFs fs,
  String localDir,
) async {
  final root = localDir.trim().replaceAll(RegExp(r'[/\\]+$'), '');
  if (!fs.canSync || root.isEmpty) {
    return const SyncIgnoreImportResult(sources: []);
  }
  final gitText = await fs.readTextFile('$root/.gitignore');
  final git = gitText == null
      ? const SyncIgnorePatterns(rules: [], skipped: [])
      : parseGitignoreText(gitText);
  final svnFileText = await fs.readTextFile('$root/.svnignore');
  final svnFile = svnFileText == null
      ? const SyncIgnorePatterns(rules: [], skipped: [])
      : parseSvnIgnoreText(svnFileText);
  final svnPropText = await fs.svnIgnoreProperty(root);
  final svnProp = svnPropText == null
      ? const SyncIgnorePatterns(rules: [], skipped: [])
      : parseSvnIgnoreText(svnPropText);
  return SyncIgnoreImportResult(sources: [
    SyncIgnoreSource(
      id: 'gitignore',
      label: '.gitignore',
      rules: git.rules,
      skipped: git.skipped,
    ),
    SyncIgnoreSource(
      id: 'svnignore',
      label: '.svnignore',
      rules: svnFile.rules,
      skipped: svnFile.skipped,
    ),
    SyncIgnoreSource(
      id: 'svn_property',
      label: 'svn:ignore',
      rules: svnProp.rules,
      skipped: svnProp.skipped,
    ),
  ]);
}
