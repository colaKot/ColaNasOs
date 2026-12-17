import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';

import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';

/// 设置 → AI 接入：把 ColaNasOs 通过 `colanas` 命令行接入本机 AI 工具。
///
/// 顶部「一键接入」：生成只读令牌 → 调用内核 `/api/v1/ai-access/install`
/// （保存 CLI 连接配置 + 给检测到的 AI 工具写 SKILL.md + 生成 colanas.cmd 并加入用户 PATH）。
class AiAccessPage extends StatefulWidget {
  const AiAccessPage({super.key, this.embedded = false});

  /// true 时作为设置二级栏目内嵌展示（不再自带 Scaffold / AppBar）
  final bool embedded;

  @override
  State<AiAccessPage> createState() => _AiAccessPageState();
}

class _AiAccessPageState extends State<AiAccessPage> {
  int _tab = 0;
  String _token = '';
  bool _generating = false;
  bool _installing = false;
  Map<String, dynamic>? _status;
  String? _statusError;

  ApiClient get _client => ApiSession.instance.client;

  static const _contentCommands = <(String, String)>[
    ('colanas connect --url <baseUrl> --token <token>', '保存内核地址与只读令牌'),
    ('colanas status', '查看连接状态'),
    ('colanas photo search "关键词" --limit 20', '搜索照片'),
    ('colanas photo timeline --limit 20', '相册时间轴'),
    ('colanas photo stats', '相册统计'),
    ('colanas files list / --limit 50', '列出文件目录'),
    ('colanas video list --limit 20', '影视列表'),
    ('colanas music list --limit 20', '音乐列表'),
    ('colanas system monitor', '整机监控'),
    ('colanas libraries', '各媒体库概况'),
  ];

  static const _devCommands = <(String, String)>[
    ('colanas dev facts', '工程元信息'),
    ('colanas dev doc-search "关键词"', '检索工程文档'),
    ('colanas dev contract error --q notFound', '查契约（错误码 / 路由 / i18n 等）'),
    ('colanas dev diag-digest', 'verify 报告摘要'),
    ('colanas dev diag-static', '轻量只读检查'),
    ('colanas test kernel-boot --port 7901', '起隔离测试内核'),
    ('colanas test ui-shot --base-url http://127.0.0.1:7901 --out shot.png', '截图取证'),
    ('colanas test kernel-stop --all', '停掉测试实例'),
  ];

  @override
  void initState() {
    super.initState();
    _loadStatus();
  }

  Future<void> _loadStatus() async {
    try {
      final res = await _client.aiAccessStatus();
      if (!mounted) return;
      setState(() {
        _status = res;
        _statusError = null;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() => _statusError = '$e');
    }
  }

  String get _baseUrl {
    final b = '${_status?['baseUrl'] ?? ''}';
    if (b.isNotEmpty) return b;
    try {
      return ApiSession.instance.baseUrl;
    } catch (_) {
      return 'http://127.0.0.1:7788';
    }
  }

  String _commandsText() {
    final token = _token.isEmpty ? '<token>' : _token;
    final connect = 'colanas connect --url $_baseUrl --token $token';
    final lines = <String>[connect];
    final rest = _tab == 0 ? _contentCommands.skip(1) : _devCommands;
    for (final c in rest) {
      lines.add(c.$1);
    }
    return lines.join('\n');
  }

  Future<void> _copy() async {
    await Clipboard.setData(ClipboardData(text: _commandsText()));
    if (!mounted) return;
    NasSnack.show(context, tr('settings.aiAccess.copied'));
  }

  Future<void> _genToken() async {
    setState(() => _generating = true);
    try {
      final res = await _client.apiTokenCreate(
        body: {
          'name': 'AI 接入 colanas ${DateTime.now().toIso8601String()}',
          'scopes': const ['files:read', 'photo:read', 'video:read', 'music:read', 'system:read'],
        },
      );
      final token = '${res['token'] ?? ''}';
      if (!mounted) return;
      setState(() => _token = token);
      NasSnack.show(context, tr('settings.aiAccess.genTokenHint'));
    } catch (e) {
      if (mounted) NasSnack.show(context, '$e', error: true);
    } finally {
      if (mounted) setState(() => _generating = false);
    }
  }

  Future<void> _oneClick() async {
    if (_installing) return;
    setState(() => _installing = true);
    try {
      final tokRes = await _client.apiTokenCreate(
        body: {
          'name': 'AI 接入 colanas ${DateTime.now().toIso8601String()}',
          'scopes': const ['files:read', 'photo:read', 'video:read', 'music:read', 'system:read'],
        },
      );
      final token = '${tokRes['token'] ?? ''}';
      if (token.isEmpty) throw Exception(tr('settings.aiAccess.tokenNone'));
      if (mounted) setState(() => _token = token);
      final res = await _client.aiAccessInstall(
        body: {'token': token, 'baseUrl': _baseUrl},
      );
      final summary = res['summary'];
      final installed = summary is Map && summary['installed'] is List
          ? (summary['installed'] as List).length
          : (res['installed'] is List ? (res['installed'] as List).length : 0);
      final launcher = res['launcher'];
      final pathOk = launcher is Map && launcher['inPath'] == true;
      if (!mounted) return;
      NasSnack.show(
        context,
        installed == 0
            ? tr('settings.aiAccess.noTools')
            : tr('settings.aiAccess.done', {
                'tools': '$installed',
                'path': pathOk ? tr('settings.aiAccess.inPath') : tr('settings.aiAccess.notInPath'),
              }),
      );
      await _loadStatus();
    } catch (e) {
      if (mounted) NasSnack.show(context, '$e', error: true);
    } finally {
      if (mounted) setState(() => _installing = false);
    }
  }

  String _toolStateLabel(String state) {
    switch (state) {
      case 'installed':
        return tr('settings.aiAccess.stateInstalled');
      case 'outdated':
        return tr('settings.aiAccess.stateOutdated');
      case 'missing':
        return tr('settings.aiAccess.stateMissing');
      default:
        return tr('settings.aiAccess.stateToolMissing');
    }
  }

  Widget _oneClickCard() {
    final scheme = Theme.of(context).colorScheme;
    final muted = scheme.onSurfaceVariant;
    final st = _status;
    final tools = (st?['tools'] is List) ? (st!['tools'] as List).cast<Map<String, dynamic>>() : <Map<String, dynamic>>[];
    final summary = st?['summary'] is Map ? Map<String, dynamic>.from(st!['summary'] as Map) : <String, dynamic>{};
    final installedCount = summary['installed'] is List ? (summary['installed'] as List).length : 0;
    final launcher = st?['launcher'] is Map ? Map<String, dynamic>.from(st!['launcher'] as Map) : <String, dynamic>{};
    final canGen = ApiSession.instance.isAdminFromServer;
    return Container(
      width: double.infinity,
      padding: const EdgeInsets.all(NasTokens.spaceMd),
      decoration: BoxDecoration(
        color: scheme.surfaceContainerHighest.withValues(alpha: 0.5),
        borderRadius: BorderRadius.circular(NasTokens.radiusMd),
        border: Border.all(color: scheme.outlineVariant),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Expanded(
                child: Text(tr('settings.aiAccess.oneClickTitle'), style: const TextStyle(fontWeight: FontWeight.w600)),
              ),
              if (st != null)
                Text(
                  '${tr('settings.aiAccess.token')}：${st['tokenConfigured'] == true ? tr('settings.aiAccess.tokenOk') : tr('settings.aiAccess.tokenNone')} · '
                  '${tr('settings.aiAccess.config')}：${st['connected'] == true ? tr('settings.aiAccess.configOk') : tr('settings.aiAccess.configNone')}',
                  style: TextStyle(fontSize: 12, color: muted),
                ),
            ],
          ),
          const SizedBox(height: 6),
          Text(tr('settings.aiAccess.oneClickHint'), style: TextStyle(fontSize: 12, color: muted)),
          const SizedBox(height: 10),
          if (_statusError != null)
            Text(_statusError!, style: TextStyle(fontSize: 12, color: scheme.error)),
          if (tools.isNotEmpty) ...[
            Text(tr('settings.aiAccess.toolsTitle'), style: const TextStyle(fontWeight: FontWeight.w500)),
            const SizedBox(height: 4),
            Wrap(
              spacing: 8,
              runSpacing: 4,
              children: [
                for (final t in tools)
                  Chip(
                    visualDensity: VisualDensity.compact,
                    label: Text('${t['name'] ?? t['id']} · ${_toolStateLabel('${t['state'] ?? 'tool_missing'}')}'),
                  ),
              ],
            ),
            const SizedBox(height: 6),
          ],
          Text(
            '${tr('settings.aiAccess.launcher')}：${launcher['exists'] == true ? (launcher['path'] ?? '') : tr('settings.aiAccess.launcherMissing')}'
            ' · ${launcher['inPath'] == true ? tr('settings.aiAccess.inPath') : tr('settings.aiAccess.notInPath')}',
            style: TextStyle(fontSize: 12, color: muted),
          ),
          if (st?['cliVersion'] != null)
            Padding(
              padding: const EdgeInsets.only(top: 2),
              child: Text('colanas ${st!['cliVersion']} · ${tr('settings.aiAccess.stateInstalled')} $installedCount', style: TextStyle(fontSize: 12, color: muted)),
            ),
          const SizedBox(height: 10),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              FilledButton.icon(
                onPressed: (!canGen || _installing) ? null : _oneClick,
                icon: _installing
                    ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2))
                    : const Icon(Icons.auto_fix_high_outlined, size: 18),
                label: Text(_installing ? tr('settings.aiAccess.installing') : tr('settings.aiAccess.oneClickButton')),
              ),
              OutlinedButton.icon(
                onPressed: _installing ? null : _loadStatus,
                icon: const Icon(Icons.refresh, size: 18),
                label: Text(tr('settings.aiAccess.refresh')),
              ),
            ],
          ),
          const SizedBox(height: 6),
          Text(tr('settings.aiAccess.note'), style: TextStyle(fontSize: 12, color: muted)),
        ],
      ),
    );
  }

  Widget _codeBlock() {
    return Container(
      width: double.infinity,
      padding: const EdgeInsets.all(NasTokens.spaceMd),
      decoration: BoxDecoration(
        color: Theme.of(context).colorScheme.surfaceContainerHighest,
        borderRadius: BorderRadius.circular(NasTokens.radiusMd),
      ),
      child: SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        child: SelectableText(
          _commandsText(),
          style: const TextStyle(fontFamily: 'monospace', fontSize: 12, height: 1.5),
        ),
      ),
    );
  }

  Widget _chip(int index, String label) {
    return ChoiceChip(
      label: Text(label),
      selected: _tab == index,
      onSelected: (_) => setState(() => _tab = index),
    );
  }

  Widget _commandList() {
    final muted = Theme.of(context).colorScheme.onSurfaceVariant;
    final rows = _tab == 0 ? _contentCommands : _devCommands;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        for (final t in rows)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 4),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Expanded(
                  flex: 3,
                  child: Text(t.$1, style: const TextStyle(fontFamily: 'monospace', fontSize: 12)),
                ),
                const SizedBox(width: 8),
                Expanded(flex: 2, child: Text(t.$2, style: TextStyle(color: muted, fontSize: 12))),
              ],
            ),
          ),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    final canGen = ApiSession.instance.isAdminFromServer;
    final muted = Theme.of(context).colorScheme.onSurfaceVariant;
    final body = ListView(
      shrinkWrap: widget.embedded,
      physics: widget.embedded ? const NeverScrollableScrollPhysics() : null,
      padding: const EdgeInsets.all(NasTokens.spaceLg),
      children: [
        Text(tr('settings.aiAccess.subtitle'), style: TextStyle(color: muted)),
        const SizedBox(height: NasTokens.spaceLg),
        _oneClickCard(),
        const SizedBox(height: NasTokens.spaceLg),
        const Divider(height: 1),
        const SizedBox(height: NasTokens.spaceMd),
        Row(
          children: [
            _chip(0, tr('settings.aiAccess.tabContent')),
            const SizedBox(width: NasTokens.spaceSm),
            _chip(1, tr('settings.aiAccess.tabDev')),
          ],
        ),
        const SizedBox(height: NasTokens.spaceMd),
        Text(_tab == 0 ? tr('settings.aiAccess.contentHint') : tr('settings.aiAccess.devHint')),
        const SizedBox(height: NasTokens.spaceMd),
        _codeBlock(),
        const SizedBox(height: NasTokens.spaceMd),
        Row(
          children: [
            FilledButton.icon(
              onPressed: _copy,
              icon: const Icon(Icons.copy_all_outlined, size: 18),
              label: Text(tr('settings.aiAccess.copy')),
            ),
            if (_tab == 0) ...[
              const SizedBox(width: NasTokens.spaceSm),
              OutlinedButton.icon(
                onPressed: (!canGen || _generating) ? null : _genToken,
                icon: const Icon(Icons.key_outlined, size: 18),
                label: Text(tr('settings.aiAccess.genToken')),
              ),
            ],
          ],
        ),
        if (_tab == 0) ...[
          const SizedBox(height: NasTokens.spaceSm),
          Text(
            canGen ? tr('settings.aiAccess.genTokenHint') : tr('settings.aiAccess.adminOnly'),
            style: TextStyle(fontSize: 12, color: muted),
          ),
        ],
        const SizedBox(height: NasTokens.spaceLg),
        const Divider(height: 1),
        const SizedBox(height: NasTokens.spaceMd),
        Text(tr('settings.aiAccess.toolsTitleCli'), style: const TextStyle(fontWeight: FontWeight.w600)),
        const SizedBox(height: NasTokens.spaceSm),
        _commandList(),
      ],
    );
    if (widget.embedded) return body;
    return Scaffold(
      appBar: AppBar(title: Text(tr('settings.aiAccess.title'))),
      body: body,
    );
  }
}