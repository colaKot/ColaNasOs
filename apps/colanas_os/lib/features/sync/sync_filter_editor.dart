import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';
import 'sync_engine.dart';
import 'sync_filter_rules.dart';
import 'sync_fs.dart';

/// 过滤界面确认后的结果（直接回填到任务上）
///
/// 上下行各一份规则：`include/exclude` 管上传（扫本地），
/// `includeRemote/excludeRemote` 管下载（扫 NAS）。
class SyncFilterDraft {
  const SyncFilterDraft({
    required this.include,
    required this.exclude,
    required this.includeRemote,
    required this.excludeRemote,
    required this.filter,
  });

  final List<String> include;
  final List<String> exclude;
  final List<String> includeRemote;
  final List<String> excludeRemote;
  final SyncFilterConfig filter;
}

/// 远端目录访问（注入点：默认走 API，测试可传假的，避免真的连服务端）
class SyncRemoteAccess {
  const SyncRemoteAccess();

  /// 列出远端某个相对路径下的**文件夹名**（不递归、不列文件）
  Future<List<String>> listDirs(String absPath) async {
    if (absPath.trim().isEmpty) return const <String>[];
    final res = await ApiSession.instance.client.filesList(path: absPath);
    return res.items
        .where((e) => e.dir)
        .map((e) => e.name)
        .toList(growable: false);
  }

  /// 远端过滤预览：按给定规则统计会被排除的文件数与体积
  Future<Map<String, dynamic>> preview({
    required String remoteDir,
    required List<String> include,
    required List<String> exclude,
    required SyncFilterConfig filter,
  }) =>
      ApiSession.instance.client.syncPreview(
        body: <String, dynamic>{
          'remoteDir': remoteDir,
          'include': include,
          'exclude': exclude,
          'filterConfig': filter.toJson(),
        },
      );
}

/// 过滤规则编辑器：基础模式（本地 / 远端两棵目录树）+ 高级模式（双端文本规则）。
///
/// 两种模式共用同一份配置：基础模式的勾选会实时换算成规则写进高级模式，
/// 高级模式改了规则切回来时目录树的勾选状态也跟着变 —— 不存在两套真相。
///
/// 上传与下载的规则是**分开的**：左边勾本地目录决定哪些文件往 NAS 传，
/// 右边勾 NAS 目录决定哪些文件往本地拉。默认两边一致，也可以各改各的。
class SyncFilterEditor extends StatefulWidget {
  const SyncFilterEditor({
    super.key,
    required this.localDir,
    this.remoteDir = '',
    required this.include,
    required this.exclude,
    this.includeRemote = const <String>[],
    this.excludeRemote = const <String>[],
    required this.filter,
    this.fs,
    this.remote,
    this.onChanged,
  });

  final String localDir;
  final String remoteDir;
  final List<String> include;
  final List<String> exclude;
  final List<String> includeRemote;
  final List<String> excludeRemote;
  final SyncFilterConfig filter;

  /// 注入点：默认用引擎里的实现，测试可传假的（避免真的读盘）
  final SyncFs? fs;

  /// 注入点：远端目录树 / 远端预览的数据来源
  final SyncRemoteAccess? remote;

  /// 规则/辅助过滤有改动时回调（内容与当前编辑器一致）
  final ValueChanged<SyncFilterDraft>? onChanged;

  @override
  State<SyncFilterEditor> createState() => _SyncFilterEditorState();
}

class _TestMatch {
  const _TestMatch({
    required this.path,
    required this.excluded,
    required this.remote,
    this.hit,
  });

  final String path;
  final bool excluded;
  final bool remote;
  final String? hit;
}

/// 快捷过滤的作用范围
enum _Scope {
  both,
  local,
  remote;

  bool get touchesLocal => this != _Scope.remote;
  bool get touchesRemote => this != _Scope.local;
}

class _SyncFilterEditorState extends State<SyncFilterEditor> {
  /// 预览最多检查这么多文件，再多就只算前一批（后面标「仅统计前 N 项」）
  static const int _previewLimit = 40000;

  late List<String> _include = <String>[...widget.include];
  late List<String> _exclude = <String>[...widget.exclude];
  late List<String> _includeRemote = _seedRemote(widget.includeRemote, widget.include);
  late List<String> _excludeRemote =
      _seedRemote(widget.excludeRemote, widget.exclude);
  late SyncFilterConfig _filter = widget.filter;

  /// 远端规则留空时沿用本地那份：老任务升级上来不用重配，行为也不变
  static List<String> _seedRemote(List<String> remote, List<String> local) {
    if (remote.isNotEmpty) return <String>[...remote];
    return <String>[...local];
  }

  late final TextEditingController _includeCtrl =
      TextEditingController(text: joinRuleLines(_include));
  late final TextEditingController _excludeCtrl =
      TextEditingController(text: joinRuleLines(_exclude));
  late final TextEditingController _includeRemoteCtrl =
      TextEditingController(text: joinRuleLines(_includeRemote));
  late final TextEditingController _excludeRemoteCtrl =
      TextEditingController(text: joinRuleLines(_excludeRemote));
  final TextEditingController _testCtrl = TextEditingController();

  bool _basic = true;
  _Scope _scope = _Scope.both;
  bool _testRemote = false;

  SyncFs get _fs => widget.fs ?? SyncEngine.instance.fs;

  SyncRemoteAccess get _remote => widget.remote ?? const SyncRemoteAccess();

  /// 规则编译缓存：目录树每个节点都要判断状态，不能每个节点重编译一遍正则
  SyncRuleSet _ruleSet = SyncRuleSet();
  SyncRuleSet _remoteRuleSet = SyncRuleSet();

  List<SyncLocalEntry>? _index;
  bool _indexLoading = false;
  bool _indexTruncated = false;
  SyncFilterPreview _preview = const SyncFilterPreview.unavailable();
  bool _previewing = false;
  int _previewToken = 0;
  Timer? _previewTimer;

  Map<String, dynamic>? _remotePreview;
  bool _remotePreviewing = false;
  bool _remotePreviewFailed = false;
  int _remoteToken = 0;
  Timer? _remoteTimer;

  _TestMatch? _test;

  @override
  void initState() {
    super.initState();
    // 写了包含规则（白名单）的任务属于高级用法：直接进高级模式，
    // 否则目录树看着「全选」会让人误以为全部都会同步
    _basic = widget.include.isEmpty && widget.includeRemote.isEmpty;
    _refreshRuleSet();
    if (widget.localDir.trim().isNotEmpty) {
      unawaited(_loadIndex());
    }
    if (widget.remoteDir.trim().isNotEmpty) {
      unawaited(_computeRemotePreview());
    }
  }

  @override
  void dispose() {
    _previewTimer?.cancel();
    _remoteTimer?.cancel();
    _includeCtrl.dispose();
    _excludeCtrl.dispose();
    _includeRemoteCtrl.dispose();
    _excludeRemoteCtrl.dispose();
    _testCtrl.dispose();
    super.dispose();
  }

  @override
  void didUpdateWidget(SyncFilterEditor oldWidget) {
    super.didUpdateWidget(oldWidget);
    // 向导自动导入忽略规则后会从外部换掉规则列表：采纳外部值并刷新规则集/控制器。
    var rulesChanged = false;
    bool differs(List<String> a, List<String> b) {
      if (a.length != b.length) return true;
      for (var i = 0; i < a.length; i += 1) {
        if (a[i].trim() != b[i].trim()) return true;
      }
      return false;
    }

    if (differs(widget.include, _include)) {
      _include = <String>[...widget.include];
      _includeCtrl.text = joinRuleLines(_include);
      rulesChanged = true;
    }
    if (differs(widget.exclude, _exclude)) {
      _exclude = <String>[...widget.exclude];
      _excludeCtrl.text = joinRuleLines(_exclude);
      rulesChanged = true;
    }
    // 远端两个 props 都为空表示「沿用本地规则」（老任务/未传远端规则），不据此清空内部值。
    if ((widget.includeRemote.isNotEmpty || widget.excludeRemote.isNotEmpty) &&
        differs(widget.includeRemote, _includeRemote)) {
      _includeRemote = <String>[...widget.includeRemote];
      _includeRemoteCtrl.text = joinRuleLines(_includeRemote);
      rulesChanged = true;
    }
    if ((widget.includeRemote.isNotEmpty || widget.excludeRemote.isNotEmpty) &&
        differs(widget.excludeRemote, _excludeRemote)) {
      _excludeRemote = <String>[...widget.excludeRemote];
      _excludeRemoteCtrl.text = joinRuleLines(_excludeRemote);
      rulesChanged = true;
    }
    if (rulesChanged) {
      _refreshRuleSet();
      _schedulePreview();
      _scheduleRemotePreview();
    }
    // 向导里本地目录可能在这一步才选：换目录就重扫索引
    if (oldWidget.localDir != widget.localDir) {
      _index = null;
      _preview = const SyncFilterPreview.unavailable();
      _indexLoading = false;
      if (widget.localDir.trim().isNotEmpty) unawaited(_loadIndex());
    }
    if (oldWidget.remoteDir != widget.remoteDir) {
      _remotePreview = null;
      _remotePreviewFailed = false;
      if (widget.remoteDir.trim().isNotEmpty) {
        unawaited(_computeRemotePreview());
      } else if (mounted) {
        setState(() {});
      }
    }
  }

  // ---------------------------------------------------------------- 预览统计

  String _abs(String rel) {
    final root = widget.localDir.replaceAll(RegExp(r'[/\\]+$'), '');
    if (rel.isEmpty) return root;
    final sep = root.contains('\\') ? '\\' : '/';
    return '$root$sep${rel.replaceAll('/', sep)}';
  }

  Future<void> _loadIndex() async {
    if (!mounted) return;
    setState(() => _indexLoading = true);
    try {
      final entries = await _fs.scan(
        widget.localDir,
        limit: _previewLimit,
      );
      if (!mounted) return;
      setState(() {
        _index = entries;
        _indexLoading = false;
        _indexTruncated = entries.length >= _previewLimit;
      });
      unawaited(_computePreview());
    } catch (_) {
      if (!mounted) return;
      setState(() {
        _index = null;
        _indexLoading = false;
        _preview = const SyncFilterPreview.unavailable();
      });
    }
  }

  void _schedulePreview() {
    _previewTimer?.cancel();
    _previewTimer = Timer(
      const Duration(milliseconds: 350),
      () => unawaited(_computePreview()),
    );
  }

  /// 分块算：几万个文件一次性跑完会卡住界面，每 4000 条让一帧
  Future<void> _computePreview() async {
    final entries = _index;
    if (entries == null) {
      if (mounted) {
        setState(() => _preview = const SyncFilterPreview.unavailable());
      }
      return;
    }
    final token = ++_previewToken;
    setState(() => _previewing = true);

    final rules = SyncRuleSet(include: _include, exclude: _exclude);
    final filter = _filter;
    var files = 0;
    var bytes = 0;
    for (var i = 0; i < entries.length; i += 1) {
      final e = entries[i];
      if (!rules.allows(e.path) || filterExcluded(e.path, e.size, filter)) {
        files += 1;
        bytes += e.size;
      }
      if (i != 0 && i % 4000 == 0) {
        await Future<void>.delayed(Duration.zero);
        if (!mounted || token != _previewToken) return;
      }
    }
    if (!mounted || token != _previewToken) return;
    setState(() {
      _preview = SyncFilterPreview(
        files: files,
        bytes: bytes,
        scanned: entries.length,
        truncated: _indexTruncated,
      );
      _previewing = false;
    });
  }

  void _scheduleRemotePreview() {
    _remoteTimer?.cancel();
    _remoteTimer = Timer(
      const Duration(milliseconds: 600),
      () => unawaited(_computeRemotePreview()),
    );
  }

  /// 远端统计要走 NAS 扫盘，改动停下来再算，别每敲一个字都扫一遍
  Future<void> _computeRemotePreview() async {
    if (widget.remoteDir.trim().isEmpty) {
      if (mounted) {
        setState(() {
          _remotePreview = null;
          _remotePreviewing = false;
          _remotePreviewFailed = false;
        });
      }
      return;
    }
    final token = ++_remoteToken;
    setState(() {
      _remotePreviewing = true;
      _remotePreviewFailed = false;
    });
    try {
      final res = await _remote.preview(
        remoteDir: widget.remoteDir,
        include: _includeRemote,
        exclude: _excludeRemote,
        filter: _filter,
      );
      if (!mounted || token != _remoteToken) return;
      setState(() {
        _remotePreview = res;
        _remotePreviewing = false;
      });
    } catch (_) {
      if (!mounted || token != _remoteToken) return;
      setState(() {
        _remotePreview = null;
        _remotePreviewing = false;
        _remotePreviewFailed = true;
      });
    }
  }

  /// 规则变化后统一收口：重建编译缓存、刷新测试结果（在 setState 内调用）
  void _refreshRuleSet() {
    _ruleSet = SyncRuleSet(include: _include, exclude: _exclude);
    _remoteRuleSet = SyncRuleSet(
      include: _includeRemote,
      exclude: _excludeRemote,
    );
    final path = _testCtrl.text.trim();
    if (path.isEmpty) {
      _test = null;
      return;
    }
    final rules = _testRemote ? _remoteRuleSet : _ruleSet;
    _test = _TestMatch(
      path: path,
      excluded: !rules.allows(path),
      remote: _testRemote,
      hit: rules.excludeHit(path) ?? rules.includeHit(path),
    );
  }

  /// 把当前内容回传给向导（父级据此保存任务）
  void _notify() {
    widget.onChanged?.call(
      SyncFilterDraft(
        include: List<String>.of(_include),
        exclude: List<String>.of(_exclude),
        includeRemote: List<String>.of(_includeRemote),
        excludeRemote: List<String>.of(_excludeRemote),
        filter: _filter,
      ),
    );
  }

  /// 改动统一收尾：两边预览 + 回传
  void _afterRuleChange() {
    _schedulePreview();
    _scheduleRemotePreview();
    _notify();
  }

  // ------------------------------------------------------------------ 目录树

  void _toggleDir(String rel, {required bool excluded, required bool remote}) {
    setState(() {
      if (remote) {
        _excludeRemote = toggleDirRule(
          _excludeRemote,
          rel,
          excluded: excluded,
        );
        _excludeRemoteCtrl.text = joinRuleLines(_excludeRemote);
      } else {
        _exclude = toggleDirRule(_exclude, rel, excluded: excluded);
        _excludeCtrl.text = joinRuleLines(_exclude);
      }
      _refreshRuleSet();
    });
    _afterRuleChange();
  }

  /// 只同步这一层：本目录同步，下面的子目录全部排除
  void _onlySyncDir(String rel, {required bool remote}) {
    setState(() {
      var list = remote ? _excludeRemote : _exclude;
      list = toggleDirRule(list, rel, excluded: false);
      if (!hasSyncRule(list, '/$rel/*/')) {
        list = addSyncRules(list, <String>['/$rel/*/']);
      }
      if (remote) {
        _excludeRemote = list;
        _excludeRemoteCtrl.text = joinRuleLines(list);
      } else {
        _exclude = list;
        _excludeCtrl.text = joinRuleLines(list);
      }
      _refreshRuleSet();
    });
    _afterRuleChange();
  }

  /// 添加一条「任意层级」规则：同名目录在哪个层级都排除
  void _addGlobalRule(String name, {required bool remote}) {
    setState(() {
      final next = addSyncRules(
        remote ? _excludeRemote : _exclude,
        <String>['$name/'],
      );
      if (remote) {
        _excludeRemote = next;
        _excludeRemoteCtrl.text = joinRuleLines(next);
      } else {
        _exclude = next;
        _excludeCtrl.text = joinRuleLines(next);
      }
      _refreshRuleSet();
    });
    _afterRuleChange();
  }

  // -------------------------------------------------------------- 快捷过滤组

  /// 勾选状态按「作用范围」里的每一端都要有才算全选
  bool? _categoryValue(SyncRuleCategory category) {
    final ends = <List<String>>[
      if (_scope.touchesLocal) _exclude,
      if (_scope.touchesRemote) _excludeRemote,
    ];
    final total = category.rules.length;
    var minSelected = total;
    for (final rules in ends) {
      final selected = category.rules.where((r) => hasSyncRule(rules, r)).length;
      if (selected < minSelected) minSelected = selected;
    }
    if (minSelected == 0) return false;
    return minSelected == total ? true : null;
  }

  bool _ruleValue(String rule) {
    final ends = <List<String>>[
      if (_scope.touchesLocal) _exclude,
      if (_scope.touchesRemote) _excludeRemote,
    ];
    return ends.every((rules) => hasSyncRule(rules, rule));
  }

  void _toggleCategory(SyncRuleCategory category, {required bool selected}) {
    setState(() {
      if (_scope.touchesLocal) {
        _exclude = selected
            ? addSyncRules(_exclude, category.rules)
            : removeSyncRules(_exclude, category.rules);
        _excludeCtrl.text = joinRuleLines(_exclude);
      }
      if (_scope.touchesRemote) {
        _excludeRemote = selected
            ? addSyncRules(_excludeRemote, category.rules)
            : removeSyncRules(_excludeRemote, category.rules);
        _excludeRemoteCtrl.text = joinRuleLines(_excludeRemote);
      }
      _refreshRuleSet();
    });
    _afterRuleChange();
  }

  void _togglePresetRule(String rule, {required bool selected}) {
    setState(() {
      if (_scope.touchesLocal) {
        _exclude = selected
            ? addSyncRules(_exclude, <String>[rule])
            : removeSyncRules(_exclude, <String>[rule]);
        _excludeCtrl.text = joinRuleLines(_exclude);
      }
      if (_scope.touchesRemote) {
        _excludeRemote = selected
            ? addSyncRules(_excludeRemote, <String>[rule])
            : removeSyncRules(_excludeRemote, <String>[rule]);
        _excludeRemoteCtrl.text = joinRuleLines(_excludeRemote);
      }
      _refreshRuleSet();
    });
    _afterRuleChange();
  }

  // ------------------------------------------------------------------ 规则编辑

  void _onRuleTextChanged(
    String text, {
    required bool include,
    required bool remote,
  }) {
    final parsed = parseRuleLines(text);
    setState(() {
      if (remote) {
        if (include) {
          _includeRemote = parsed;
        } else {
          _excludeRemote = parsed;
        }
      } else {
        if (include) {
          _include = parsed;
        } else {
          _exclude = parsed;
        }
      }
      _refreshRuleSet();
    });
    _afterRuleChange();
  }

  Future<void> _restoreDefaults() async {
    final ok = await NasConfirmDialog.show(
      context,
      title: tr('sync.filter.restoreConfirmTitle'),
      message: tr('sync.filter.restoreConfirmBody'),
      confirmText: tr('sync.filter.restore'),
    );
    if (!ok || !mounted) return;
    setState(() {
      final defaults = defaultSyncExcludeRules();
      _exclude = <String>[...defaults];
      _excludeRemote = <String>[...defaults];
      _excludeCtrl.text = joinRuleLines(_exclude);
      _excludeRemoteCtrl.text = joinRuleLines(_excludeRemote);
      _refreshRuleSet();
    });
    _afterRuleChange();
  }

  /// 一键把本地那份规则抄到远端
  void _syncBothEnds() {
    setState(() {
      _includeRemote = <String>[..._include];
      _excludeRemote = <String>[..._exclude];
      _includeRemoteCtrl.text = joinRuleLines(_includeRemote);
      _excludeRemoteCtrl.text = joinRuleLines(_excludeRemote);
      _refreshRuleSet();
    });
    _afterRuleChange();
    NasSnack.show(context, tr('sync.filter.syncBoth.done'));
  }

  void _copyRules({required bool toRemote}) {
    setState(() {
      if (toRemote) {
        _includeRemote = <String>[..._include];
        _excludeRemote = <String>[..._exclude];
        _includeRemoteCtrl.text = joinRuleLines(_includeRemote);
        _excludeRemoteCtrl.text = joinRuleLines(_excludeRemote);
      } else {
        _include = <String>[..._includeRemote];
        _exclude = <String>[..._excludeRemote];
        _includeCtrl.text = joinRuleLines(_include);
        _excludeCtrl.text = joinRuleLines(_exclude);
      }
      _refreshRuleSet();
    });
    _afterRuleChange();
    NasSnack.show(
      context,
      tr(toRemote ? 'sync.filter.copy.toRemoteDone' : 'sync.filter.copy.toLocalDone'),
    );
  }

  void _runTest() {
    setState(_refreshRuleSet);
  }

  void _setTestEnd(bool remote) {
    setState(() {
      _testRemote = remote;
      _refreshRuleSet();
    });
  }

  Future<void> _openAuxFilter() async {
    final next = await showDialog<SyncFilterConfig>(
      context: context,
      builder: (_) => _AuxFilterDialog(initial: _filter),
    );
    if (next == null) return;
    setState(() => _filter = next);
    _afterRuleChange();
  }

  // --------------------------------------------------------------------- UI

  @override
  Widget build(BuildContext context) {
    // 高度由父级给（向导第三步用固定高度），这里只负责把三段铺满
    return Column(
      children: [
        _header(),
        const Divider(height: 1),
        Expanded(child: _basic ? _basicBody() : _advancedBody()),
        const Divider(height: 1),
        _footer(),
      ],
    );
  }

  Widget _header() {
    return Padding(
      padding: const EdgeInsets.fromLTRB(
        NasTokens.spaceLg,
        NasTokens.spaceSm,
        NasTokens.spaceMd,
        NasTokens.spaceSm,
      ),
      child: Row(
        children: [
          const Icon(Icons.filter_alt_outlined, size: NasTokens.iconMd),
          const SizedBox(width: NasTokens.spaceSm),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  tr('sync.filter.title'),
                  style: const TextStyle(
                    fontSize: NasTokens.fontSubtitle,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                const SizedBox(height: 2),
                Text(
                  tr('sync.filter.subtitle'),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: NasTokens.fontMicro,
                    color: context.nasTextSecondary,
                  ),
                ),
              ],
            ),
          ),
          SegmentedButton<bool>(
            showSelectedIcon: false,
            style: const ButtonStyle(
              visualDensity: VisualDensity.compact,
              tapTargetSize: MaterialTapTargetSize.shrinkWrap,
            ),
            segments: [
              ButtonSegment(
                value: true,
                label: Text(tr('sync.filter.mode.basic')),
              ),
              ButtonSegment(
                value: false,
                label: Text(tr('sync.filter.mode.advanced')),
              ),
            ],
            selected: {_basic},
            onSelectionChanged: (v) => setState(() => _basic = v.first),
          ),
          const SizedBox(width: NasTokens.spaceXs),
          TextButton.icon(
            onPressed: _syncBothEnds,
            icon: const Icon(Icons.sync_alt, size: NasTokens.iconSm),
            label: Text(tr('sync.filter.syncBoth')),
          ),
          TextButton.icon(
            onPressed: _restoreDefaults,
            icon: const Icon(Icons.restart_alt, size: NasTokens.iconSm),
            label: Text(tr('sync.filter.restore')),
          ),
        ],
      ),
    );
  }

  // ------------------------------------------------------------- 基础模式

  Widget _basicBody() {
    return Padding(
      padding: const EdgeInsets.all(NasTokens.spaceMd),
      child: LayoutBuilder(
        builder: (context, c) {
          // 目录树两栏可拖拽；快捷过滤固定占右边一小块
          final presetWidth = (c.maxWidth * 0.26).clamp(220.0, 320.0).toDouble();
          final treeWidth =
              (c.maxWidth - presetWidth - NasTokens.spaceMd).toDouble();
          return Row(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Expanded(
                child: _ResizableTrees(
                  width: treeWidth,
                  left: _treePanel(
                    title: tr('sync.filter.tree.local'),
                    path: widget.localDir,
                    emptyHint: tr('sync.filter.tree.noDirHint'),
                    noPathHint: tr('sync.filter.tree.noDir'),
                    remote: false,
                  ),
                  right: _treePanel(
                    title: tr('sync.filter.tree.remote'),
                    path: widget.remoteDir,
                    emptyHint: tr('sync.filter.tree.noRemoteHint'),
                    noPathHint: tr('sync.filter.tree.noRemote'),
                    remote: true,
                  ),
                ),
              ),
              const SizedBox(width: NasTokens.spaceMd),
              SizedBox(width: presetWidth, child: _presetPanel()),
            ],
          );
        },
      ),
    );
  }

  Widget _treePanel({
    required String title,
    required String path,
    required String emptyHint,
    required String noPathHint,
    required bool remote,
  }) {
    final scheme = Theme.of(context).colorScheme;
    final hasPath = path.trim().isNotEmpty;
    return Container(
      decoration: BoxDecoration(
        color: scheme.surfaceContainerLow,
        borderRadius: BorderRadius.circular(NasTokens.radiusMd),
        border: Border.all(color: scheme.outlineVariant),
      ),
      clipBehavior: Clip.antiAlias,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(
              NasTokens.spaceMd,
              NasTokens.spaceSm,
              NasTokens.spaceMd,
              NasTokens.spaceXs,
            ),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    Icon(
                      remote ? Icons.cloud_outlined : Icons.computer_outlined,
                      size: NasTokens.iconSm,
                      color: scheme.primary,
                    ),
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
                    Text(
                      tr(
                        remote
                            ? 'sync.filter.tree.badgeRemote'
                            : 'sync.filter.tree.badgeLocal',
                      ),
                      style: TextStyle(
                        fontSize: NasTokens.fontMicro,
                        color: context.nasTextSecondary,
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 2),
                Text(
                  hasPath ? path : noPathHint,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: NasTokens.fontMicro,
                    color: context.nasTextSecondary,
                  ),
                ),
                if ((remote ? _includeRemote : _include).isNotEmpty)
                  Padding(
                    padding: const EdgeInsets.only(top: 2),
                    child: Text(
                      tr('sync.filter.tree.includeWarn'),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: 9,
                        color: Theme.of(context).colorScheme.error,
                      ),
                    ),
                  ),
              ],
            ),
          ),
          const Divider(height: 1),
          Expanded(
            child: hasPath
                ? _DirTree(
                    key: ValueKey<String>('${remote ? 'r' : 'l'}:$path'),
                    remote: remote,
                    rootLabel: remote
                        ? tr('sync.filter.tree.remoteRoot')
                        : tr('sync.filter.tree.root'),
                    exclude: remote ? _excludeRemote : _exclude,
                    ruleSet: remote ? _remoteRuleSet : _ruleSet,
                    loader: (rel) => remote
                        ? _remote.listDirs(_joinRemote(rel))
                        : _localDirs(rel),
                    onToggle: (rel, excluded) =>
                        _toggleDir(rel, excluded: excluded, remote: remote),
                    onOnlyThis: (rel) => _onlySyncDir(rel, remote: remote),
                    onAddGlobal: (name) =>
                        _addGlobalRule(name, remote: remote),
                  )
                : Center(
                    child: Padding(
                      padding: const EdgeInsets.all(NasTokens.spaceMd),
                      child: Text(
                        emptyHint,
                        textAlign: TextAlign.center,
                        style: TextStyle(
                          fontSize: NasTokens.fontCaption,
                          color: context.nasTextSecondary,
                        ),
                      ),
                    ),
                  ),
          ),
        ],
      ),
    );
  }

  String _joinRemote(String rel) {
    final root = widget.remoteDir.trim().replaceAll(RegExp(r'/+$'), '');
    if (rel.isEmpty) return root;
    return '$root/$rel';
  }

  Future<List<String>> _localDirs(String rel) async {
    final nodes = await _fs.listDirs(_abs(rel));
    return nodes.map((e) => e.name).toList(growable: false);
  }

  Widget _presetPanel() {
    // 用 NasCard 而不是自绘容器：卡片内部自带透明 Material，
    // ExpansionTile / CheckboxListTile 的水波纹才不会被背景色盖掉
    return NasCard(
      padding: EdgeInsets.zero,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(
              NasTokens.spaceMd,
              NasTokens.spaceSm,
              NasTokens.spaceMd,
              NasTokens.spaceXs,
            ),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  tr('sync.filter.presets.title'),
                  style: const TextStyle(
                    fontSize: NasTokens.fontCaption,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                const SizedBox(height: 2),
                Text(
                  tr('sync.filter.presets.hint'),
                  style: TextStyle(
                    fontSize: NasTokens.fontMicro,
                    color: context.nasTextSecondary,
                  ),
                ),
              ],
            ),
          ),
          const Divider(height: 1),
          Expanded(
            child: ListView(
              padding: const EdgeInsets.only(bottom: NasTokens.spaceXs),
              children: [
                for (final category in syncRuleCategories)
                  _categoryTile(category),
              ],
            ),
          ),
          const Divider(height: 1),
          Padding(
            padding: const EdgeInsets.fromLTRB(
              NasTokens.spaceSm,
              NasTokens.spaceXs,
              NasTokens.spaceSm,
              NasTokens.spaceSm,
            ),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  tr('sync.filter.scope.title'),
                  style: TextStyle(
                    fontSize: NasTokens.fontMicro,
                    color: context.nasTextSecondary,
                  ),
                ),
                const SizedBox(height: 4),
                SegmentedButton<_Scope>(
                  showSelectedIcon: false,
                  style: const ButtonStyle(
                    visualDensity: VisualDensity.compact,
                    tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                  ),
                  segments: [
                    ButtonSegment(
                      value: _Scope.both,
                      label: Text(tr('sync.filter.scope.both')),
                    ),
                    ButtonSegment(
                      value: _Scope.local,
                      label: Text(tr('sync.filter.scope.local')),
                    ),
                    ButtonSegment(
                      value: _Scope.remote,
                      label: Text(tr('sync.filter.scope.remote')),
                    ),
                  ],
                  selected: {_scope},
                  onSelectionChanged: (v) => setState(() => _scope = v.first),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _categoryTile(SyncRuleCategory category) {
    final total = category.rules.length;
    final value = _categoryValue(category);
    var selected = total;
    if (_scope.touchesLocal) {
      final n = category.rules.where((r) => hasSyncRule(_exclude, r)).length;
      if (n < selected) selected = n;
    }
    if (_scope.touchesRemote) {
      final n =
          category.rules.where((r) => hasSyncRule(_excludeRemote, r)).length;
      if (n < selected) selected = n;
    }

    return ExpansionTile(
      tilePadding: const EdgeInsets.symmetric(horizontal: NasTokens.spaceSm),
      childrenPadding: const EdgeInsets.only(bottom: NasTokens.spaceXs),
      visualDensity: VisualDensity.compact,
      leading: Checkbox(
        value: value,
        tristate: true,
        visualDensity: VisualDensity.compact,
        materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
        onChanged: (_) =>
            _toggleCategory(category, selected: value != true),
      ),
      title: Text(
        tr(category.titleKey),
        style: const TextStyle(fontSize: NasTokens.fontCaption),
      ),
      subtitle: Text(
        '$selected/$total',
        style: TextStyle(
          fontSize: NasTokens.fontMicro,
          color: context.nasTextSecondary,
        ),
      ),
      children: [
        for (final rule in category.rules)
          CheckboxListTile(
            dense: true,
            visualDensity: VisualDensity.compact,
            contentPadding: const EdgeInsets.only(
              left: NasTokens.spaceLg,
              right: NasTokens.spaceSm,
            ),
            controlAffinity: ListTileControlAffinity.leading,
            value: _ruleValue(rule),
            onChanged: (v) => _togglePresetRule(rule, selected: v == true),
            title: Text(
              rule,
              style: const TextStyle(
                fontSize: NasTokens.fontMicro,
                fontFamily: 'Consolas',
                fontFamilyFallback: ['monospace'],
              ),
            ),
          ),
      ],
    );
  }

  // ------------------------------------------------------------- 高级模式

  Widget _advancedBody() {
    return Padding(
      padding: const EdgeInsets.all(NasTokens.spaceMd),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _syntaxCard(),
          const SizedBox(height: NasTokens.spaceXs),
          Row(
            children: [
              OutlinedButton.icon(
                onPressed: _openAuxFilter,
                icon: const Icon(Icons.rule_folder_outlined, size: NasTokens.iconSm),
                label: Text(tr('sync.filter.aux.open')),
              ),
              const SizedBox(width: NasTokens.spaceSm),
              Expanded(
                child: Text(
                  '${_auxSummary()} · ${tr('sync.filter.aux.shared')}',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: NasTokens.fontMicro,
                    color: context.nasTextSecondary,
                  ),
                ),
              ),
            ],
          ),
          const SizedBox(height: NasTokens.spaceXs),
          Expanded(
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Expanded(
                  child: _rulesSide(
                    title: tr('sync.filter.localRules'),
                    icon: Icons.computer_outlined,
                    includeCtrl: _includeCtrl,
                    excludeCtrl: _excludeCtrl,
                    remote: false,
                    copyLabel: tr('sync.filter.copy.toRemote'),
                    onCopy: () => _copyRules(toRemote: true),
                  ),
                ),
                const SizedBox(width: NasTokens.spaceSm),
                Expanded(
                  child: _rulesSide(
                    title: tr('sync.filter.remoteRules'),
                    icon: Icons.cloud_outlined,
                    includeCtrl: _includeRemoteCtrl,
                    excludeCtrl: _excludeRemoteCtrl,
                    remote: true,
                    copyLabel: tr('sync.filter.copy.toLocal'),
                    onCopy: () => _copyRules(toRemote: false),
                  ),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _rulesSide({
    required String title,
    required IconData icon,
    required TextEditingController includeCtrl,
    required TextEditingController excludeCtrl,
    required bool remote,
    required String copyLabel,
    required VoidCallback onCopy,
  }) {
    final scheme = Theme.of(context).colorScheme;
    final includeList = remote ? _includeRemote : _include;
    final excludeList = remote ? _excludeRemote : _exclude;
    final includeError = validateSyncRules(includeList);
    final excludeError = validateSyncRules(excludeList);
    return Container(
      decoration: BoxDecoration(
        color: scheme.surfaceContainerLow,
        borderRadius: BorderRadius.circular(NasTokens.radiusMd),
        border: Border.all(color: scheme.outlineVariant),
      ),
      clipBehavior: Clip.antiAlias,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(
              NasTokens.spaceMd,
              NasTokens.spaceXs,
              NasTokens.spaceXs,
              NasTokens.spaceXs,
            ),
            child: Row(
              children: [
                Icon(icon, size: NasTokens.iconSm, color: scheme.primary),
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
                TextButton.icon(
                  onPressed: onCopy,
                  style: TextButton.styleFrom(
                    visualDensity: VisualDensity.compact,
                    tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                  ),
                  icon: const Icon(Icons.content_copy_outlined, size: 14),
                  label: Text(
                    copyLabel,
                    style: const TextStyle(fontSize: NasTokens.fontMicro),
                  ),
                ),
              ],
            ),
          ),
          const Divider(height: 1),
          Expanded(
            flex: 2,
            child: _ruleBox(
              title: tr('sync.filter.include.title'),
              count: includeList.length,
              error: includeError,
              controller: includeCtrl,
              hint: tr('sync.filter.include.hint'),
              onChanged: (v) =>
                  _onRuleTextChanged(v, include: true, remote: remote),
              onClear: () {
                includeCtrl.clear();
                _onRuleTextChanged('', include: true, remote: remote);
              },
            ),
          ),
          const Divider(height: 1),
          Expanded(
            flex: 3,
            child: _ruleBox(
              title: tr('sync.filter.exclude.title'),
              count: excludeList.length,
              error: excludeError,
              controller: excludeCtrl,
              hint: tr('sync.filter.exclude.hint'),
              onChanged: (v) =>
                  _onRuleTextChanged(v, include: false, remote: remote),
              onClear: () {
                excludeCtrl.clear();
                _onRuleTextChanged('', include: false, remote: remote);
              },
            ),
          ),
        ],
      ),
    );
  }

  Widget _ruleBox({
    required String title,
    required int count,
    required String? error,
    required TextEditingController controller,
    required String hint,
    required ValueChanged<String> onChanged,
    required VoidCallback onClear,
  }) {
    final scheme = Theme.of(context).colorScheme;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(
            NasTokens.spaceSm,
            2,
            NasTokens.spaceXs,
            2,
          ),
          child: Row(
            children: [
              Expanded(
                child: Text(
                  title,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    fontSize: NasTokens.fontMicro,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
              Text(
                '$count',
                style: TextStyle(
                  fontSize: NasTokens.fontMicro,
                  color: context.nasTextSecondary,
                ),
              ),
              IconButton(
                tooltip: tr('sync.filter.clear'),
                visualDensity: VisualDensity.compact,
                iconSize: NasTokens.iconSm,
                padding: EdgeInsets.zero,
                constraints: const BoxConstraints(minWidth: 24, minHeight: 24),
                onPressed: count == 0 ? null : onClear,
                icon: const Icon(Icons.delete_sweep_outlined),
              ),
            ],
          ),
        ),
        const Divider(height: 1),
        Expanded(
          child: _RuleTextArea(
            controller: controller,
            hintText: hint,
            onChanged: onChanged,
          ),
        ),
        if (error != null)
          Padding(
            padding: const EdgeInsets.symmetric(
              horizontal: NasTokens.spaceSm,
              vertical: 2,
            ),
            child: Text(
              tr(error),
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                fontSize: NasTokens.fontMicro,
                color: scheme.error,
              ),
            ),
          ),
      ],
    );
  }

  Widget _syntaxCard() {
    final scheme = Theme.of(context).colorScheme;
    return Container(
      padding: const EdgeInsets.symmetric(
        horizontal: NasTokens.spaceMd,
        vertical: NasTokens.spaceXs,
      ),
      decoration: BoxDecoration(
        color: scheme.primary.withValues(alpha: 0.06),
        borderRadius: BorderRadius.circular(NasTokens.radiusMd),
        border: Border.all(color: scheme.primary.withValues(alpha: 0.24)),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Icon(Icons.info_outline, size: NasTokens.iconSm, color: scheme.primary),
              const SizedBox(width: NasTokens.spaceXs),
              Expanded(
                child: Text(
                  tr('sync.filter.syntax.priority'),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: NasTokens.fontMicro,
                    color: scheme.primary,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
            ],
          ),
          const SizedBox(height: 2),
          Wrap(
            spacing: NasTokens.spaceSm,
            runSpacing: 2,
            children: [
              for (final key in const [
                'sync.filter.syntax.star',
                'sync.filter.syntax.deep',
                'sync.filter.syntax.single',
                'sync.filter.syntax.root',
                'sync.filter.syntax.comment',
                'sync.filter.syntax.negate',
                'sync.filter.syntax.escape',
              ])
                Text(
                  tr(key),
                  style: TextStyle(
                    fontSize: NasTokens.fontMicro,
                    color: context.nasTextSecondary,
                  ),
                ),
            ],
          ),
        ],
      ),
    );
  }

  String _auxSummary() {
    final parts = <String>[];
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
    return parts.isEmpty ? tr('sync.filter.aux.off') : parts.join(' · ');
  }

  // ------------------------------------------------------------------ 底部

  Widget _footer() {
    final scheme = Theme.of(context).colorScheme;
    return Padding(
      padding: const EdgeInsets.fromLTRB(
        NasTokens.spaceLg,
        NasTokens.spaceXs,
        NasTokens.spaceMd,
        NasTokens.spaceXs,
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            children: [
              Expanded(child: _previewLine(local: true)),
              const SizedBox(width: NasTokens.spaceSm),
              Expanded(child: _previewLine(local: false)),
            ],
          ),
          const SizedBox(height: NasTokens.spaceXs),
          Row(
            children: [
              Icon(
                Icons.fact_check_outlined,
                size: NasTokens.iconSm,
                color: context.nasTextSecondary,
              ),
              const SizedBox(width: NasTokens.spaceXs),
              SizedBox(
                width: 240,
                child: TextField(
                  controller: _testCtrl,
                  style: const TextStyle(fontSize: NasTokens.fontCaption),
                  decoration: InputDecoration(
                    isDense: true,
                    prefixIcon: const Icon(Icons.search, size: 16),
                    labelText: tr('sync.filter.test.label'),
                    hintText: tr('sync.filter.test.hint'),
                  ),
                  onChanged: (_) => _runTest(),
                  onSubmitted: (_) => _runTest(),
                ),
              ),
              const SizedBox(width: NasTokens.spaceXs),
              SegmentedButton<bool>(
                showSelectedIcon: false,
                style: const ButtonStyle(
                  visualDensity: VisualDensity.compact,
                  tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                ),
                segments: [
                  ButtonSegment(
                    value: false,
                    label: Text(tr('sync.filter.tree.localShort')),
                  ),
                  ButtonSegment(
                    value: true,
                    label: Text(tr('sync.filter.tree.remoteShort')),
                  ),
                ],
                selected: {_testRemote},
                onSelectionChanged: (v) => _setTestEnd(v.first),
              ),
              const SizedBox(width: NasTokens.spaceXs),
              Expanded(
                child: Text(
                  _testText(),
                  maxLines: 2,
                  style: TextStyle(
                    fontSize: NasTokens.fontMicro,
                    color: _test == null
                        ? context.nasTextSecondary
                        : (_test!.excluded ? scheme.error : context.nasSuccess),
                  ),
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _previewLine({required bool local}) {
    final busy = local ? (_indexLoading || _previewing) : _remotePreviewing;
    return Row(
      children: [
        if (busy)
          const Padding(
            padding: EdgeInsets.only(right: NasTokens.spaceXs),
            child: SizedBox(
              width: 12,
              height: 12,
              child: CircularProgressIndicator(strokeWidth: 2),
            ),
          )
        else
          Icon(
            Icons.visibility_outlined,
            size: 14,
            color: context.nasTextSecondary,
          ),
        const SizedBox(width: NasTokens.spaceXs),
        Flexible(
          child: Text(
            local ? _previewText() : _remotePreviewText(),
            maxLines: 2,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              fontSize: NasTokens.fontMicro,
              color: context.nasTextSecondary,
            ),
          ),
        ),
      ],
    );
  }

  String _previewText() {
    final head = tr('sync.filter.preview.local');
    if (widget.localDir.trim().isEmpty) {
      return '$head：${tr('sync.filter.preview.noDir')}';
    }
    if (_indexLoading) return '$head：${tr('sync.filter.preview.counting')}';
    if (_index == null) return '$head：${tr('sync.filter.preview.unavailable')}';
    if (_preview.files == 0) return '$head：${tr('sync.filter.preview.none')}';
    final text = '$head：${tr('sync.filter.preview.result', {
      'files': '${_preview.files}',
      'size': formatBytes(_preview.bytes),
    })}';
    if (!_preview.truncated) return text;
    return '$text · ${tr('sync.filter.preview.truncated', {'count': '${_preview.scanned}'})}';
  }

  String _remotePreviewText() {
    final head = tr('sync.filter.preview.remote');
    if (widget.remoteDir.trim().isEmpty) {
      return '$head：${tr('sync.filter.preview.remoteNoDir')}';
    }
    if (_remotePreviewing) return '$head：${tr('sync.filter.preview.counting')}';
    if (_remotePreviewFailed) {
      return '$head：${tr('sync.filter.preview.remoteUnavailable')}';
    }
    final data = _remotePreview;
    if (data == null) return '$head：${tr('sync.filter.preview.counting')}';
    final files = (data['files'] as num?)?.toInt() ?? 0;
    final bytes = (data['bytes'] as num?)?.toInt() ?? 0;
    final total = (data['totalFiles'] as num?)?.toInt() ?? 0;
    if (files == 0) {
      return '$head：${tr('sync.filter.preview.none')}（${tr('sync.filter.preview.remoteTotal', {'count': '$total'})}）';
    }
    return '$head：${tr('sync.filter.preview.result', {
      'files': '$files',
      'size': formatBytes(bytes),
    })}';
  }

  String _testText() {
    final test = _test;
    if (test == null) return '';
    final head = test.excluded
        ? tr('sync.filter.test.excluded')
        : tr('sync.filter.test.synced');
    if (test.hit == null) return '$head · ${tr('sync.filter.test.noHit')}';
    return '$head · ${tr('sync.filter.test.hit', {'rule': test.hit!})}';
  }
}

/// 左右两棵目录树 + 中间可拖拽的分隔条
class _ResizableTrees extends StatefulWidget {
  const _ResizableTrees({
    required this.width,
    required this.left,
    required this.right,
  });

  final double width;
  final Widget left;
  final Widget right;

  @override
  State<_ResizableTrees> createState() => _ResizableTreesState();
}

class _ResizableTreesState extends State<_ResizableTrees> {
  /// 左边占的比例（0.3 ~ 0.7），拖动中间那条改它
  double _split = 0.5;

  @override
  Widget build(BuildContext context) {
    final free = widget.width - 10;
    final leftWidth = (free * _split).clamp(120.0, free - 120.0);
    return Row(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        SizedBox(width: leftWidth, child: widget.left),
        MouseRegion(
          cursor: SystemMouseCursors.resizeColumn,
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onHorizontalDragUpdate: (d) {
              if (free <= 0) return;
              setState(() {
                _split = ((leftWidth + d.delta.dx) / free).clamp(0.3, 0.7);
              });
            },
            child: SizedBox(
              width: 10,
              child: Center(
                child: Container(
                  width: 2,
                  height: 28,
                  decoration: BoxDecoration(
                    color: Theme.of(context).colorScheme.outlineVariant,
                    borderRadius: BorderRadius.circular(1),
                  ),
                ),
              ),
            ),
          ),
        ),
        Expanded(child: widget.right),
      ],
    );
  }
}

/// 一端（本地或远端）的目录树：懒加载、三态勾选、搜索、右键菜单
class _DirTree extends StatefulWidget {
  const _DirTree({
    super.key,
    required this.remote,
    required this.rootLabel,
    required this.exclude,
    required this.ruleSet,
    required this.loader,
    required this.onToggle,
    required this.onOnlyThis,
    required this.onAddGlobal,
  });

  final bool remote;
  final String rootLabel;
  final List<String> exclude;
  final SyncRuleSet ruleSet;

  /// 传入相对路径，返回下一层文件夹名（不递归）
  final Future<List<String>> Function(String rel) loader;
  final void Function(String rel, bool excluded) onToggle;
  final void Function(String rel) onOnlyThis;
  final void Function(String name) onAddGlobal;

  @override
  State<_DirTree> createState() => _DirTreeState();
}

class _DirTreeState extends State<_DirTree> {
  final Map<String, List<String>?> _children = <String, List<String>?>{};
  final Set<String> _expanded = <String>{};
  final Set<String> _loading = <String>{};
  final Set<String> _failed = <String>{};
  final TextEditingController _searchCtrl = TextEditingController();
  String _search = '';
  bool _onlySynced = false;

  @override
  void initState() {
    super.initState();
    unawaited(_load(''));
  }

  @override
  void dispose() {
    _searchCtrl.dispose();
    super.dispose();
  }

  Future<void> _load(String rel) async {
    if (_children.containsKey(rel) || _loading.contains(rel)) return;
    setState(() => _loading.add(rel));
    try {
      final names = await widget.loader(rel);
      if (!mounted) return;
      setState(() {
        _children[rel] = names;
        _loading.remove(rel);
        _failed.remove(rel);
      });
    } catch (_) {
      if (!mounted) return;
      setState(() {
        _children.remove(rel);
        _loading.remove(rel);
        _failed.add(rel);
      });
    }
  }

  void _toggleExpanded(String rel) {
    setState(() {
      if (_expanded.contains(rel)) {
        _expanded.remove(rel);
      } else {
        _expanded.add(rel);
      }
    });
    if (_expanded.contains(rel)) unawaited(_load(rel));
  }

  bool _matches(String name) {
    if (_search.isEmpty) return true;
    return name.toLowerCase().contains(_search);
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final rootChildren = _children[''];
    final rootFailed = _failed.contains('');
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(
            NasTokens.spaceXs,
            NasTokens.spaceXs,
            NasTokens.spaceSm,
            NasTokens.spaceXs,
          ),
          child: Row(
            children: [
              Expanded(
                child: SizedBox(
                  height: 30,
                  child: TextField(
                    controller: _searchCtrl,
                    style: const TextStyle(fontSize: NasTokens.fontMicro),
                    decoration: InputDecoration(
                      isDense: true,
                      prefixIcon: const Icon(Icons.search, size: 14),
                      prefixIconConstraints:
                          const BoxConstraints(minWidth: 26, minHeight: 26),
                      hintText: tr('sync.filter.tree.search'),
                      contentPadding:
                          const EdgeInsets.symmetric(vertical: 6, horizontal: 6),
                    ),
                    onChanged: (v) => setState(() => _search = v.trim().toLowerCase()),
                  ),
                ),
              ),
              const SizedBox(width: NasTokens.spaceXs),
              Tooltip(
                message: tr('sync.filter.tree.onlySyncedTip'),
                child: InkWell(
                  borderRadius: BorderRadius.circular(4),
                  onTap: () => setState(() => _onlySynced = !_onlySynced),
                  child: Padding(
                    padding: const EdgeInsets.all(4),
                    child: Icon(
                      _onlySynced
                          ? Icons.filter_alt
                          : Icons.filter_alt_outlined,
                      size: 16,
                      color: _onlySynced
                          ? scheme.primary
                          : context.nasTextSecondary,
                    ),
                  ),
                ),
              ),
            ],
          ),
        ),
        const Divider(height: 1),
        Expanded(
          child: ListView(
            padding: const EdgeInsets.symmetric(vertical: 2),
            children: [
              _rootRow(scheme),
              if (rootFailed)
                _retry(scheme)
              else if (rootChildren == null)
                const Padding(
                  padding: EdgeInsets.all(NasTokens.spaceMd),
                  child: Center(
                    child: SizedBox(
                      width: 16,
                      height: 16,
                      child: CircularProgressIndicator(strokeWidth: 2),
                    ),
                  ),
                )
              else if (rootChildren.isEmpty)
                Padding(
                  padding: const EdgeInsets.all(NasTokens.spaceMd),
                  child: Text(
                    tr('sync.filter.tree.empty'),
                    style: TextStyle(
                      fontSize: NasTokens.fontMicro,
                      color: context.nasTextSecondary,
                    ),
                  ),
                )
              else
                for (final name in rootChildren)
                  if (_matches(name)) _node(name, _join('', name), 0, scheme),
            ],
          ),
        ),
      ],
    );
  }

  Widget _retry(ColorScheme scheme) {
    return Padding(
      padding: const EdgeInsets.all(NasTokens.spaceMd),
      child: Column(
        children: [
          Text(
            tr(widget.remote
                ? 'sync.filter.tree.remoteFailed'
                : 'sync.filter.tree.loadFailed'),
            textAlign: TextAlign.center,
            style: TextStyle(fontSize: NasTokens.fontMicro, color: scheme.error),
          ),
          TextButton.icon(
            onPressed: () => unawaited(_load('')),
            icon: const Icon(Icons.refresh, size: 14),
            label: Text(tr('sync.filter.tree.retry')),
          ),
        ],
      ),
    );
  }

  Widget _rootRow(ColorScheme scheme) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(
        NasTokens.spaceSm,
        2,
        NasTokens.spaceSm,
        2,
      ),
      child: Row(
        children: [
          const SizedBox(width: 22),
          Icon(
            Icons.folder_special_outlined,
            size: NasTokens.iconSm,
            color: scheme.primary,
          ),
          const SizedBox(width: NasTokens.spaceXs),
          Expanded(
            child: Text(
              widget.rootLabel,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: const TextStyle(
                fontSize: NasTokens.fontMicro,
                fontWeight: FontWeight.w600,
              ),
            ),
          ),
          Text(
            tr('sync.filter.tree.always'),
            style: TextStyle(
              fontSize: NasTokens.fontMicro,
              color: context.nasTextSecondary,
            ),
          ),
        ],
      ),
    );
  }

  String _join(String parent, String name) =>
      parent.isEmpty ? name : '$parent/$name';

  Widget _node(String name, String rel, int depth, ColorScheme scheme) {
    final excluded = widget.ruleSet.excludeHit(rel) != null;
    if (_onlySynced && excluded) return const SizedBox.shrink();
    final nested = hasNestedDirRule(widget.exclude, rel);
    final bool? value = nested ? null : !excluded;
    final expanded = _expanded.contains(rel);
    final children = _children[rel];
    final loading = _loading.contains(rel);
    final failed = _failed.contains(rel);
    final canExpand = children == null || children.isNotEmpty;
    final presetHit = _presetHit(rel);

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        GestureDetector(
          onSecondaryTapDown: (d) => _showMenu(d.globalPosition, name, rel),
          child: InkWell(
            onTap: () => widget.onToggle(rel, !excluded),
            child: Padding(
              padding: EdgeInsets.fromLTRB(
                NasTokens.spaceXs + depth * 14,
                1,
                4,
                1,
              ),
              child: Row(
                children: [
                  SizedBox(
                    width: 22,
                    child: canExpand
                        ? InkWell(
                            borderRadius: BorderRadius.circular(4),
                            onTap: () => _toggleExpanded(rel),
                            child: loading
                                ? const Padding(
                                    padding: EdgeInsets.all(4),
                                    child: SizedBox(
                                      width: 12,
                                      height: 12,
                                      child: CircularProgressIndicator(
                                        strokeWidth: 2,
                                      ),
                                    ),
                                  )
                                : Icon(
                                    expanded
                                        ? Icons.keyboard_arrow_down
                                        : Icons.keyboard_arrow_right,
                                    size: 16,
                                    color: context.nasTextSecondary,
                                  ),
                          )
                        : null,
                  ),
                  // Checkbox 自带 48 的点击热区，这里压到最小
                  SizedBox(
                    width: 26,
                    height: 26,
                    child: Checkbox(
                      value: value,
                      tristate: true,
                      visualDensity: VisualDensity.compact,
                      materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
                      onChanged: (_) => widget.onToggle(rel, !excluded),
                    ),
                  ),
                  Icon(
                    excluded ? Icons.folder_off_outlined : Icons.folder_outlined,
                    size: 15,
                    color: excluded ? scheme.outline : scheme.primary,
                  ),
                  const SizedBox(width: 4),
                  Expanded(
                    child: Text(
                      name,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: NasTokens.fontMicro,
                        color: excluded ? scheme.outline : null,
                      ),
                    ),
                  ),
                  if (presetHit != null)
                    Tooltip(
                      message: tr('sync.filter.tree.presetTip', {'rule': presetHit}),
                      child: Container(
                        margin: const EdgeInsets.only(left: 2),
                        padding: const EdgeInsets.symmetric(horizontal: 4),
                        decoration: BoxDecoration(
                          color: scheme.surfaceContainerHighest,
                          borderRadius: BorderRadius.circular(3),
                        ),
                        child: Text(
                          tr('sync.filter.tree.presetTag'),
                          style: TextStyle(
                            fontSize: 9,
                            color: context.nasTextSecondary,
                          ),
                        ),
                      ),
                    ),
                  if (failed)
                    Icon(
                      Icons.error_outline,
                      size: 13,
                      color: scheme.error,
                    ),
                ],
              ),
            ),
          ),
        ),
        if (expanded)
          if (children == null)
            Padding(
              padding: EdgeInsets.only(left: 30.0 + depth * 14),
              child: Text(
                tr('sync.filter.tree.loading'),
                style: TextStyle(
                  fontSize: 10,
                  color: context.nasTextSecondary,
                ),
              ),
            )
          else
            for (final child in children)
              if (_matches(child))
                _node(child, _join(rel, child), depth + 1, scheme),
      ],
    );
  }

  /// 命中「快捷过滤」默认规则的名字：用来打「默认」小标签
  String? _presetHit(String rel) {
    if (widget.ruleSet.excludeHit(rel) == null) return null;
    return _presetRuleSet.excludeHit(rel);
  }

  static final SyncRuleSet _presetRuleSet = SyncRuleSet(
    exclude: <String>[
      for (final c in syncRuleCategories) ...c.rules,
    ],
  );

  Future<void> _showMenu(Offset position, String name, String rel) async {
    final overlay =
        Overlay.of(context).context.findRenderObject() as RenderBox?;
    if (overlay == null) return;
    final selected = await showMenu<String>(
      context: context,
      position: RelativeRect.fromLTRB(
        position.dx,
        position.dy,
        overlay.size.width - position.dx,
        overlay.size.height - position.dy,
      ),
      items: [
        PopupMenuItem(
          value: 'only',
          child: Text(
            tr('sync.filter.tree.menu.onlyThis'),
            style: const TextStyle(fontSize: NasTokens.fontCaption),
          ),
        ),
        PopupMenuItem(
          value: 'exclude',
          child: Text(
            tr('sync.filter.tree.menu.exclude'),
            style: const TextStyle(fontSize: NasTokens.fontCaption),
          ),
        ),
        PopupMenuItem(
          value: 'global',
          child: Text(
            tr('sync.filter.tree.menu.global'),
            style: const TextStyle(fontSize: NasTokens.fontCaption),
          ),
        ),
      ],
    );
    if (!mounted || selected == null) return;
    switch (selected) {
      case 'only':
        widget.onOnlyThis(rel);
      case 'exclude':
        widget.onToggle(rel, true);
      case 'global':
        widget.onAddGlobal(name);
    }
  }
}

/// 辅助过滤：体积 / 隐藏文件 / 扩展名。
///
/// 单独一个弹窗（不是内嵌展开）：它要占 400 多像素高，塞在高级模式下面
/// 只能靠溢出绘制，浮在别的内容上会看着半透明 —— 弹窗自带不透明底色，
/// 内容超高就在自己里面滚。
class _AuxFilterDialog extends StatefulWidget {
  const _AuxFilterDialog({required this.initial});

  final SyncFilterConfig initial;

  @override
  State<_AuxFilterDialog> createState() => _AuxFilterDialogState();
}

class _AuxFilterDialogState extends State<_AuxFilterDialog> {
  late bool _smallEnabled = widget.initial.excludeSmallEnabled;
  late int _smallSize = widget.initial.excludeSmallSize;
  late String _smallUnit = widget.initial.excludeSmallUnit;
  late bool _largeEnabled = widget.initial.excludeLargeEnabled;
  late int _largeSize = widget.initial.excludeLargeSize;
  late String _largeUnit = widget.initial.excludeLargeUnit;
  late bool _hidden = widget.initial.excludeHidden;
  late bool _extEnabled = widget.initial.excludeExtensionEnabled;
  late List<String> _extensions = <String>[...widget.initial.excludeExtensions];

  late final TextEditingController _smallCtrl =
      TextEditingController(text: _smallSize > 0 ? '$_smallSize' : '');
  late final TextEditingController _largeCtrl =
      TextEditingController(text: _largeSize > 0 ? '$_largeSize' : '');
  late final TextEditingController _extCtrl =
      TextEditingController(text: _extensions.join(', '));

  @override
  void dispose() {
    _smallCtrl.dispose();
    _largeCtrl.dispose();
    _extCtrl.dispose();
    super.dispose();
  }

  SyncFilterConfig _result() => SyncFilterConfig(
        excludeSmallEnabled: _smallEnabled,
        excludeSmallSize: _smallSize,
        excludeSmallUnit: _smallUnit,
        excludeLargeEnabled: _largeEnabled,
        excludeLargeSize: _largeSize,
        excludeLargeUnit: _largeUnit,
        excludeHidden: _hidden,
        excludeExtensionEnabled: _extEnabled,
        excludeExtensions: _extensions,
      );

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: Text(tr('sync.filter.aux.title')),
      content: SizedBox(
        width: 460,
        child: SingleChildScrollView(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(
                tr('sync.filter.aux.hint'),
                style: TextStyle(
                  fontSize: NasTokens.fontMicro,
                  color: context.nasTextSecondary,
                ),
              ),
              const SizedBox(height: NasTokens.spaceSm),
              _sizeRow(
                label: tr('sync.wizard.filterSmall'),
                enabled: _smallEnabled,
                controller: _smallCtrl,
                unit: _smallUnit,
                onToggle: (v) => setState(() => _smallEnabled = v),
                onUnit: (v) => setState(() => _smallUnit = v),
                onSize: (v) =>
                    setState(() => _smallSize = int.tryParse(v.trim()) ?? 0),
              ),
              _sizeRow(
                label: tr('sync.wizard.filterLarge'),
                enabled: _largeEnabled,
                controller: _largeCtrl,
                unit: _largeUnit,
                onToggle: (v) => setState(() => _largeEnabled = v),
                onUnit: (v) => setState(() => _largeUnit = v),
                onSize: (v) =>
                    setState(() => _largeSize = int.tryParse(v.trim()) ?? 0),
              ),
              SwitchListTile(
                contentPadding: EdgeInsets.zero,
                dense: true,
                title: Text(
                  tr('sync.wizard.filterHidden'),
                  style: const TextStyle(fontSize: NasTokens.fontCaption),
                ),
                value: _hidden,
                onChanged: (v) => setState(() => _hidden = v),
              ),
              SwitchListTile(
                contentPadding: EdgeInsets.zero,
                dense: true,
                title: Text(
                  tr('sync.wizard.filterExt'),
                  style: const TextStyle(fontSize: NasTokens.fontCaption),
                ),
                value: _extEnabled,
                onChanged: (v) => setState(() => _extEnabled = v),
              ),
              TextField(
                controller: _extCtrl,
                enabled: _extEnabled,
                decoration: InputDecoration(
                  hintText: 'jpg, png, tmp',
                  isDense: true,
                  labelText: tr('sync.filter.aux.extensions'),
                ),
                onChanged: (v) => setState(() {
                  _extensions = v
                      .split(',')
                      .map((e) => e.trim().replaceFirst(RegExp(r'^\.'), ''))
                      .where((e) => e.isNotEmpty)
                      .toList();
                }),
              ),
            ],
          ),
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: Text(tr('common.cancel')),
        ),
        FilledButton(
          onPressed: () => Navigator.pop(context, _result()),
          child: Text(tr('common.save')),
        ),
      ],
    );
  }

  Widget _sizeRow({
    required String label,
    required bool enabled,
    required TextEditingController controller,
    required String unit,
    required ValueChanged<bool> onToggle,
    required ValueChanged<String> onUnit,
    required ValueChanged<String> onSize,
  }) {
    return Row(
      children: [
        Expanded(
          child: Text(
            label,
            style: const TextStyle(fontSize: NasTokens.fontCaption),
          ),
        ),
        SizedBox(
          width: 96,
          child: TextField(
            controller: controller,
            enabled: enabled,
            keyboardType: TextInputType.number,
            style: const TextStyle(fontSize: NasTokens.fontCaption),
            decoration: const InputDecoration(isDense: true, hintText: '0'),
            onChanged: onSize,
          ),
        ),
        const SizedBox(width: NasTokens.spaceXs),
        SizedBox(
          width: 84,
          child: NasDropdown<String>(
            value: unit,
            isDense: true,
            items: const <DropdownMenuItem<String>>[
              DropdownMenuItem(value: 'KB', child: Text('KB')),
              DropdownMenuItem(value: 'MB', child: Text('MB')),
              DropdownMenuItem(value: 'GB', child: Text('GB')),
            ],
            onChanged: (v) => onUnit(v ?? unit),
          ),
        ),
        Switch(value: enabled, onChanged: onToggle),
      ],
    );
  }
}

/// 等宽规则输入框：左侧行号，右侧文本，滚动同步。
///
/// 用 `expands: true` 的 TextField 自己滚，行号栏跟着它的 offset 走 ——
/// 两边行高一致，所以不需要额外对齐计算。
class _RuleTextArea extends StatefulWidget {
  const _RuleTextArea({
    required this.controller,
    required this.hintText,
    required this.onChanged,
  });

  final TextEditingController controller;
  final String hintText;
  final ValueChanged<String> onChanged;

  @override
  State<_RuleTextArea> createState() => _RuleTextAreaState();
}

class _RuleTextAreaState extends State<_RuleTextArea> {
  static const double _lineHeight = NasTokens.fontMono * 1.55;
  static const TextStyle _mono = TextStyle(
    fontSize: NasTokens.fontMono,
    height: 1.55,
    fontFamily: 'Consolas',
    fontFamilyFallback: <String>['monospace'],
  );

  final ScrollController _gutter = ScrollController();
  final ScrollController _text = ScrollController();

  @override
  void initState() {
    super.initState();
    widget.controller.addListener(_rebuild);
    _text.addListener(_syncGutter);
  }

  @override
  void dispose() {
    widget.controller.removeListener(_rebuild);
    _text.removeListener(_syncGutter);
    _gutter.dispose();
    _text.dispose();
    super.dispose();
  }

  void _rebuild() {
    if (mounted) setState(() {});
  }

  void _syncGutter() {
    if (!_gutter.hasClients || !_text.hasClients) return;
    final target = _text.offset.clamp(0.0, _gutter.position.maxScrollExtent);
    if ((_gutter.offset - target).abs() > 0.5) _gutter.jumpTo(target);
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final lines = widget.controller.text.split('\n').length;
    return Row(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Container(
          width: 28,
          color: scheme.surfaceContainerHighest.withValues(alpha: 0.5),
          child: ListView.builder(
            controller: _gutter,
            physics: const NeverScrollableScrollPhysics(),
            padding: const EdgeInsets.symmetric(vertical: 4),
            itemCount: lines,
            itemBuilder: (_, i) => SizedBox(
              height: _lineHeight,
              child: Text(
                '${i + 1}',
                textAlign: TextAlign.center,
                style: _mono.copyWith(
                  fontSize: 9,
                  color: scheme.outline,
                ),
              ),
            ),
          ),
        ),
        VerticalDivider(width: 1, color: scheme.outlineVariant),
        Expanded(
          child: TextField(
            controller: widget.controller,
            scrollController: _text,
            maxLines: null,
            expands: true,
            textAlignVertical: TextAlignVertical.top,
            style: _mono,
            onChanged: widget.onChanged,
            decoration: InputDecoration(
              isDense: true,
              border: InputBorder.none,
              hintText: widget.hintText,
              hintStyle: TextStyle(
                fontSize: NasTokens.fontMono,
                color: scheme.outline,
              ),
              contentPadding: const EdgeInsets.symmetric(
                horizontal: NasTokens.spaceSm,
                vertical: 4,
              ),
            ),
          ),
        ),
      ],
    );
  }
}
