import 'dart:async';

import 'package:flutter/material.dart';
import 'package:nas_ui/nas_ui.dart';

import 'sync_engine.dart';
import 'sync_filter_rules.dart';
import 'sync_fs.dart';

/// 过滤界面确认后的结果（直接回填到任务上）
class SyncFilterDraft {
  const SyncFilterDraft({
    required this.include,
    required this.exclude,
    required this.filter,
  });

  final List<String> include;
  final List<String> exclude;
  final SyncFilterConfig filter;
}

/// 打开「过滤规则」编辑器：基础模式（目录树勾选）+ 高级模式（文本规则）。
///
/// 两种模式共用同一份规则（[SyncFilterDraft.include] / `exclude`），
/// 基础模式的勾选会实时换算成 `排除 / !重新包含` 规则写进高级模式，
/// 高级模式改了规则切回来时目录树的勾选状态也跟着变 —— 不存在两套真相。
Future<SyncFilterDraft?> showSyncFilterDialog(
  BuildContext context, {
  required String localDir,
  required List<String> include,
  required List<String> exclude,
  required SyncFilterConfig filter,
  SyncFs? fs,
}) {
  return showDialog<SyncFilterDraft>(
    context: context,
    barrierDismissible: false,
    builder: (_) => _SyncFilterDialog(
      localDir: localDir,
      include: include,
      exclude: exclude,
      filter: filter,
      fs: fs,
    ),
  );
}

class _SyncFilterDialog extends StatefulWidget {
  const _SyncFilterDialog({
    required this.localDir,
    required this.include,
    required this.exclude,
    required this.filter,
    this.fs,
  });

  final String localDir;
  final List<String> include;
  final List<String> exclude;
  final SyncFilterConfig filter;

  /// 注入点：默认用引擎里的实现，测试可传假的（避免真的读盘）
  final SyncFs? fs;

  @override
  State<_SyncFilterDialog> createState() => _SyncFilterDialogState();
}

class _TestMatch {
  const _TestMatch({required this.path, required this.excluded, this.hit});

  final String path;
  final bool excluded;
  final String? hit;
}

class _SyncFilterDialogState extends State<_SyncFilterDialog> {
  /// 预览最多检查这么多文件，再多就只算前一批（后面标「仅统计前 N 项」）
  static const int _previewLimit = 40000;

  late List<String> _include = <String>[...widget.include];
  late List<String> _exclude = <String>[...widget.exclude];
  late SyncFilterConfig _filter = widget.filter;

  late final TextEditingController _includeCtrl =
      TextEditingController(text: joinRuleLines(_include));
  late final TextEditingController _excludeCtrl =
      TextEditingController(text: joinRuleLines(_exclude));
  final TextEditingController _testCtrl = TextEditingController();
  late final TextEditingController _smallCtrl = TextEditingController(
    text: _filter.excludeSmallSize > 0 ? '${_filter.excludeSmallSize}' : '',
  );
  late final TextEditingController _largeCtrl = TextEditingController(
    text: _filter.excludeLargeSize > 0 ? '${_filter.excludeLargeSize}' : '',
  );
  late final TextEditingController _extCtrl =
      TextEditingController(text: _filter.excludeExtensions.join(', '));

  bool _basic = true;
  bool _auxOpen = false;
  String? _applyError;
  final Map<String, List<SyncDirNode>?> _children = <String, List<SyncDirNode>?>{};
  final Set<String> _expanded = <String>{};
  final Set<String> _loadingDirs = <String>{};
  final Set<String> _failedDirs = <String>{};

  SyncFs get _fs => widget.fs ?? SyncEngine.instance.fs;

  List<SyncLocalEntry>? _index;
  bool _indexLoading = false;
  bool _indexTruncated = false;
  SyncFilterPreview _preview = const SyncFilterPreview.unavailable();
  bool _previewing = false;
  int _previewToken = 0;
  Timer? _previewTimer;

  /// 规则编译缓存：目录树每个节点都要判断状态，不能每个节点重编译一遍正则
  SyncRuleSet _ruleSet = SyncRuleSet();

  _TestMatch? _test;

  @override
  void initState() {
    super.initState();
    // 写了包含规则（白名单）的任务属于高级用法：直接进高级模式，
    // 否则目录树看着「全选」会让人误以为全部都会同步
    _basic = widget.include.isEmpty;
    _refreshRuleSet();
    if (widget.localDir.trim().isNotEmpty) {
      unawaited(_loadIndex());
      if (_basic) unawaited(_loadDirs(''));
    }
  }

  @override
  void dispose() {
    _previewTimer?.cancel();
    _includeCtrl.dispose();
    _excludeCtrl.dispose();
    _testCtrl.dispose();
    _smallCtrl.dispose();
    _largeCtrl.dispose();
    _extCtrl.dispose();
    super.dispose();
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

  // ------------------------------------------------------------------ 目录树

  Future<void> _loadDirs(String rel) async {
    if (_children.containsKey(rel) || _loadingDirs.contains(rel)) return;
    if (widget.localDir.trim().isEmpty) return;
    setState(() => _loadingDirs.add(rel));
    try {
      final nodes = await _fs.listDirs(_abs(rel));
      if (!mounted) return;
      setState(() {
        _children[rel] = nodes;
        _loadingDirs.remove(rel);
      });
    } catch (_) {
      if (!mounted) return;
      setState(() {
        _children[rel] = const <SyncDirNode>[];
        _failedDirs.add(rel);
        _loadingDirs.remove(rel);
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
    if (_expanded.contains(rel)) unawaited(_loadDirs(rel));
  }

  /// 规则变化后统一收口：重建编译缓存、刷新测试结果（在 setState 内调用）
  void _refreshRuleSet() {
    _ruleSet = SyncRuleSet(include: _include, exclude: _exclude);
    final path = _testCtrl.text.trim();
    if (path.isEmpty) {
      _test = null;
      return;
    }
    _test = _TestMatch(
      path: path,
      excluded: !_ruleSet.allows(path),
      hit: _ruleSet.excludeHit(path) ?? _ruleSet.includeHit(path),
    );
  }

  void _toggleDir(String rel, {required bool excluded}) {
    setState(() {
      _exclude = toggleDirRule(_exclude, rel, excluded: excluded);
      _excludeCtrl.text = joinRuleLines(_exclude);
      _refreshRuleSet();
    });
    _schedulePreview();
  }

  // -------------------------------------------------------------- 快捷过滤组

  void _toggleCategory(SyncRuleCategory category, {required bool selected}) {
    setState(() {
      _exclude = selected
          ? addSyncRules(_exclude, category.rules)
          : removeSyncRules(_exclude, category.rules);
      _excludeCtrl.text = joinRuleLines(_exclude);
      _refreshRuleSet();
    });
    _schedulePreview();
  }

  void _togglePresetRule(String rule, {required bool selected}) {
    setState(() {
      _exclude = selected
          ? addSyncRules(_exclude, <String>[rule])
          : removeSyncRules(_exclude, <String>[rule]);
      _excludeCtrl.text = joinRuleLines(_exclude);
      _refreshRuleSet();
    });
    _schedulePreview();
  }

  // ------------------------------------------------------------------ 规则编辑

  void _onRuleTextChanged(String text, {required bool include}) {
    final parsed = parseRuleLines(text);
    setState(() {
      if (include) {
        _include = parsed;
      } else {
        _exclude = parsed;
      }
      _refreshRuleSet();
      _applyError = null;
    });
    _schedulePreview();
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
      _exclude = defaultSyncExcludeRules();
      _excludeCtrl.text = joinRuleLines(_exclude);
      _refreshRuleSet();
    });
    _schedulePreview();
  }

  void _runTest() {
    setState(_refreshRuleSet);
  }

  void _apply() {
    final error = validateSyncRules(_include) ?? validateSyncRules(_exclude);
    if (error != null) {
      setState(() => _applyError = tr(error));
      return;
    }
    Navigator.pop(
      context,
      SyncFilterDraft(
        include: List<String>.of(_include),
        exclude: List<String>.of(_exclude),
        filter: _filter,
      ),
    );
  }

  // --------------------------------------------------------------------- UI

  @override
  Widget build(BuildContext context) {
    final size = MediaQuery.sizeOf(context);
    final width = size.width - 64;
    final height = size.height - 80;
    return Dialog(
      insetPadding: const EdgeInsets.symmetric(horizontal: 24, vertical: 24),
      child: SizedBox(
        width: width.clamp(640.0, 1080.0),
        height: height.clamp(520.0, 820.0),
        child: Column(
          children: [
            _header(),
            const Divider(height: 1),
            Expanded(child: _basic ? _basicBody() : _advancedBody()),
            const Divider(height: 1),
            _footer(),
          ],
        ),
      ),
    );
  }

  Widget _header() {
    return Padding(
      padding: const EdgeInsets.fromLTRB(
        NasTokens.spaceLg,
        NasTokens.spaceMd,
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
            onSelectionChanged: (v) {
              setState(() => _basic = v.first);
              if (v.first) unawaited(_loadDirs(''));
            },
          ),
          const SizedBox(width: NasTokens.spaceSm),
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
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Expanded(flex: 3, child: _treePanel()),
          const SizedBox(width: NasTokens.spaceMd),
          Expanded(flex: 2, child: _presetPanel()),
        ],
      ),
    );
  }

  Widget _treePanel() {
    final scheme = Theme.of(context).colorScheme;
    final hasDir = widget.localDir.trim().isNotEmpty;
    return Container(
      decoration: BoxDecoration(
        color: scheme.surfaceContainerLow,
        borderRadius: BorderRadius.circular(NasTokens.radiusMd),
        border: Border.all(color: scheme.outlineVariant),
      ),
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
                  tr('sync.filter.tree.title'),
                  style: const TextStyle(
                    fontSize: NasTokens.fontCaption,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                const SizedBox(height: 2),
                Text(
                  hasDir ? widget.localDir : tr('sync.filter.tree.noDir'),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: NasTokens.fontMicro,
                    color: context.nasTextSecondary,
                  ),
                ),
                if (_include.isNotEmpty)
                  Padding(
                    padding: const EdgeInsets.only(top: 2),
                    child: Text(
                      tr('sync.filter.tree.includeWarn'),
                      style: TextStyle(
                        fontSize: NasTokens.fontMicro,
                        color: Theme.of(context).colorScheme.error,
                      ),
                    ),
                  ),
              ],
            ),
          ),
          const Divider(height: 1),
          Expanded(
            child: hasDir
                ? _treeList()
                : Center(
                    child: Padding(
                      padding: const EdgeInsets.all(NasTokens.spaceMd),
                      child: Text(
                        tr('sync.filter.tree.noDirHint'),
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

  Widget _treeList() {
    final rootChildren = _children[''];
    return ListView(
      padding: const EdgeInsets.symmetric(vertical: NasTokens.spaceXs),
      children: [
        // 根目录自身不可排除，只作为树的锚点
        Padding(
          padding: const EdgeInsets.fromLTRB(
            NasTokens.spaceSm,
            2,
            NasTokens.spaceSm,
            2,
          ),
          child: Row(
            children: [
              const SizedBox(width: 24),
              Icon(
                Icons.folder_special_outlined,
                size: NasTokens.iconSm,
                color: Theme.of(context).colorScheme.primary,
              ),
              const SizedBox(width: NasTokens.spaceXs),
              Expanded(
                child: Text(
                  tr('sync.filter.tree.root'),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    fontSize: NasTokens.fontCaption,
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
        ),
        if (rootChildren == null)
          const Padding(
            padding: EdgeInsets.all(NasTokens.spaceMd),
            child: Center(
              child: SizedBox(
                width: 18,
                height: 18,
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
                fontSize: NasTokens.fontCaption,
                color: context.nasTextSecondary,
              ),
            ),
          )
        else
          for (final node in rootChildren) _treeNode(node, 0),
      ],
    );
  }

  Widget _treeNode(SyncDirNode node, int depth) {
    final scheme = Theme.of(context).colorScheme;
    final excluded = _ruleSet.excludeHit(node.path) != null;
    final nested = hasNestedDirRule(_exclude, node.path);
    final bool? value = nested ? null : !excluded;
    final expanded = _expanded.contains(node.path);
    final children = _children[node.path];
    final loading = _loadingDirs.contains(node.path);
    final failed = _failedDirs.contains(node.path);
    final canExpand = children == null || children.isNotEmpty;
    final childIndent = 24.0 + depth * 18;

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        InkWell(
          onTap: () => _toggleDir(node.path, excluded: !excluded),
          child: Padding(
            padding: EdgeInsets.fromLTRB(NasTokens.spaceSm + depth * 18, 2, 4, 2),
            child: Row(
              children: [
                SizedBox(
                  width: 24,
                  child: canExpand
                      ? InkWell(
                          borderRadius: BorderRadius.circular(4),
                          onTap: () => _toggleExpanded(node.path),
                          child: loading
                              ? const Padding(
                                  padding: EdgeInsets.all(5),
                                  child: SizedBox(
                                    width: 14,
                                    height: 14,
                                    child:
                                        CircularProgressIndicator(strokeWidth: 2),
                                  ),
                                )
                              : Icon(
                                  expanded
                                      ? Icons.keyboard_arrow_down
                                      : Icons.keyboard_arrow_right,
                                  size: 18,
                                  color: context.nasTextSecondary,
                                ),
                        )
                      : null,
                ),
                Checkbox(
                  value: value,
                  tristate: true,
                  visualDensity: VisualDensity.compact,
                  materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
                  onChanged: (_) =>
                      _toggleDir(node.path, excluded: !excluded),
                ),
                Icon(
                  excluded ? Icons.folder_off_outlined : Icons.folder_outlined,
                  size: NasTokens.iconSm,
                  color: excluded ? scheme.outline : scheme.primary,
                ),
                const SizedBox(width: NasTokens.spaceXs),
                Expanded(
                  child: Text(
                    node.name,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: NasTokens.fontCaption,
                      color: excluded ? scheme.outline : null,
                    ),
                  ),
                ),
                if (failed)
                  Icon(
                    Icons.error_outline,
                    size: NasTokens.iconSm,
                    color: scheme.error,
                  ),
              ],
            ),
          ),
        ),
        if (expanded && children != null)
          for (final child in children)
            _treeNode(child, depth + 1)
        else if (expanded && loading)
          Padding(
            padding: EdgeInsets.only(left: childIndent),
            child: Text(
              tr('sync.filter.tree.loading'),
              style: TextStyle(
                fontSize: NasTokens.fontMicro,
                color: context.nasTextSecondary,
              ),
            ),
          ),
      ],
    );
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
              padding: const EdgeInsets.only(bottom: NasTokens.spaceSm),
              children: [
                for (final category in syncRuleCategories)
                  _categoryTile(category),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _categoryTile(SyncRuleCategory category) {
    final total = category.rules.length;
    final selected =
        category.rules.where((r) => hasSyncRule(_exclude, r)).length;
    final bool? value = selected == 0
        ? false
        : selected == total
            ? true
            : null;

    return ExpansionTile(
      tilePadding: const EdgeInsets.symmetric(horizontal: NasTokens.spaceMd),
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
              right: NasTokens.spaceMd,
            ),
            controlAffinity: ListTileControlAffinity.leading,
            value: hasSyncRule(_exclude, rule),
            onChanged: (v) =>
                _togglePresetRule(rule, selected: v == true),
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
    final includeError = validateSyncRules(_include);
    final excludeError = validateSyncRules(_exclude);
    return Padding(
      padding: const EdgeInsets.all(NasTokens.spaceMd),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _syntaxCard(),
          const SizedBox(height: NasTokens.spaceSm),
          Expanded(
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Expanded(
                  child: _ruleColumn(
                    title: tr('sync.filter.include.title'),
                    hint: tr('sync.filter.include.hint'),
                    controller: _includeCtrl,
                    include: true,
                    error: includeError,
                    count: _include.length,
                    onClear: () {
                      _includeCtrl.clear();
                      _onRuleTextChanged('', include: true);
                    },
                  ),
                ),
                const SizedBox(width: NasTokens.spaceSm),
                Expanded(
                  child: _ruleColumn(
                    title: tr('sync.filter.exclude.title'),
                    hint: tr('sync.filter.exclude.hint'),
                    controller: _excludeCtrl,
                    include: false,
                    error: excludeError,
                    count: _exclude.length,
                    onClear: () {
                      _excludeCtrl.clear();
                      _onRuleTextChanged('', include: false);
                    },
                  ),
                ),
              ],
            ),
          ),
          const SizedBox(height: NasTokens.spaceXs),
          _auxFilterSection(),
        ],
      ),
    );
  }

  Widget _syntaxCard() {
    final scheme = Theme.of(context).colorScheme;
    return Container(
      padding: const EdgeInsets.symmetric(
        horizontal: NasTokens.spaceMd,
        vertical: NasTokens.spaceSm,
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
                  style: TextStyle(
                    fontSize: NasTokens.fontCaption,
                    color: scheme.primary,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
            ],
          ),
          const SizedBox(height: NasTokens.spaceXs),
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

  Widget _ruleColumn({
    required String title,
    required String hint,
    required TextEditingController controller,
    required bool include,
    required String? error,
    required int count,
    required VoidCallback onClear,
  }) {
    final scheme = Theme.of(context).colorScheme;
    return Container(
      decoration: BoxDecoration(
        color: scheme.surfaceContainerLow,
        borderRadius: BorderRadius.circular(NasTokens.radiusMd),
        border: Border.all(
          color: error == null ? scheme.outlineVariant : scheme.error,
        ),
      ),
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
              onChanged: (v) => _onRuleTextChanged(v, include: include),
            ),
          ),
          if (error != null)
            Padding(
              padding: const EdgeInsets.symmetric(
                horizontal: NasTokens.spaceMd,
                vertical: NasTokens.spaceXs,
              ),
              child: Text(
                tr(error),
                style: TextStyle(
                  fontSize: NasTokens.fontMicro,
                  color: scheme.error,
                ),
              ),
            ),
        ],
      ),
    );
  }

  Widget _auxFilterSection() {
    final scheme = Theme.of(context).colorScheme;
    final summary = _auxSummary();
    return Container(
      decoration: BoxDecoration(
        borderRadius: BorderRadius.circular(NasTokens.radiusMd),
        border: Border.all(color: scheme.outlineVariant),
      ),
      child: ExpansionTile(
        initiallyExpanded: _auxOpen,
        onExpansionChanged: (v) => _auxOpen = v,
        tilePadding: const EdgeInsets.symmetric(horizontal: NasTokens.spaceMd),
        visualDensity: VisualDensity.compact,
        leading: const Icon(Icons.rule_folder_outlined, size: NasTokens.iconSm),
        title: Text(
          tr('sync.filter.aux.title'),
          style: const TextStyle(fontSize: NasTokens.fontCaption),
        ),
        subtitle: Text(
          summary,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: TextStyle(
            fontSize: NasTokens.fontMicro,
            color: context.nasTextSecondary,
          ),
        ),
        childrenPadding: const EdgeInsets.fromLTRB(
          NasTokens.spaceMd,
          0,
          NasTokens.spaceMd,
          NasTokens.spaceSm,
        ),
        children: [
          Text(
            tr('sync.filter.aux.hint'),
            style: TextStyle(
              fontSize: NasTokens.fontMicro,
              color: context.nasTextSecondary,
            ),
          ),
          const SizedBox(height: NasTokens.spaceXs),
          _sizeRow(
            label: tr('sync.wizard.filterSmall'),
            enabled: _filter.excludeSmallEnabled,
            controller: _smallCtrl,
            unit: _filter.excludeSmallUnit,
            onToggle: (v) => _updateFilter(
              _filter.copyWith(excludeSmallEnabled: v),
            ),
            onUnit: (v) => _updateFilter(_filter.copyWith(excludeSmallUnit: v)),
            onSize: (v) => _updateFilter(
              _filter.copyWith(excludeSmallSize: int.tryParse(v.trim()) ?? 0),
            ),
          ),
          _sizeRow(
            label: tr('sync.wizard.filterLarge'),
            enabled: _filter.excludeLargeEnabled,
            controller: _largeCtrl,
            unit: _filter.excludeLargeUnit,
            onToggle: (v) => _updateFilter(
              _filter.copyWith(excludeLargeEnabled: v),
            ),
            onUnit: (v) => _updateFilter(_filter.copyWith(excludeLargeUnit: v)),
            onSize: (v) => _updateFilter(
              _filter.copyWith(excludeLargeSize: int.tryParse(v.trim()) ?? 0),
            ),
          ),
          SwitchListTile(
            contentPadding: EdgeInsets.zero,
            dense: true,
            title: Text(
              tr('sync.wizard.filterHidden'),
              style: const TextStyle(fontSize: NasTokens.fontCaption),
            ),
            value: _filter.excludeHidden,
            onChanged: (v) => _updateFilter(_filter.copyWith(excludeHidden: v)),
          ),
          SwitchListTile(
            contentPadding: EdgeInsets.zero,
            dense: true,
            title: Text(
              tr('sync.wizard.filterExt'),
              style: const TextStyle(fontSize: NasTokens.fontCaption),
            ),
            value: _filter.excludeExtensionEnabled,
            onChanged: (v) => _updateFilter(
              _filter.copyWith(excludeExtensionEnabled: v),
            ),
          ),
          TextField(
            controller: _extCtrl,
            decoration: InputDecoration(
              hintText: 'jpg, png, tmp',
              isDense: true,
              labelText: tr('sync.filter.aux.extensions'),
            ),
            onChanged: (v) => _updateFilter(
              _filter.copyWith(
                excludeExtensions: v
                    .split(',')
                    .map((e) => e.trim().replaceFirst(RegExp(r'^\.'), ''))
                    .where((e) => e.isNotEmpty)
                    .toList(),
              ),
            ),
          ),
        ],
      ),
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
            decoration: const InputDecoration(
              isDense: true,
              hintText: '0',
            ),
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
        Switch(
          value: enabled,
          onChanged: onToggle,
        ),
      ],
    );
  }

  void _updateFilter(SyncFilterConfig next) {
    setState(() => _filter = next);
    _schedulePreview();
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
        NasTokens.spaceSm,
        NasTokens.spaceMd,
        NasTokens.spaceSm,
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            children: [
              if (_indexLoading || _previewing)
                const Padding(
                  padding: EdgeInsets.only(right: NasTokens.spaceXs),
                  child: SizedBox(
                    width: 14,
                    height: 14,
                    child: CircularProgressIndicator(strokeWidth: 2),
                  ),
                )
              else
                Icon(
                  Icons.visibility_outlined,
                  size: NasTokens.iconSm,
                  color: context.nasTextSecondary,
                ),
              const SizedBox(width: NasTokens.spaceXs),
              Expanded(
                child: Text(
                  _previewText(),
                  maxLines: 2,
                  style: TextStyle(
                    fontSize: NasTokens.fontCaption,
                    color: context.nasTextSecondary,
                  ),
                ),
              ),
              const SizedBox(width: NasTokens.spaceSm),
              SizedBox(
                width: 260,
                child: TextField(
                  controller: _testCtrl,
                  style: const TextStyle(fontSize: NasTokens.fontCaption),
                  decoration: InputDecoration(
                    isDense: true,
                    prefixIcon: const Icon(Icons.search, size: 16),
                    labelText: tr('sync.filter.test.label'),
                    hintText: tr('sync.filter.test.hint'),
                    suffixIcon: _test == null
                        ? null
                        : Icon(
                            _test!.excluded ? Icons.block : Icons.check_circle,
                            size: 16,
                            color: _test!.excluded
                                ? scheme.error
                                : context.nasSuccess,
                          ),
                  ),
                  onChanged: (_) => _runTest(),
                  onSubmitted: (_) => _runTest(),
                ),
              ),
            ],
          ),
          if (_test != null)
            Padding(
              padding: const EdgeInsets.only(top: 2),
              child: Text(
                _testText(),
                style: TextStyle(
                  fontSize: NasTokens.fontMicro,
                  color: _test!.excluded ? scheme.error : context.nasSuccess,
                ),
              ),
            ),
          if (_applyError != null)
            Padding(
              padding: const EdgeInsets.only(top: 2),
              child: Text(
                _applyError!,
                style: TextStyle(
                  fontSize: NasTokens.fontMicro,
                  color: scheme.error,
                ),
              ),
            ),
          const SizedBox(height: NasTokens.spaceXs),
          Row(
            mainAxisAlignment: MainAxisAlignment.end,
            children: [
              TextButton(
                onPressed: () => Navigator.pop(context),
                child: Text(tr('common.cancel')),
              ),
              const SizedBox(width: NasTokens.spaceXs),
              FilledButton(
                onPressed: _apply,
                child: Text(tr('sync.filter.apply')),
              ),
            ],
          ),
        ],
      ),
    );
  }

  String _previewText() {
    if (widget.localDir.trim().isEmpty) return tr('sync.filter.preview.noDir');
    if (_indexLoading) return tr('sync.filter.preview.counting');
    if (_index == null) return tr('sync.filter.preview.unavailable');
    if (_preview.files == 0) return tr('sync.filter.preview.none');
    final text = tr('sync.filter.preview.result', {
      'files': '${_preview.files}',
      'size': formatBytes(_preview.bytes),
    });
    if (!_preview.truncated) return text;
    return '$text · ${tr('sync.filter.preview.truncated', {'count': '${_preview.scanned}'})}';
  }

  String _testText() {
    final test = _test!;
    final head = test.excluded
        ? tr('sync.filter.test.excluded')
        : tr('sync.filter.test.synced');
    if (test.hit == null) return '$head · ${tr('sync.filter.test.noHit')}';
    return '$head · ${tr('sync.filter.test.hit', {'rule': test.hit!})}';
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
          width: 36,
          color: scheme.surfaceContainerHighest.withValues(alpha: 0.5),
          child: ListView.builder(
            controller: _gutter,
            physics: const NeverScrollableScrollPhysics(),
            padding: const EdgeInsets.symmetric(vertical: NasTokens.spaceSm),
            itemCount: lines,
            itemBuilder: (_, i) => SizedBox(
              height: _lineHeight,
              child: Text(
                '${i + 1}',
                textAlign: TextAlign.center,
                style: _mono.copyWith(
                  fontSize: NasTokens.fontMicro,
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
                vertical: NasTokens.spaceSm,
              ),
            ),
          ),
        ),
      ],
    );
  }
}
