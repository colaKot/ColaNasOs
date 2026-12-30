import 'sync_fs_stub.dart'
    if (dart.library.io) 'sync_fs_io.dart'
    // 用 js_interop 而不是已弃用的 `dart.library.html`：wasm 构建下后者为 false，
    // 会悄悄退回 stub（Electron 文件桥就白搭了）
    if (dart.library.js_interop) 'sync_fs_web.dart';

/// 结构化过滤（与 `src/modules/sync/util.ts#filterExcluded` 同一口径）
class SyncFilterConfig {
  const SyncFilterConfig({
    this.excludeSmallEnabled = false,
    this.excludeSmallSize = 0,
    this.excludeSmallUnit = 'KB',
    this.excludeLargeEnabled = false,
    this.excludeLargeSize = 0,
    this.excludeLargeUnit = 'MB',
    this.excludeHidden = false,
    this.excludeExtensionEnabled = false,
    this.excludeExtensions = const [],
  });

  final bool excludeSmallEnabled;
  final int excludeSmallSize;
  final String excludeSmallUnit;
  final bool excludeLargeEnabled;
  final int excludeLargeSize;
  final String excludeLargeUnit;
  final bool excludeHidden;
  final bool excludeExtensionEnabled;
  final List<String> excludeExtensions;

  SyncFilterConfig copyWith({
    bool? excludeSmallEnabled,
    int? excludeSmallSize,
    String? excludeSmallUnit,
    bool? excludeLargeEnabled,
    int? excludeLargeSize,
    String? excludeLargeUnit,
    bool? excludeHidden,
    bool? excludeExtensionEnabled,
    List<String>? excludeExtensions,
  }) =>
      SyncFilterConfig(
        excludeSmallEnabled: excludeSmallEnabled ?? this.excludeSmallEnabled,
        excludeSmallSize: excludeSmallSize ?? this.excludeSmallSize,
        excludeSmallUnit: excludeSmallUnit ?? this.excludeSmallUnit,
        excludeLargeEnabled: excludeLargeEnabled ?? this.excludeLargeEnabled,
        excludeLargeSize: excludeLargeSize ?? this.excludeLargeSize,
        excludeLargeUnit: excludeLargeUnit ?? this.excludeLargeUnit,
        excludeHidden: excludeHidden ?? this.excludeHidden,
        excludeExtensionEnabled:
            excludeExtensionEnabled ?? this.excludeExtensionEnabled,
        excludeExtensions: excludeExtensions ?? this.excludeExtensions,
      );

  factory SyncFilterConfig.fromJson(Map<String, dynamic>? json) {
    final j = json ?? const <String, dynamic>{};
    String unit(Object? v, String fallback) =>
        v == 'KB' || v == 'MB' || v == 'GB' ? '$v' : fallback;
    return SyncFilterConfig(
      excludeSmallEnabled: j['excludeSmallEnabled'] == true,
      excludeSmallSize: (j['excludeSmallSize'] as num?)?.toInt() ?? 0,
      excludeSmallUnit: unit(j['excludeSmallUnit'], 'KB'),
      excludeLargeEnabled: j['excludeLargeEnabled'] == true,
      excludeLargeSize: (j['excludeLargeSize'] as num?)?.toInt() ?? 0,
      excludeLargeUnit: unit(j['excludeLargeUnit'], 'MB'),
      excludeHidden: j['excludeHidden'] == true,
      excludeExtensionEnabled: j['excludeExtensionEnabled'] == true,
      excludeExtensions: ((j['excludeExtensions'] as List?) ?? const [])
          .map((e) => '$e')
          .where((e) => e.isNotEmpty)
          .toList(),
    );
  }

  Map<String, dynamic> toJson() => <String, dynamic>{
        'excludeSmallEnabled': excludeSmallEnabled,
        'excludeSmallSize': excludeSmallSize,
        'excludeSmallUnit': excludeSmallUnit,
        'excludeLargeEnabled': excludeLargeEnabled,
        'excludeLargeSize': excludeLargeSize,
        'excludeLargeUnit': excludeLargeUnit,
        'excludeHidden': excludeHidden,
        'excludeExtensionEnabled': excludeExtensionEnabled,
        'excludeExtensions': excludeExtensions,
      };
}

const _unitBytes = <String, int>{
  'KB': 1024,
  'MB': 1024 * 1024,
  'GB': 1024 * 1024 * 1024,
};

/// 与 `src/modules/sync/util.ts#filterExcluded` 一致
bool filterExcluded(String relPath, int size, SyncFilterConfig f) {
  final p = relPath.replaceAll('\\', '/');
  if (f.excludeHidden && p.split('/').any((s) => s.startsWith('.'))) {
    return true;
  }
  if (f.excludeExtensionEnabled && f.excludeExtensions.isNotEmpty) {
    final dot = p.lastIndexOf('.');
    final ext = dot >= 0 ? p.substring(dot + 1).toLowerCase() : '';
    if (ext.isNotEmpty &&
        f.excludeExtensions
            .any((e) => e.toLowerCase().replaceFirst(RegExp(r'^\.'), '') == ext)) {
      return true;
    }
  }
  if (f.excludeSmallEnabled && f.excludeSmallSize > 0) {
    if (size < f.excludeSmallSize * (_unitBytes[f.excludeSmallUnit] ?? 1024)) {
      return true;
    }
  }
  if (f.excludeLargeEnabled && f.excludeLargeSize > 0) {
    if (size > f.excludeLargeSize * (_unitBytes[f.excludeLargeUnit] ?? 1024)) {
      return true;
    }
  }
  return false;
}

/// 本地文件系统能力（同步引擎只依赖这个接口）。
///
/// Web 端没有本地目录访问能力，实现为「不可用」：UI 会隐藏创建入口，
/// 引擎在运行前直接返回明确原因，而不是让用户点了才失败。
abstract class SyncFs {
  /// 当前端是否具备本地目录同步能力
  bool get canSync;

  /// 机器级设备标识（同一台机器上主客户端与独立同步端应解析出同一个值）
  Future<String> resolveDeviceId();

  /// 设备显示名（默认用主机名）
  Future<String> resolveDeviceName();

  /// 选择本地目录（桌面 / 移动）；Web 或用户取消返回 null
  Future<String?> pickDirectory();

  /// 本机可浏览的根：各盘符 + 主目录（内置目录弹窗的「我的电脑」视图）
  Future<List<SyncRootItem>> roots();

  /// 主目录（没选过目录时弹窗的默认位置）；取不到返回空串
  Future<String> homeDir();

  /// 列出**一层**子目录（绝对路径进、目录名出），用于逐层浏览
  Future<List<SyncDirNode>> listFolders(String abs);

  /// 在 [parentAbs] 下新建目录，返回新目录绝对路径；同名已存在抛错
  Future<String> createDir(String parentAbs, String name);

  /// 把 [abs] 改名为 [name]（同目录），返回新的绝对路径；同名已存在抛错
  Future<String> renameDir(String abs, String name);

  /// 递归扫描本地目录（不跟随符号链接），按 include/exclude 过滤
  ///
  /// [limit] > 0 时扫到该条数就停（预览用，避免几万个文件把界面拖住）
  Future<List<SyncLocalEntry>> scan(
    String root, {
    List<String> include = const [],
    List<String> exclude = const [],
    SyncFilterConfig filter = const SyncFilterConfig(),
    int limit = 0,
  });

  /// 列出 [root] 下一层文件夹（不递归），用于过滤界面的目录树
  Future<List<SyncDirNode>> listDirs(String root, {int limit = 500});

  /// 读取本地文件区间（用于分片上传）
  Future<List<int>> readChunk(String path, int start, int end);

  /// 本地文件当前大小（字节）。上传前用它校正 plan 里可能已过期的尺寸。
  Future<int> sizeOf(String path);

  /// 流式下载到本地文件，并在成功后把 mtime 对齐到 [mtimeMs]
  Future<void> download({
    required Uri uri,
    required Map<String, String> headers,
    required String localPath,
    required int mtimeMs,
    required void Function(int received) onProgress,
    required bool Function() cancelled,
  });

  Future<void> deleteLocal(String path);

  Future<bool> exists(String path);

  /// 读取绝对路径文本文件（UTF-8，允许坏字节替换）。
  /// 不存在、不可读或当前端没有本机文件能力时返回 null。
  Future<String?> readTextFile(String absPath, {int maxBytes = 262144});

  /// 读取目录的 svn:ignore 属性；非 SVN 工作副本或本机没有 svn 命令时返回 null。
  Future<String?> svnIgnoreProperty(String rootDir);
}

class SyncLocalEntry {
  const SyncLocalEntry({
    required this.path,
    required this.size,
    required this.mtimeMs,
  });

  /// 相对本地根目录的 POSIX 路径
  final String path;
  final int size;
  final int mtimeMs;

  Map<String, dynamic> toJson() => <String, dynamic>{
        'path': path,
        'size': size,
        'mtimeMs': mtimeMs,
      };
}

/// 目录树节点（`path` 相对同步根目录，POSIX 风格）
class SyncDirNode {
  const SyncDirNode({required this.name, required this.path});

  final String name;
  final String path;
}

/// 目录操作的可读错误（弹窗按 code 翻译，不把 errno 丢给用户）
class SyncFsError implements Exception {
  const SyncFsError(this.code, [this.detail = '']);

  /// nameInvalid（名字为空/含分隔符）、nameExists（同名已存在）、
  /// notFound（目录不在了）、denied（没权限）、other
  final String code;
  final String detail;

  @override
  String toString() => detail.isEmpty ? code : '$code: $detail';
}

/// 校验新建 / 改名的目录名（只允许单段；与服务端 `assertPlainName` 同口径）
bool isValidDirName(String name) {
  final v = name.trim();
  if (v.isEmpty || v == '.' || v == '..') return false;
  if (RegExp(r'[/\\]').hasMatch(v)) return false;
  if (v.length > 255) return false;
  return true;
}

/// `D:/a` + `b` → `D:/a/b`（POSIX 风格，去重斜杠）
String joinAbs(String parent, String name) {
  final base = parent.trim().replaceAll('\\', '/').replaceAll(RegExp(r'/+$'), '');
  final child = name.trim().replaceAll(RegExp(r'^/+'), '');
  return base.isEmpty ? child : '$base/$child';
}

/// 绝对路径的最后一段（`D:/a/b` → `b`；`D:/` → `D:`）
String baseNameOf(String abs) {
  final p = abs.trim().replaceAll('\\', '/').replaceAll(RegExp(r'/+$'), '');
  if (p.isEmpty) return '';
  final i = p.lastIndexOf('/');
  return i < 0 ? p : p.substring(i + 1);
}

/// 本机可浏览的根（盘符 / 主目录），目录弹窗第一层用
class SyncRootItem {
  const SyncRootItem({
    required this.path,
    required this.label,
    this.kind = 'drive',
  });

  /// 绝对路径，POSIX 风格（`D:/`、`C:/Users/cola`）
  final String path;

  /// 展示名（`D:`、用户名）
  final String label;

  /// drive = 盘符，home = 主目录
  final String kind;
}

/// 过滤预览：当前规则会排除多少东西
class SyncFilterPreview {
  const SyncFilterPreview({
    this.files = 0,
    this.bytes = 0,
    this.scanned = 0,
    this.truncated = false,
    this.ready = true,
  });

  /// 统计不可用（读不到目录 / 还没选目录）
  const SyncFilterPreview.unavailable()
      : files = 0,
        bytes = 0,
        scanned = 0,
        truncated = false,
        ready = false;

  /// 被排除的文件数
  final int files;

  /// 被排除文件的总大小
  final int bytes;

  /// 实际检查了多少个文件
  final int scanned;

  /// 文件太多，只统计了一部分
  final bool truncated;

  /// 是否有统计结果
  final bool ready;
}

SyncFs createSyncFs() => createPlatformSyncFs();

/// 相对路径归一化（`\` → `/`，去掉首尾斜杠）
String normalizeRel(String value) => value
    .replaceAll('\\', '/')
    .replaceAll(RegExp(r'^/+'), '')
    .replaceAll(RegExp(r'/+$'), '');

/// POSIX 拼接（不引入 path 包，避免在 Web 构建里多一层条件导入）
String joinPosix(List<String> parts) {
  final out = <String>[];
  for (final raw in parts) {
    final p = raw.replaceAll('\\', '/');
    for (final seg in p.split('/')) {
      if (seg.isEmpty || seg == '.') continue;
      out.add(seg);
    }
  }
  return out.join('/');
}

/// 规则行是否为注释（`#` 开头，不参与匹配）
bool isRuleComment(String rule) => rule.trimLeft().startsWith('#');

/// 规则行是否取反（`!` 开头 = 从排除里把它捞回来）
bool isRuleNegated(String rule) => rule.trimLeft().startsWith('!');

/// 规则要匹配的目标路径：去掉 `!` 前缀与首尾斜杠；注释/空行返回空串
String ruleTarget(String rule) {
  final t = rule.trim();
  if (t.isEmpty || t.startsWith('#')) return '';
  return normalizeRel(t.startsWith('!') ? t.substring(1).trim() : t);
}

/// 把通配规则编译成正则。
///
/// 语法（与服务端 `src/modules/sync/plan.ts#compilePattern` 同一口径）：
/// - `*` 单级任意字符、`**` 跨层级、`?` 单字符
/// - 不以 `/` 开头：任意层级匹配（`*.tmp` 命中所有目录下的 tmp）
/// - 以 `/` 开头：只匹配同步根目录（`/dist/` 不碰 `项目/dist`）
/// - `!` 前缀：从排除里重新包含
/// - `#` 开头整行是注释；`\#` 转义表示名字真的以 `#` 开头
RegExp? compileSyncPattern(String pattern) {
  var raw = pattern.trim();
  if (raw.isEmpty || raw.startsWith('#')) return null;
  if (raw.startsWith('!')) raw = raw.substring(1).trim();
  // `\#recycle` 这类名字不能当注释，先把转义反斜杠吃掉
  if (raw.startsWith(r'\#') || raw.startsWith(r'\!')) {
    raw = raw.substring(1);
  }
  if (raw.isEmpty) return null;

  final anchored = raw.startsWith('/');
  final pat = normalizeRel(raw);
  if (pat.isEmpty) return null;

  final out = StringBuffer();
  for (var i = 0; i < pat.length; i += 1) {
    final ch = pat[i];
    if (ch == '*') {
      if (i + 1 < pat.length && pat[i + 1] == '*') {
        i += 1;
        // `**/` 表示「任意层级（含当前层）」，别要求中间真的有一级目录
        if (i + 1 < pat.length && pat[i + 1] == '/') {
          out.write('(?:.*/)?');
          i += 1;
        } else {
          out.write('.*');
        }
      } else {
        out.write('[^/]*');
      }
    } else if (ch == '?') {
      out.write('[^/]');
    } else {
      out.write(RegExp.escape(ch));
    }
  }

  try {
    // 非锚定规则：任意层级命中都算（`^(?:.*/)?pat(/.*)?$`）
    return RegExp('${anchored ? '^' : '^(?:.*/)?'}$out(/.*)?\$');
  } catch (_) {
    return null;
  }
}

bool matchSyncPattern(String relPath, String pattern) {
  final re = compileSyncPattern(pattern);
  if (re == null) return false;
  return re.hasMatch(normalizeRel(relPath));
}

/// 规则集：一次编译、反复匹配。
///
/// 目录里动辄几万个文件，每匹配一条规则都新建 RegExp 会把预览算成幻灯片；
/// 界面上的实时预览/目录树状态统一走这里。规则顺序有意义（后面的覆盖前面的），
/// 所以只做「编译缓存」，不改变顺序。
class SyncRuleSet {
  SyncRuleSet({List<String> include = const [], List<String> exclude = const []})
      : _include = _compile(include, skipNegated: true),
        _exclude = _compile(exclude);

  factory SyncRuleSet.of({
    required List<String> include,
    required List<String> exclude,
  }) =>
      SyncRuleSet(include: include, exclude: exclude);

  final List<_CompiledRule> _include;
  final List<_CompiledRule> _exclude;

  static List<_CompiledRule> _compile(
    List<String> rules, {
    bool skipNegated = false,
  }) {
    final out = <_CompiledRule>[];
    for (final rule in rules) {
      if (isRuleComment(rule)) continue;
      if (skipNegated && isRuleNegated(rule)) continue;
      final re = compileSyncPattern(rule);
      if (re == null) continue;
      out.add(
        _CompiledRule(
          rule: rule.trim(),
          negated: isRuleNegated(rule),
          regex: re,
        ),
      );
    }
    return out;
  }

  /// 命中的排除规则（`!` 重新包含后返回 null）；后面的规则覆盖前面的
  String? excludeHit(String relPath) {
    final p = normalizeRel(relPath);
    String? winner;
    for (final r in _exclude) {
      if (r.regex.hasMatch(p)) winner = r.rule;
    }
    if (winner == null) return null;
    return isRuleNegated(winner) ? null : winner;
  }

  /// 命中的包含规则（白名单）；没写包含规则时返回 null
  String? includeHit(String relPath) {
    final p = normalizeRel(relPath);
    String? winner;
    for (final r in _include) {
      if (r.regex.hasMatch(p)) winner = r.rule;
    }
    return winner;
  }

  bool get hasInclude => _include.isNotEmpty;

  /// 与 `inSyncScope` 相同语义
  bool allows(String relPath) {
    if (excludeHit(relPath) != null) return false;
    if (!hasInclude) return true;
    return includeHit(relPath) != null;
  }
}

class _CompiledRule {
  const _CompiledRule({
    required this.rule,
    required this.negated,
    required this.regex,
  });

  final String rule;
  final bool negated;
  final RegExp regex;
}

/// 与 `src/modules/sync/plan.ts#inScope` 一致。
///
/// 单次判断用它就够了；成批判断（扫描 / 预览）请自己建一个 [SyncRuleSet]
/// 复用编译结果 —— 每个文件都新建一遍 RegExp 会把预览算成幻灯片。
bool inSyncScope(String relPath, List<String> include, List<String> exclude) {
  if (include.isEmpty && exclude.isEmpty) return true;
  return SyncRuleSet(include: include, exclude: exclude).allows(relPath);
}
