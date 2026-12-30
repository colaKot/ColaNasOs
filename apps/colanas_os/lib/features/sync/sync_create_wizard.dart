import 'dart:async';
import 'dart:convert';

import 'package:material_ui/material_ui.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';
import 'sync_engine.dart';
import 'sync_filter_editor.dart';
import 'sync_filter_rules.dart';
import 'sync_fs.dart';
import 'sync_ignore_import.dart';
import 'sync_local_dir_picker.dart';
import 'sync_remote_dir_picker.dart';

/// 创建 / 编辑同步任务：设备确认 → 规则（名称/模式/按需/高级）→ 过滤规则 → 路径。
///
/// 「按需同步 / 冲突策略 / 删除传播」先以禁用态展示，
/// 待服务端 S-C 落地后打开（避免做成假开关）。
class SyncCreateWizard extends StatefulWidget {
  const SyncCreateWizard({
    super.key,
    this.editing,
    this.deviceId = '',
    this.deviceName = '',
    this.fs,
    this.remoteIgnoreReader,
  });

  final SyncTask? editing;
  final String deviceId;
  final String deviceName;

  /// 测试注入：默认走 [SyncEngine.instance.fs]
  final SyncFs? fs;

  /// 测试注入：读取远端根目录忽略文件文本；默认通过 `filesDownload` 拉取
  final Future<String?> Function(String absPath)? remoteIgnoreReader;

  @override
  State<SyncCreateWizard> createState() => _SyncCreateWizardState();
}

class _SyncCreateWizardState extends State<SyncCreateWizard> {
  late final TextEditingController _name;
  late final TextEditingController _deviceName;
  late final TextEditingController _localDir;
  late final TextEditingController _remoteDir;
  late final TextEditingController _intervalCtrl;
  /// 版本控制三个上限（份数 / 天数 / 总量 GB）
  late final TextEditingController _keepCountCtrl;
  late final TextEditingController _keepDaysCtrl;
  late final TextEditingController _maxTotalCtrl;

  int _step = 0;
  String _mode = 'bidirectional';
  late SyncFilterConfig _filter;
  late SyncTaskConfig _config;
  late List<String> _includeRules;
  late List<String> _excludeRules;
  late List<String> _includeRemoteRules;
  late List<String> _excludeRemoteRules;
  bool _saving = false;
  String? _error;

  Timer? _ignoreDebounce;
  int _ignoreToken = 0;
  String _ignoreDir = '';
  bool _ignoreImporting = false;
  List<String> _autoAddedLocal = const <String>[];
  List<String> _autoAddedRemote = const <String>[];
  SyncIgnoreMergeResult? _ignoreResult;
  bool _ignoreUndone = false;
  String _ignoreAppliedDir = '';

  Timer? _remoteIgnoreDebounce;
  int _remoteIgnoreToken = 0;
  String _remoteIgnoreDir = '';
  String _remoteIgnoreAppliedDir = '';
  bool _remoteIgnoreImporting = false;
  bool _remoteIgnoreUndone = false;
  List<String> _remoteAutoAddedLocal = const <String>[];
  List<String> _remoteAutoAddedRemote = const <String>[];
  SyncIgnoreMergeResult? _remoteIgnoreResult;

  SyncFs get _fs => widget.fs ?? SyncEngine.instance.fs;

  @override
  void initState() {
    super.initState();
    final e = widget.editing;
    _name = TextEditingController(text: e?.name ?? '');
    _deviceName = TextEditingController(
      text: e?.deviceName.isNotEmpty == true
          ? e!.deviceName
          : widget.deviceName,
    );
    _localDir = TextEditingController(text: e?.localDir ?? '');
    _remoteDir = TextEditingController(text: e?.remoteDir ?? '');
    _mode = e?.mode ?? 'bidirectional';
    _filter = e?.filterConfig ?? const SyncFilterConfig();
    _config = e?.syncConfig ??
        const SyncTaskConfig(conflictStrategy: 'prefer_newer');
    _intervalCtrl = TextEditingController(
      text: (_config.intervalMinutes > 0) ? '${_config.intervalMinutes}' : '',
    );
    _keepCountCtrl = TextEditingController(text: '${_config.versioning.keepCount}');
    _keepDaysCtrl = TextEditingController(text: '${_config.versioning.keepDays}');
    _maxTotalCtrl = TextEditingController(
      text: _gbText(_config.versioning.maxTotalMB),
    );
    _includeRules = List<String>.of(e?.include ?? const <String>[]);
    final incomingExclude = e?.exclude ?? const <String>[];
    // 新任务自带一套默认排除规则（系统垃圾/临时文件/构建产物）：
    // 空着等于「全同步」，第一次同步会把 node_modules 一起搬上 NAS。
    _excludeRules = (e == null && incomingExclude.isEmpty)
        ? defaultSyncExcludeRules()
        : List<String>.of(incomingExclude);
    // 下载侧没有单独配过时先跟上传侧一致：用户看到的两棵树是对等的，
    // 想差异化再单独改右边那棵。
    _includeRemoteRules = List<String>.of(
      (e?.includeRemote.isNotEmpty ?? false) ? e!.includeRemote : _includeRules,
    );
    _excludeRemoteRules = List<String>.of(
      (e?.excludeRemote.isNotEmpty ?? false)
          ? e!.excludeRemote
          : _excludeRules,
    );
    // 已保存任务的目录不自动重导：只有用户换目录/重新选目录/点导入才读忽略文件
    _ignoreDir = (e?.localDir ?? '').trim();
    _ignoreAppliedDir = _ignoreDir;
    _remoteIgnoreDir = _remotePath(e?.remoteDir ?? '');
    _remoteIgnoreAppliedDir = _remoteIgnoreDir;
  }

  @override
  void dispose() {
    _ignoreDebounce?.cancel();
    _remoteIgnoreDebounce?.cancel();
    _name.dispose();
    _deviceName.dispose();
    _localDir.dispose();
    _remoteDir.dispose();
    _intervalCtrl.dispose();
    _keepCountCtrl.dispose();
    _keepDaysCtrl.dispose();
    _maxTotalCtrl.dispose();
    super.dispose();
  }

  /// 总量上限以 GB 展示（整数就不带小数）
  String _gbText(int mb) {
    if (mb <= 0) return '0';
    if (mb % 1024 == 0) return '${mb ~/ 1024}';
    return (mb / 1024).toStringAsFixed(1);
  }

  void _applyVersioning(SyncVersioningConfig v) {
    setState(() => _config = _config.copyWith(versioning: v));
  }

  Future<void> _pickLocal() async {
    // 纯浏览器端没有本机文件能力：直接说清楚，别让用户对着空列表发愣
    if (!SyncEngine.instance.fs.canSync) {
      setState(() => _error = tr('sync.webUnsupported'));
      return;
    }
    final picked = await showSyncLocalDirPicker(
      context,
      initialPath: _localDir.text,
    );
    if (picked == null || picked.isEmpty) return;
    if (!mounted) return;
    setState(() => _localDir.text = picked);
    _ignoreUndone = false;
    // 选目录是显式操作：即使与当前目录相同也重新读取忽略文件
    unawaited(_importIgnoreForDir(picked, force: true));
  }

  void _onLocalDirEdited(String _) {
    _ignoreUndone = false;
    setState(() {});
    _ignoreDebounce?.cancel();
    _ignoreDebounce = Timer(const Duration(milliseconds: 600), () {
      unawaited(_importIgnoreForDir(_localDir.text.trim()));
    });
  }

  Future<void> _importIgnoreForDir(String dir, {bool force = false}) async {
    _ignoreDebounce?.cancel();
    final d = dir.trim();
    final token = ++_ignoreToken;
    if (!_fs.canSync || d.isEmpty) {
      if (!mounted) return;
      final hasState = _ignoreImporting ||
          _ignoreResult != null ||
          _autoAddedLocal.isNotEmpty ||
          _autoAddedRemote.isNotEmpty;
      if (!hasState) return;
      setState(() {
        if (_autoAddedLocal.isNotEmpty || _autoAddedRemote.isNotEmpty) {
          _excludeRules = removeRuleLines(_excludeRules, _autoAddedLocal);
          _excludeRemoteRules = removeRuleLines(
            _excludeRemoteRules,
            _autoAddedRemote,
          );
        }
        _autoAddedLocal = const <String>[];
        _autoAddedRemote = const <String>[];
        _ignoreResult = null;
        _ignoreDir = '';
        _ignoreAppliedDir = '';
        _ignoreImporting = false;
      });
      return;
    }
    if (!force && d == _ignoreDir && _ignoreResult != null) return;
    setState(() => _ignoreImporting = true);
    final imported = await readSyncIgnoreRules(_fs, d);
    if (!mounted || token != _ignoreToken) return;
    final baseLocal = removeRuleLines(_excludeRules, _autoAddedLocal);
    final baseRemote = removeRuleLines(_excludeRemoteRules, _autoAddedRemote);
    final merged = mergeImportedRules(
      exclude: baseLocal,
      excludeRemote: baseRemote,
      import: imported,
    );
    setState(() {
      _excludeRules = merged.exclude;
      _excludeRemoteRules = merged.excludeRemote;
      _autoAddedLocal = merged.addedLocal;
      _autoAddedRemote = merged.addedRemote;
      _ignoreResult = merged;
      _ignoreDir = d;
      _ignoreAppliedDir = d;
      _ignoreImporting = false;
    });
  }

  void _undoIgnoreImport() {
    setState(() {
      _excludeRules = removeRuleLines(_excludeRules, _autoAddedLocal);
      _excludeRemoteRules = removeRuleLines(
        _excludeRemoteRules,
        _autoAddedRemote,
      );
      _autoAddedLocal = const <String>[];
      _autoAddedRemote = const <String>[];
      _ignoreResult = null;
      _ignoreDir = '';
      _ignoreAppliedDir = '';
      _ignoreUndone = true;
    });
  }

  Future<String?> _readRemoteTextFile(String absPath) async {
    final reader = widget.remoteIgnoreReader;
    if (reader != null) return reader(absPath);
    try {
      final bytes = await ApiSession.instance.client.filesDownload(path: absPath);
      final capped = bytes.length > 262144 ? bytes.sublist(0, 262144) : bytes;
      return utf8.decode(capped, allowMalformed: true);
    } catch (_) {
      return null;
    }
  }

  void _onRemoteDirEdited(String _) {
    _remoteIgnoreUndone = false;
    setState(() {});
    _remoteIgnoreDebounce?.cancel();
    _remoteIgnoreDebounce = Timer(const Duration(milliseconds: 600), () {
      unawaited(_importRemoteIgnoreForDir(_remotePath(_remoteDir.text)));
    });
  }

  Future<void> _importRemoteIgnoreForDir(
    String dir, {
    bool force = false,
  }) async {
    _remoteIgnoreDebounce?.cancel();
    final d = _remotePath(dir);
    final token = ++_remoteIgnoreToken;
    if (d.isEmpty) {
      if (!mounted) return;
      final hasState = _remoteIgnoreImporting ||
          _remoteIgnoreResult != null ||
          _remoteAutoAddedLocal.isNotEmpty ||
          _remoteAutoAddedRemote.isNotEmpty;
      if (!hasState) return;
      setState(() {
        if (_remoteAutoAddedLocal.isNotEmpty ||
            _remoteAutoAddedRemote.isNotEmpty) {
          _excludeRules = removeRuleLines(
            _excludeRules,
            _remoteAutoAddedLocal,
          );
          _excludeRemoteRules = removeRuleLines(
            _excludeRemoteRules,
            _remoteAutoAddedRemote,
          );
        }
        _remoteAutoAddedLocal = const <String>[];
        _remoteAutoAddedRemote = const <String>[];
        _remoteIgnoreResult = null;
        _remoteIgnoreDir = '';
        _remoteIgnoreAppliedDir = '';
        _remoteIgnoreImporting = false;
      });
      return;
    }
    if (!force && d == _remoteIgnoreDir && _remoteIgnoreResult != null) {
      return;
    }
    setState(() => _remoteIgnoreImporting = true);
    final imported = await readRemoteSyncIgnoreRules(_readRemoteTextFile, d);
    if (!mounted || token != _remoteIgnoreToken) return;
    final baseLocal = removeRuleLines(_excludeRules, _remoteAutoAddedLocal);
    final baseRemote = removeRuleLines(
      _excludeRemoteRules,
      _remoteAutoAddedRemote,
    );
    final merged = mergeImportedRules(
      exclude: baseLocal,
      excludeRemote: baseRemote,
      import: imported,
      toRemote: true,
    );
    setState(() {
      _excludeRules = merged.exclude;
      _excludeRemoteRules = merged.excludeRemote;
      _remoteAutoAddedLocal = merged.addedLocal;
      _remoteAutoAddedRemote = merged.addedRemote;
      _remoteIgnoreResult = merged;
      _remoteIgnoreDir = d;
      _remoteIgnoreAppliedDir = d;
      _remoteIgnoreImporting = false;
    });
  }

  void _undoRemoteIgnoreImport() {
    setState(() {
      _excludeRules = removeRuleLines(_excludeRules, _remoteAutoAddedLocal);
      _excludeRemoteRules = removeRuleLines(
        _excludeRemoteRules,
        _remoteAutoAddedRemote,
      );
      _remoteAutoAddedLocal = const <String>[];
      _remoteAutoAddedRemote = const <String>[];
      _remoteIgnoreResult = null;
      _remoteIgnoreDir = '';
      _remoteIgnoreAppliedDir = '';
      _remoteIgnoreUndone = true;
    });
  }

  String _ignoreNoticeText(SyncIgnoreMergeResult m, {bool toRemote = false}) {
    final parts = <String>[];
    if (m.addedRuleCount > 0) {
      parts.add(
        tr('sync.ignore.imported', {
          'sources': m.sourceLabels.join(' + '),
          'count': '${m.addedRuleCount}',
        }),
      );
    }
    if (m.duplicateCount > 0) {
      parts.add(tr('sync.ignore.duplicates', {'count': '${m.duplicateCount}'}));
    }
    if (m.skipped.isNotEmpty) {
      parts.add(tr('sync.ignore.skipped', {'count': '${m.skipped.length}'}));
    }
    if (m.overflowCount > 0) {
      parts.add(tr('sync.ignore.overflow', {'count': '${m.overflowCount}'}));
    }
    if (m.addedRuleCount > 0 && !m.mirrored) {
      parts.add(tr(toRemote ? 'sync.ignore.remoteOnly' : 'sync.ignore.localOnly'));
    }
    return parts.isEmpty ? tr('sync.ignore.none') : parts.join(' · ');
  }

  Widget _ignoreNoticeBox({bool remote = false}) {
    final scheme = Theme.of(context).colorScheme;
    final importing = remote ? _remoteIgnoreImporting : _ignoreImporting;
    final m = remote ? _remoteIgnoreResult : _ignoreResult;
    if (importing) {
      return Row(
        children: [
          const SizedBox(
            width: 14,
            height: 14,
            child: CircularProgressIndicator(strokeWidth: 2),
          ),
          const SizedBox(width: NasTokens.spaceXs),
          Text(
            tr('sync.ignore.importing'),
            style: TextStyle(
              fontSize: NasTokens.fontCaption,
              color: context.nasTextSecondary,
            ),
          ),
        ],
      );
    }
    if (m == null) {
      final dir = remote
          ? _remotePath(_remoteDir.text)
          : _localDir.text.trim();
      return Align(
        alignment: Alignment.centerLeft,
        child: OutlinedButton.icon(
          onPressed: (dir.isEmpty || (!remote && !_fs.canSync))
              ? null
              : () => unawaited(
                    remote
                        ? _importRemoteIgnoreForDir(dir, force: true)
                        : _importIgnoreForDir(dir, force: true),
                  ),
          icon: const Icon(
            Icons.file_download_outlined,
            size: NasTokens.iconSm,
          ),
          label: Text(tr('sync.ignore.import')),
        ),
      );
    }
    final text = Text(
      _ignoreNoticeText(m, toRemote: remote),
      style: TextStyle(
        fontSize: NasTokens.fontCaption,
        color: context.nasTextSecondary,
      ),
    );
    return Container(
      padding: const EdgeInsets.symmetric(
        horizontal: NasTokens.spaceSm,
        vertical: 2,
      ),
      decoration: BoxDecoration(
        color: scheme.surfaceContainerHighest.withValues(alpha: 0.6),
        borderRadius: BorderRadius.circular(NasTokens.radiusSm),
      ),
      child: Row(
        children: [
          Icon(
            Icons.info_outline,
            size: NasTokens.iconSm,
            color: context.nasTextSecondary,
          ),
          const SizedBox(width: NasTokens.spaceXs),
          Expanded(
            child: m.skipped.isEmpty
                ? text
                : Tooltip(
                    message: tr('sync.ignore.skippedTip', {
                      'items': m.skipped.take(5).join(', '),
                    }),
                    child: text,
                  ),
          ),
          TextButton(
            onPressed: () => unawaited(
              remote
                  ? _importRemoteIgnoreForDir(
                      _remotePath(_remoteDir.text),
                      force: true,
                    )
                  : _importIgnoreForDir(_localDir.text.trim(), force: true),
            ),
            child: Text(tr('sync.ignore.reimport')),
          ),
          TextButton(
            onPressed: remote ? _undoRemoteIgnoreImport : _undoIgnoreImport,
            child: Text(tr('sync.ignore.undo')),
          ),
        ],
      ),
    );
  }

  Widget _ignoreNoticeArea() {
    final showRemote = _remoteIgnoreResult != null || _remoteIgnoreImporting;
    if (!showRemote) return _ignoreNoticeBox();
    final localEmptyOnly = _ignoreResult != null &&
        _ignoreResult!.addedRuleCount == 0 &&
        _ignoreResult!.duplicateCount == 0 &&
        _ignoreResult!.overflowCount == 0 &&
        _ignoreResult!.skipped.isEmpty &&
        !_ignoreImporting;
    if (localEmptyOnly) return _ignoreNoticeBox(remote: true);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _ignoreNoticeBox(),
        const SizedBox(height: NasTokens.spaceXs),
        _ignoreNoticeBox(remote: true),
      ],
    );
  }

  /// 远端目录归一化：相对路径去掉前导斜杠（老语义），
  /// **绝对路径（盘符 / UNC）原样保留** —— 选择器现在允许直接选 D:/Photos。
  String _remotePath(String raw) {
    final t = raw.trim();
    if (t.isEmpty) return '';
    final abs = RegExp(r'^[a-zA-Z]:[\\/]').hasMatch(t) ||
        t.startsWith('\\\\') ||
        t.startsWith('//');
    if (abs) return t.replaceAll('\\', '/');
    return t.replaceAll(RegExp(r'^/+'), '');
  }

  /// 选 NAS 上的目录。远端是相对文件根的路径，选择器直接返回相对路径。
  Future<void> _pickRemote() async {
    final picked = await showSyncRemoteDirPicker(
      context,
      initialPath: _remoteDir.text,
    );
    if (picked == null) return;
    if (!mounted) return;
    setState(() => _remoteDir.text = picked);
    _remoteIgnoreUndone = false;
    unawaited(_importRemoteIgnoreForDir(_remotePath(picked), force: true));
  }

  String _filterSummary() {
    final parts = <String>[];
    if (_includeRules.isNotEmpty) {
      parts.add(
        tr('sync.filter.includeCount', {'count': '${_includeRules.length}'}),
      );
    }
    final excludes =
        _excludeRules.where((r) => !isRuleComment(r)).length;
    if (excludes > 0) {
      parts.add(tr('sync.filter.excludeCount', {'count': '$excludes'}));
    }
    if (_filter.excludeSmallEnabled && _filter.excludeSmallSize > 0) {
      parts.add(
        '${tr('sync.wizard.filterSmall')} ${_filter.excludeSmallSize} ${_filter.excludeSmallUnit}',
      );
    }
    if (_filter.excludeLargeEnabled && _filter.excludeLargeSize > 0) {
      parts.add(
        '${tr('sync.wizard.filterLarge')} ${_filter.excludeLargeSize} ${_filter.excludeLargeUnit}',
      );
    }
    if (_filter.excludeHidden) parts.add(tr('sync.wizard.filterHidden'));
    if (_filter.excludeExtensionEnabled && _filter.excludeExtensions.isNotEmpty) {
      parts.add(
        '${tr('sync.wizard.filterExt')} ${_filter.excludeExtensions.join(', ')}',
      );
    }
    return parts.isEmpty ? tr('sync.filter.summaryNone') : parts.join(' · ');
  }

  /// 从路径步骤回看过滤规则：直接跳回第 3 步（不再弹一次对话框）
  void _goFilterStep() {
    setState(() {
      _error = null;
      _step = 2;
    });
  }

  Future<void> _save() async {
    final name = _name.text.trim();
    final local = _localDir.text.trim();
    final remote = _remotePath(_remoteDir.text);
    // 刚输入/粘贴目录就点保存时，600ms 去抖还没跑完：先等忽略文件导入落定再校验并落库，
    // 否则会把默认排除规则当成最终规则保存（例如漏掉 /Rust/target/ 导致多传两百 G）。
    _ignoreDebounce?.cancel();
    _remoteIgnoreDebounce?.cancel();
    final savedDir = (widget.editing?.localDir ?? '').trim();
    final savedRemoteDir = _remotePath(widget.editing?.remoteDir ?? '');
    final rawRemote = _remotePath(_remoteDir.text);
    final shouldImportNow = local.isNotEmpty &&
        _fs.canSync &&
        !_ignoreUndone &&
        (widget.editing == null || local != savedDir) &&
        _ignoreAppliedDir != local;
    final shouldImportRemote = rawRemote.isNotEmpty &&
        !_remoteIgnoreUndone &&
        (widget.editing == null || rawRemote != savedRemoteDir) &&
        _remoteIgnoreAppliedDir != rawRemote;
    if (shouldImportNow || shouldImportRemote) {
      setState(() => _saving = true);
      if (shouldImportNow) {
        await _importIgnoreForDir(local, force: true);
        if (!mounted) return;
      }
      if (shouldImportRemote) {
        await _importRemoteIgnoreForDir(rawRemote, force: true);
        if (!mounted) return;
      }
      setState(() => _saving = false);
    }
    final badRule = validateSyncRules(_includeRules) ??
        validateSyncRules(_excludeRules) ??
        validateSyncRules(_includeRemoteRules) ??
        validateSyncRules(_excludeRemoteRules);
    if (badRule != null) {
      setState(() {
        _step = 2;
        _error = tr(badRule);
      });
      return;
    }
    if (name.isEmpty) {
      setState(() {
        _step = 1;
        _error = tr('sync.wizard.nameRequired');
      });
      return;
    }
    if (local.isEmpty || remote.isEmpty) {
      setState(() {
        _step = 4;
        _error = tr('sync.wizard.required');
      });
      return;
    }
    // 建任务前先探测远端目录（不存在会在 upsert 时创建；只读则直接拦下）
    try {
      final probe = await ApiSession.instance.client.syncProbe(
        body: <String, dynamic>{'remoteDir': remote},
      );
      if (probe['allowed'] == false) {
        if (!mounted) return;
        final msg = '${probe['message'] ?? ''}';
        setState(() {
          _step = 4;
          // `permission` = 该目录没授权给当前账号（服务端 probe 已按 ACL 拦下），
          // 其余情况才是路径越界；两种提示要分开，用户才知道去改授权还是换路径。
          _error = msg == 'permission'
              ? tr('sync.wizard.probeNoPerm')
              : tr('sync.wizard.probeEscape');
        });
        return;
      }
      if (probe['exists'] == true && probe['writable'] != true) {
        if (!mounted) return;
        setState(() {
          _step = 4;
          _error = tr('sync.wizard.probeReadonly');
        });
        return;
      }
    } catch (_) {
      // 旧服务端没有 probe：不阻断保存
    }
    if (!mounted) return;
    setState(() {
      _saving = true;
      _error = null;
    });
    try {
      await ApiSession.instance.client.syncTaskUpsert(
        body: <String, dynamic>{
          if (widget.editing != null) 'id': widget.editing!.id,
          'name': name,
          'deviceId': widget.editing?.deviceId.isNotEmpty == true
              ? widget.editing!.deviceId
              : (widget.deviceId.isEmpty ? 'desktop' : widget.deviceId),
          'deviceName': _deviceName.text.trim(),
          'mode': _mode,
          'localDir': local,
          'remoteDir': remote,
          'include': _includeRules,
          'exclude': _excludeRules,
          'includeRemote': _includeRemoteRules,
          'excludeRemote': _excludeRemoteRules,
          'filterConfig': _filter.toJson(),
          'syncConfig': _config.toJson(),
        },
      );
      if (!mounted) return;
      Navigator.pop(context, true);
    } catch (e) {
      if (!mounted) return;
      final raw = '$e';
      setState(() {
        _saving = false;
        // 目录未授权时服务端回 403（remoteDir requires write/read permission）。
        // 直接甩英文异常用户不知道怎么办，换成可照做的提示。
        _error = raw.contains('403')
            ? tr('sync.wizard.probeNoPerm')
            : raw;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final title = widget.editing == null
        ? tr('sync.createTask')
        : tr('sync.editTask');
    // 过滤这一步要放两棵目录树 + 双栏规则，比其它步骤宽得多
    final width = _step == 2 ? 1040.0 : 660.0;
    return AlertDialog(
      title: Text(title),
      content: SizedBox(
        width: width,
        child: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              _steps(),
              const SizedBox(height: NasTokens.spaceMd),
              switch (_step) {
                0 => _deviceStep(),
                1 => _rulesStep(),
                2 => _filterStep(),
                3 => _versioningStep(),
                _ => _pathsStep(),
              },
              if (_error != null) ...[
                const SizedBox(height: NasTokens.spaceSm),
                Text(
                  _error!,
                  style: TextStyle(
                    fontSize: NasTokens.fontCaption,
                    color: Theme.of(context).colorScheme.error,
                  ),
                ),
              ],
            ],
          ),
        ),
      ),
      actions: [
        TextButton(
          onPressed: _saving ? null : () => Navigator.pop(context, false),
          child: Text(tr('common.cancel')),
        ),
        if (_step > 0)
          TextButton(
            onPressed: _saving ? null : () => setState(() => _step -= 1),
            child: Text(tr('sync.wizard.prev')),
          ),
        if (_step < 4)
          FilledButton(
            onPressed: () {
              if (_step == 1 && _name.text.trim().isEmpty) {
                setState(() => _error = tr('sync.wizard.nameRequired'));
                return;
              }
              if (_step == 2) {
                final bad = validateSyncRules(_includeRules) ??
                    validateSyncRules(_excludeRules) ??
                    validateSyncRules(_includeRemoteRules) ??
                    validateSyncRules(_excludeRemoteRules);
                if (bad != null) {
                  setState(() => _error = tr(bad));
                  return;
                }
              }
              setState(() {
                _error = null;
                _step += 1;
              });
            },
            child: Text(tr('sync.wizard.next')),
          )
        else
          FilledButton(
            onPressed: _saving ? null : _save,
            child: Text(tr('common.save')),
          ),
      ],
    );
  }

  Widget _steps() {
    final scheme = Theme.of(context).colorScheme;
    const keys = [
      'sync.wizard.step.device',
      'sync.wizard.step.rules',
      'sync.wizard.step.filter',
      'sync.wizard.step.versioning',
      'sync.wizard.step.paths',
    ];
    return Row(
      children: [
        for (var i = 0; i < keys.length; i += 1) ...[
          Container(
            width: 22,
            height: 22,
            alignment: Alignment.center,
            decoration: BoxDecoration(
              shape: BoxShape.circle,
              color: i <= _step
                  ? scheme.primary
                  : scheme.surfaceContainerHighest,
            ),
            child: Text(
              '${i + 1}',
              style: TextStyle(
                fontSize: NasTokens.fontMicro,
                fontWeight: FontWeight.w700,
                color: i <= _step ? scheme.onPrimary : scheme.onSurfaceVariant,
              ),
            ),
          ),
          const SizedBox(width: NasTokens.spaceXs),
          Text(
            tr(keys[i]),
            style: TextStyle(
              fontSize: NasTokens.fontCaption,
              color: i == _step ? scheme.primary : scheme.onSurfaceVariant,
              fontWeight: i == _step ? FontWeight.w600 : FontWeight.w400,
            ),
          ),
          if (i < keys.length - 1)
            Expanded(
              child: Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: NasTokens.spaceSm,
                ),
                child: Divider(color: scheme.outlineVariant),
              ),
            ),
        ],
      ],
    );
  }

  Widget _badge(String text, Color color) {
    return Container(
      padding: const EdgeInsets.symmetric(
        horizontal: NasTokens.spaceSm,
        vertical: 2,
      ),
      decoration: BoxDecoration(
        color: color.withValues(alpha: 0.12),
        borderRadius: BorderRadius.circular(NasTokens.radiusSm),
        border: Border.all(color: color.withValues(alpha: 0.4)),
      ),
      child: Text(
        text,
        style: TextStyle(
          fontSize: NasTokens.fontMicro,
          color: color,
          fontWeight: FontWeight.w600,
        ),
      ),
    );
  }

  Widget _deviceCard({
    required IconData icon,
    required String title,
    required String badge,
    required Color badgeColor,
    required Widget child,
  }) {
    return NasCard(
      padding: const EdgeInsets.all(NasTokens.spaceMd),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Icon(icon, size: NasTokens.iconMd),
              const SizedBox(width: NasTokens.spaceXs),
              Expanded(
                child: Text(
                  title,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    fontSize: NasTokens.fontCaption,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
              _badge(badge, badgeColor),
            ],
          ),
          const SizedBox(height: NasTokens.spaceSm),
          child,
        ],
      ),
    );
  }

  Widget _deviceStep() {
    final scheme = Theme.of(context).colorScheme;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Expanded(
              child: _deviceCard(
                icon: Icons.computer_outlined,
                title: tr('sync.wizard.deviceTitle'),
                badge: tr('sync.wizard.ready'),
                badgeColor: context.nasSuccess,
                child: TextField(
                  controller: _deviceName,
                  decoration: InputDecoration(
                    labelText: tr('sync.device'),
                    helperText: tr('sync.wizard.deviceHint'),
                    isDense: true,
                  ),
                ),
              ),
            ),
            const SizedBox(width: NasTokens.spaceSm),
            Expanded(
              child: _deviceCard(
                icon: Icons.dns_outlined,
                title: tr('sync.wizard.nasTitle'),
                badge: tr('sync.wizard.loggedIn'),
                badgeColor: scheme.primary,
                child: Text(
                  ApiSession.instance.baseUrl,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: NasTokens.fontCaption,
                    color: context.nasTextSecondary,
                  ),
                ),
              ),
            ),
          ],
        ),
        const SizedBox(height: NasTokens.spaceSm),
        Text(
          tr('sync.wizard.deviceConfirmHint'),
          style: TextStyle(
            fontSize: NasTokens.fontCaption,
            color: scheme.onSurfaceVariant,
          ),
        ),
      ],
    );
  }

  Widget _rulesStep() {
    final scheme = Theme.of(context).colorScheme;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        TextField(
          controller: _name,
          maxLength: 32,
          decoration: InputDecoration(
            labelText: tr('sync.wizard.name'),
            helperText: tr('sync.wizard.nameHint'),
          ),
        ),
        const SizedBox(height: NasTokens.spaceXs),
        SegmentedButton<String>(
          segments: [
            ButtonSegment(
              value: 'bidirectional',
              label: Text(tr('sync.modeBoth')),
              icon: const Icon(Icons.swap_horiz, size: 16),
            ),
            ButtonSegment(
              value: 'upload_only',
              label: Text(tr('sync.modeUp')),
              icon: const Icon(Icons.upload, size: 16),
            ),
            ButtonSegment(
              value: 'download_only',
              label: Text(tr('sync.modeDown')),
              icon: const Icon(Icons.download, size: 16),
            ),
          ],
          selected: {_mode},
          onSelectionChanged: (v) => setState(() => _mode = v.first),
        ),
        const SizedBox(height: NasTokens.spaceSm),
        Text(
          tr('sync.wizard.modeHint'),
          style: TextStyle(
            fontSize: NasTokens.fontCaption,
            color: scheme.onSurfaceVariant,
          ),
        ),
        const SizedBox(height: NasTokens.spaceSm),
        SwitchListTile(
          contentPadding: EdgeInsets.zero,
          dense: true,
          title: Text(tr('sync.wizard.realtime')),
          subtitle: Text(
            tr('sync.wizard.realtimeHint'),
            style: TextStyle(fontSize: NasTokens.fontMicro),
          ),
          value: _config.realtime,
          onChanged: (v) => setState(() => _config = SyncTaskConfig(
            realtime: v,
            intervalMinutes: _config.intervalMinutes,
            conflictStrategy: _config.conflictStrategy,
            deleteExtra: _config.deleteExtra,
          )),
        ),
        const SizedBox(height: NasTokens.spaceXs),
        Row(
          children: [
            Expanded(
              child: Text(
                tr('sync.wizard.interval'),
                style: TextStyle(
                  fontSize: NasTokens.fontCaption,
                  color: scheme.onSurfaceVariant,
                ),
              ),
            ),
            SizedBox(
              width: 140,
              child: TextField(
                controller: _intervalCtrl,
                keyboardType: TextInputType.number,
                decoration: InputDecoration(
                  labelText: tr('sync.wizard.intervalMinutes'),
                  helperText: tr('sync.wizard.intervalHint'),
                  isDense: true,
                ),
                onChanged: (v) => setState(() => _config = SyncTaskConfig(
                  realtime: _config.realtime,
                  intervalMinutes: int.tryParse(v.trim()) ?? 0,
                  conflictStrategy: _config.conflictStrategy,
                  deleteExtra: _config.deleteExtra,
                )),
              ),
            ),
          ],
        ),
        const Divider(height: 1),
        const SizedBox(height: NasTokens.spaceSm),
        Text(
          tr('sync.wizard.advanced'),
          style: Theme.of(context).textTheme.titleSmall,
        ),
        const SizedBox(height: NasTokens.spaceXs),
        Row(
          children: [
            Expanded(
              child: Text(
                tr('sync.wizard.conflict'),
                style: TextStyle(
                  fontSize: NasTokens.fontCaption,
                  color: scheme.onSurfaceVariant,
                ),
              ),
            ),
          ],
        ),
        const SizedBox(height: NasTokens.spaceXs),
        SegmentedButton<String>(
          segments: [
            ButtonSegment(
              value: 'prefer_newer',
              label: Text(tr('sync.wizard.conflictNewer')),
            ),
            ButtonSegment(
              value: 'prefer_local',
              label: Text(tr('sync.wizard.conflictLocal')),
            ),
            ButtonSegment(
              value: 'prefer_remote',
              label: Text(tr('sync.wizard.conflictRemote')),
            ),
            ButtonSegment(
              value: 'manual',
              label: Text(tr('sync.wizard.conflictManual')),
            ),
          ],
          selected: {_config.conflictStrategy},
          onSelectionChanged: (v) => setState(() => _config = SyncTaskConfig(
            realtime: _config.realtime,
            intervalMinutes: _config.intervalMinutes,
            conflictStrategy: v.first,
            deleteExtra: _config.deleteExtra,
          )),
        ),
        const SizedBox(height: NasTokens.spaceXs),
        SwitchListTile(
          contentPadding: EdgeInsets.zero,
          dense: true,
          title: Text(tr('sync.wizard.deleteExtra')),
          subtitle: Text(
            tr('sync.wizard.deleteExtraHint'),
            style: TextStyle(fontSize: NasTokens.fontMicro),
          ),
          value: _config.deleteExtra,
          onChanged: (v) => setState(() => _config = SyncTaskConfig(
            realtime: _config.realtime,
            intervalMinutes: _config.intervalMinutes,
            conflictStrategy: _config.conflictStrategy,
            deleteExtra: v,
          )),
        ),
      ],
    );
  }

  /// 第 3 步：过滤规则 —— 直接就是编辑器本身，不再套「点一下编辑规则」的按钮
  Widget _filterStep() {
    final scheme = Theme.of(context).colorScheme;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        // 两棵目录树各自要一个路径：这一步就能把本地和远端都选好，
        // 不用来回翻步骤（远端目录树全靠它逐层拉目录）
        Row(
          children: [
            Expanded(
              child: TextField(
                controller: _localDir,
                decoration: InputDecoration(
                  labelText: tr('sync.filter.tree.local'),
                  hintText: tr('sync.wizard.localHint'),
                  isDense: true,
                ),
                onChanged: (v) => _onLocalDirEdited(v),
              ),
            ),
            const SizedBox(width: NasTokens.spaceXs),
            IconButton(
              tooltip: tr('sync.wizard.pickDir'),
              onPressed: _pickLocal,
              icon: const Icon(Icons.folder_open_outlined),
            ),
            const SizedBox(width: NasTokens.spaceSm),
            Expanded(
              child: TextField(
                controller: _remoteDir,
                decoration: InputDecoration(
                  labelText: tr('sync.filter.tree.remote'),
                  hintText: tr('sync.wizard.remoteHint'),
                  isDense: true,
                ),
                onChanged: (v) => _onRemoteDirEdited(v),
              ),
            ),
            const SizedBox(width: NasTokens.spaceXs),
            IconButton(
              tooltip: tr('sync.picker.title'),
              onPressed: _pickRemote,
              icon: const Icon(Icons.drive_folder_upload_outlined),
            ),
          ],
        ),
        const SizedBox(height: NasTokens.spaceSm),
        _ignoreNoticeArea(),
        const SizedBox(height: NasTokens.spaceXs),
        Container(
          height: 540,
          clipBehavior: Clip.antiAlias,
          decoration: BoxDecoration(
            border: Border.all(color: scheme.outlineVariant),
            borderRadius: BorderRadius.circular(NasTokens.radiusMd),
          ),
          child: SyncFilterEditor(
            localDir: _localDir.text.trim(),
            remoteDir: _remoteDir.text.trim(),
            include: _includeRules,
            exclude: _excludeRules,
            includeRemote: _includeRemoteRules,
            excludeRemote: _excludeRemoteRules,
            filter: _filter,
            onChanged: (draft) => setState(() {
              _includeRules = draft.include;
              _excludeRules = draft.exclude;
              _includeRemoteRules = draft.includeRemote;
              _excludeRemoteRules = draft.excludeRemote;
              _filter = draft.filter;
            }),
          ),
        ),
      ],
    );
  }

  /// 版本控制：默认只有一个开关，关着的时候不出现任何数字，别让人以为「已经在占盘」
  Widget _versioningStep() {
    final scheme = Theme.of(context).colorScheme;
    final v = _config.versioning;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        SwitchListTile(
          contentPadding: EdgeInsets.zero,
          value: v.enabled,
          title: Text(
            tr('sync.version.switch'),
            style: const TextStyle(fontWeight: FontWeight.w600),
          ),
          subtitle: Text(
            tr('sync.version.desc'),
            style: TextStyle(
              fontSize: NasTokens.fontCaption,
              color: context.nasTextSecondary,
            ),
          ),
          onChanged: (on) => _applyVersioning(v.copyWith(enabled: on)),
        ),
        if (v.enabled) ...[
          const SizedBox(height: NasTokens.spaceSm),
          Row(
            children: [
              Expanded(
                child: TextField(
                  controller: _keepCountCtrl,
                  keyboardType: TextInputType.number,
                  decoration: InputDecoration(
                    labelText: tr('sync.version.keepCount'),
                    isDense: true,
                  ),
                  onChanged: (raw) => _applyVersioning(
                    v.copyWith(keepCount: int.tryParse(raw.trim()) ?? 10),
                  ),
                ),
              ),
              const SizedBox(width: NasTokens.spaceSm),
              Expanded(
                child: TextField(
                  controller: _keepDaysCtrl,
                  keyboardType: TextInputType.number,
                  decoration: InputDecoration(
                    labelText: tr('sync.version.keepDays'),
                    helperText: tr('sync.version.zeroUnlimited'),
                    isDense: true,
                  ),
                  onChanged: (raw) => _applyVersioning(
                    v.copyWith(keepDays: int.tryParse(raw.trim()) ?? 0),
                  ),
                ),
              ),
              const SizedBox(width: NasTokens.spaceSm),
              Expanded(
                child: TextField(
                  controller: _maxTotalCtrl,
                  keyboardType: const TextInputType.numberWithOptions(
                    decimal: true,
                  ),
                  decoration: InputDecoration(
                    labelText: tr('sync.version.maxTotal'),
                    helperText: tr('sync.version.zeroUnlimited'),
                    isDense: true,
                  ),
                  onChanged: (raw) {
                    final gb = double.tryParse(raw.trim()) ?? 0;
                    _applyVersioning(
                      v.copyWith(maxTotalMB: (gb * 1024).round()),
                    );
                  },
                ),
              ),
            ],
          ),
          const SizedBox(height: NasTokens.spaceMd),
          Container(
            padding: const EdgeInsets.all(NasTokens.spaceSm),
            decoration: BoxDecoration(
              color: scheme.surfaceContainerHighest.withValues(alpha: 0.5),
              borderRadius: BorderRadius.circular(NasTokens.radiusSm),
            ),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Icon(
                  Icons.info_outline,
                  size: 16,
                  color: context.nasTextSecondary,
                ),
                const SizedBox(width: NasTokens.spaceXs),
                Expanded(
                  child: Text(
                    tr('sync.version.tip'),
                    style: TextStyle(
                      fontSize: NasTokens.fontCaption,
                      color: context.nasTextSecondary,
                    ),
                  ),
                ),
              ],
            ),
          ),
        ],
      ],
    );
  }

  Widget _pathsStep() {
    final scheme = Theme.of(context).colorScheme;
    final local = _localDir.text.trim();
    final remote = _remotePath(_remoteDir.text);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            Expanded(
              child: TextField(
                controller: _localDir,
                decoration: InputDecoration(
                  labelText: tr('sync.localDir'),
                  hintText: tr('sync.wizard.localHint'),
                ),
                onChanged: (v) => _onLocalDirEdited(v),
              ),
            ),
            const SizedBox(width: NasTokens.spaceXs),
            IconButton(
              tooltip: tr('sync.wizard.pickDir'),
              onPressed: _pickLocal,
              icon: const Icon(Icons.folder_open_outlined),
            ),
          ],
        ),
        const SizedBox(height: NasTokens.spaceSm),
        Row(
          children: [
            Expanded(
              child: TextField(
                controller: _remoteDir,
                decoration: InputDecoration(
                  labelText: tr('sync.remoteDir'),
                  hintText: tr('sync.wizard.remoteHint'),
                ),
                onChanged: (v) => _onRemoteDirEdited(v),
              ),
            ),
            const SizedBox(width: NasTokens.spaceXs),
            IconButton(
              tooltip: tr('sync.picker.title'),
              onPressed: _pickRemote,
              icon: const Icon(Icons.drive_folder_upload_outlined),
            ),
          ],
        ),
        const SizedBox(height: NasTokens.spaceSm),
        if (_ignoreResult != null ||
            _ignoreImporting ||
            _remoteIgnoreResult != null ||
            _remoteIgnoreImporting) ...[
          _ignoreNoticeArea(),
          const SizedBox(height: NasTokens.spaceSm),
        ],
        NasCard(
          padding: const EdgeInsets.all(NasTokens.spaceMd),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                tr('sync.wizard.pathSummary'),
                style: const TextStyle(
                  fontSize: NasTokens.fontCaption,
                  fontWeight: FontWeight.w600,
                ),
              ),
              const SizedBox(height: NasTokens.spaceXs),
              Text(
                local.isEmpty && remote.isEmpty
                    ? tr('sync.wizard.required')
                    : '${local.isEmpty ? '—' : local}  →  NAS: ${remote.isEmpty ? '—' : remote}',
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontSize: NasTokens.fontCaption,
                  color: context.nasTextSecondary,
                ),
              ),
            ],
          ),
        ),
        const SizedBox(height: NasTokens.spaceSm),
        NasCard(
          padding: const EdgeInsets.fromLTRB(
            NasTokens.spaceMd,
            NasTokens.spaceXs,
            NasTokens.spaceXs,
            NasTokens.spaceXs,
          ),
          child: Row(
            children: [
              Icon(
                Icons.filter_alt_outlined,
                size: NasTokens.iconSm,
                color: scheme.primary,
              ),
              const SizedBox(width: NasTokens.spaceXs),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      tr('sync.wizard.filterTitle'),
                      style: const TextStyle(
                        fontSize: NasTokens.fontCaption,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                    Text(
                      _filterSummary(),
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: NasTokens.fontMicro,
                        color: context.nasTextSecondary,
                      ),
                    ),
                  ],
                ),
              ),
              // 目录选好后再看一遍过滤最顺手：跳回第 3 步，不另开对话框
              TextButton(
                onPressed: _goFilterStep,
                child: Text(tr('sync.filter.edit')),
              ),
            ],
          ),
        ),
        const SizedBox(height: NasTokens.spaceSm),
        Text(
          tr('sync.wizard.safety'),
          style: TextStyle(
            fontSize: NasTokens.fontCaption,
            color: scheme.onSurfaceVariant,
          ),
        ),
      ],
    );
  }
}