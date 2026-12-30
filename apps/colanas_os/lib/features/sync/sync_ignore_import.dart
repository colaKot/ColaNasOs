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

/// 忽略规则合并进任务过滤规则后的结果与统计。
class SyncIgnoreMergeResult {
  const SyncIgnoreMergeResult({
    required this.exclude,
    required this.excludeRemote,
    required this.addedLocal,
    required this.addedRemote,
    required this.mirrored,
    required this.addedRuleCount,
    required this.duplicateCount,
    required this.overflowCount,
    required this.skipped,
    required this.sourceLabels,
  });

  final List<String> exclude;
  final List<String> excludeRemote;
  final List<String> addedLocal;
  final List<String> addedRemote;
  final bool mirrored;
  final int addedRuleCount;
  final int duplicateCount;
  final int overflowCount;
  final List<String> skipped;
  final List<String> sourceLabels;
}

/// 把一次读取到的忽略来源合并进排除规则列表。
///
/// - 先按 `sameSyncRuleList(exclude, excludeRemote)` 判断是否镜像到下载侧；
/// - 每个来源有规则真正新增时才写来源注释头（注释头同样占 100 条上限）；
/// - 去重/取反/上限语义与 [appendSyncRules] 一致。
SyncIgnoreMergeResult mergeImportedRules({
  required List<String> exclude,
  required List<String> excludeRemote,
  required SyncIgnoreImportResult import,
  bool toRemote = false,
}) {
  final mirrored = sameSyncRuleList(exclude, excludeRemote);
  final source = toRemote ? excludeRemote : exclude;
  var out = <String>[...source];
  final addedLines = <String>[];
  final skipped = <String>[];
  final labels = <String>[];
  var addedRuleCount = 0;
  var duplicateCount = 0;
  var overflowCount = 0;

  for (final source in import.sources) {
    skipped.addAll(source.skipped);
  }

  for (final source in import.nonEmpty) {
    if (out.length >= kSyncRuleMaxCount) {
      overflowCount += source.rules.length;
      continue;
    }
    // 先预留 1 个槽位给来源注释头试算：全部重复/放不下时不写头。
    final dry = appendSyncRules(
      out,
      source.rules,
      max: kSyncRuleMaxCount - 1,
    );
    if (dry.added.isEmpty) {
      duplicateCount += dry.duplicates;
      overflowCount += dry.overflow;
      continue;
    }
    final withHeader = <String>[...out, source.header];
    final res = appendSyncRules(withHeader, source.rules);
    out = res.rules;
    addedLines.add(source.header);
    addedLines.addAll(res.added);
    addedRuleCount += res.added.length;
    duplicateCount += res.duplicates;
    overflowCount += res.overflow;
    labels.add(source.label);
  }

  final updatedLocal =
      toRemote ? (mirrored ? List<String>.of(out) : exclude) : out;
  final updatedRemote = toRemote
      ? out
      : (mirrored ? List<String>.of(out) : excludeRemote);
  final addedLocalLines = toRemote
      ? (mirrored ? List<String>.of(addedLines) : const <String>[])
      : addedLines;
  final addedRemoteLines = toRemote
      ? addedLines
      : (mirrored ? List<String>.of(addedLines) : const <String>[]);

  return SyncIgnoreMergeResult(
    exclude: updatedLocal,
    excludeRemote: updatedRemote,
    addedLocal: addedLocalLines,
    addedRemote: addedRemoteLines,
    mirrored: mirrored,
    addedRuleCount: addedRuleCount,
    duplicateCount: duplicateCount,
    overflowCount: overflowCount,
    skipped: skipped,
    sourceLabels: labels,
  );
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

/// 读取远端同步根目录的 `.gitignore` / `.svnignore` 文本（远端根目录上的文件）。
///
/// 远端源目录带忽略文件、本地目录为空壳时（下拉/拉取同步），规则应该来自远端根目录；
/// 远端 `svn:ignore` 属性需服务端额外接口，这里先不读，只读根目录下的忽略文件。
Future<SyncIgnoreImportResult> readRemoteSyncIgnoreRules(
  Future<String?> Function(String absPath) readFile,
  String remoteDir,
) async {
  final root = remoteDir.trim().replaceAll(RegExp(r'[/\\]+$'), '');
  if (root.isEmpty) return const SyncIgnoreImportResult(sources: []);
  Future<SyncIgnorePatterns> read(
    String name,
    SyncIgnorePatterns Function(String text) parse,
  ) async {
    final text = await readFile('$root/$name');
    return text == null
        ? const SyncIgnorePatterns(rules: [], skipped: [])
        : parse(text);
  }

  final git = await read('.gitignore', parseGitignoreText);
  final svnFile = await read('.svnignore', parseSvnIgnoreText);
  return SyncIgnoreImportResult(sources: [
    SyncIgnoreSource(
      id: 'remote_gitignore',
      label: '远端 .gitignore',
      rules: git.rules,
      skipped: git.skipped,
    ),
    SyncIgnoreSource(
      id: 'remote_svnignore',
      label: '远端 .svnignore',
      rules: svnFile.rules,
      skipped: svnFile.skipped,
    ),
  ]);
}
