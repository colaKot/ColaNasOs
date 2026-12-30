import 'dart:async';
import 'dart:convert';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';
import 'bridge/ai_bridge_controller.dart';
import 'bridge/ai_bridge_model.dart';

/// AI 记忆：服务端 sidecar 状态 / PC 客户端桥（本机 + 远程工具接入）/ 只读记忆浏览 / 高级设置。
class AiMemoryPage extends StatefulWidget {
  const AiMemoryPage({super.key});

  @override
  State<AiMemoryPage> createState() => _AiMemoryPageState();
}

class _AiMemoryPageState extends State<AiMemoryPage> {
  ApiClient get _client => ApiSession.instance.client;
  AiBridgeController get _bridge => AiBridgeController.instance;

  bool get _isAdmin => ApiSession.instance.isAdminFromServer;

  Map<String, dynamic>? _status;
  String? _loadError;
  bool _busy = false;
  bool _showLogs = false;
  bool _logsLoading = false;
  String _logs = '';

  Map<String, dynamic>? _overview;
  String? _wikiError;
  bool _wikiBusy = false;
  bool _searchActive = false;
  List<Map<String, dynamic>> _hits = const <Map<String, dynamic>>[];
  final TextEditingController _q = TextEditingController();

  bool _cfgInit = false;
  bool _cfgEnabled = true;
  bool _cfgAutoStart = true;
  String _cfgLlm = 'off';
  String _cfgEmbedding = 'none';
  bool _apiKeyConfigured = false;
  final TextEditingController _cfgPort = TextEditingController(text: '49374');
  final TextEditingController _cfgBase = TextEditingController();
  final TextEditingController _cfgModel = TextEditingController();
  final TextEditingController _cfgKey = TextEditingController();
  bool _saving = false;

  String _directToken = '';
  bool _genLoading = false;

  Timer? _poll;

  @override
  void initState() {
    super.initState();
    _loadStatus();
    unawaited(_bridge.refreshTools());
    _poll = Timer.periodic(const Duration(seconds: 5), (_) {
      if (mounted && !_busy) _loadStatus(silent: true);
    });
  }

  @override
  void dispose() {
    _poll?.cancel();
    _q.dispose();
    _cfgPort.dispose();
    _cfgBase.dispose();
    _cfgModel.dispose();
    _cfgKey.dispose();
    super.dispose();
  }

  // ------------------------------------------------------------------ 数据

  String _friendly(Object e) => tr('ai.memory.err.loadFail', {'msg': '$e'});

  Future<void> _loadStatus({bool silent = false}) async {
    try {
      final res = await _client.aiMemoryStatus();
      if (!mounted) return;
      setState(() {
        _status = res;
        _loadError = null;
        if (!_cfgInit) _initCfg(res);
      });
      if (_overview == null && !_wikiBusy) unawaited(_loadOverview());
    } catch (e) {
      if (!mounted) return;
      if (!silent) setState(() => _loadError = _friendly(e));
    }
  }

  void _initCfg(Map<String, dynamic> st) {
    final cfg = st['config'] is Map ? Map<String, dynamic>.from(st['config'] as Map) : <String, dynamic>{};
    _cfgInit = true;
    _cfgEnabled = st['enabled'] != false;
    _cfgAutoStart = cfg['autoStart'] != false;
    _cfgPort.text = '${cfg['port'] ?? 49374}';
    _cfgLlm = '${cfg['llmProvider'] ?? 'off'}';
    _cfgEmbedding = '${cfg['embeddingModel'] ?? 'none'}';
    _cfgBase.text = '${cfg['llmBaseUrl'] ?? ''}';
    _cfgModel.text = '${cfg['llmModel'] ?? ''}';
    _apiKeyConfigured = cfg['apiKeyConfigured'] == true;
  }

  Future<void> _control(String op) async {
    if (_busy) return;
    setState(() => _busy = true);
    try {
      switch (op) {
        case 'start':
          await _client.aiMemoryStart();
        case 'stop':
          await _client.aiMemoryStop();
        case 'restart':
          await _client.aiMemoryRestart();
      }
      await _loadStatus();
    } catch (e) {
      if (mounted) NasSnack.show(context, _friendly(e), error: true);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _toggleLogs() async {
    final next = !_showLogs;
    setState(() => _showLogs = next);
    if (!next) return;
    setState(() => _logsLoading = true);
    try {
      final res = await _client.aiMemoryLogs(lines: 120);
      if (!mounted) return;
      setState(() => _logs = '${res['text'] ?? ''}');
    } catch (e) {
      if (!mounted) return;
      setState(() => _logs = _friendly(e));
    } finally {
      if (mounted) setState(() => _logsLoading = false);
    }
  }

  String _diagText() {
    final st = _status;
    final buffer = StringBuffer()
      ..writeln('ColaNasOs AI Memory diagnostics')
      ..writeln('time: ${DateTime.now().toIso8601String()}')
      ..writeln('status: ${jsonEncode(st ?? <String, dynamic>{})}');
    final b = _bridge.state.value;
    buffer.writeln(
      'bridge: supported=${b.supported} enabled=${b.enabled} running=${b.running} '
      'port=${b.port} remote=${b.remoteEnabled} lan=${b.lanIps.join(",")} error=${b.error ?? ""}',
    );
    buffer.writeln('bridgeRules: cbl_=loopback only, cbr_=remote (when enabled), deny admin/*, deny ..');
    if (_logs.isNotEmpty) {
      buffer
        ..writeln('--- logs ---')
        ..writeln(_logs);
    }
    return buffer.toString();
  }

  Future<void> _copy(String text, {String? msg}) async {
    await Clipboard.setData(ClipboardData(text: text));
    if (!mounted) return;
    NasSnack.show(context, msg ?? tr('ai.memory.bridge.copied'));
  }

  Future<void> _loadOverview() async {
    if (_wikiBusy) return;
    _wikiBusy = true;
    try {
      final res = await _client.aiMemoryOverview();
      if (!mounted) return;
      setState(() {
        _overview = res;
        _wikiError = null;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() => _wikiError = _friendly(e));
    } finally {
      _wikiBusy = false;
    }
  }

  Future<void> _doSearch() async {
    final q = _q.text.trim();
    if (q.isEmpty) {
      setState(() {
        _searchActive = false;
        _hits = const <Map<String, dynamic>>[];
      });
      unawaited(_loadOverview());
      return;
    }
    setState(() => _wikiBusy = true);
    try {
      final res = await _client.aiMemorySearch(q: q, limit: 20);
      if (!mounted) return;
      final raw = res['hits'];
      setState(() {
        _hits = raw is List ? raw.whereType<Map>().map((e) => Map<String, dynamic>.from(e)).toList() : const <Map<String, dynamic>>[];
        _searchActive = true;
        _wikiError = null;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() => _wikiError = _friendly(e));
    } finally {
      if (mounted) setState(() => _wikiBusy = false);
    }
  }

  Future<void> _openPage(Map<String, dynamic> item) async {
    final ws = '${item['workspace'] ?? ''}';
    final proj = '${item['project'] ?? ''}';
    final rel = '${item['path'] ?? ''}';
    await showDialog<void>(
      context: context,
      builder: (ctx) {
        final scheme = Theme.of(ctx).colorScheme;
        return Dialog(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 760, maxHeight: 620),
            child: Padding(
              padding: const EdgeInsets.all(NasTokens.spaceMd),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Row(
                    children: [
                      Expanded(
                        child: Text(
                          '${item['title'] ?? rel}',
                          style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 16),
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis,
                        ),
                      ),
                      IconButton(
                        onPressed: () => Navigator.of(ctx).pop(),
                        icon: const Icon(Icons.close),
                      ),
                    ],
                  ),
                  Text('$ws / $proj / $rel', style: TextStyle(fontSize: 12, color: scheme.onSurfaceVariant)),
                  const Divider(),
                  Expanded(
                    child: FutureBuilder<Map<String, dynamic>>(
                      future: _client.aiMemoryPage(workspace: ws, project: proj, path: rel),
                      builder: (context, snap) {
                        if (snap.connectionState != ConnectionState.done) {
                          return Center(child: Text(tr('ai.memory.wiki.loading')));
                        }
                        if (snap.hasError) {
                          return SelectableText(_friendly(snap.error!));
                        }
                        final body = '${snap.data?['body'] ?? ''}';
                        return SingleChildScrollView(
                          child: SelectableText(
                            body.isEmpty ? '—' : body,
                            style: const TextStyle(fontSize: 13, height: 1.55),
                          ),
                        );
                      },
                    ),
                  ),
                ],
              ),
            ),
          ),
        );
      },
    );
  }

  Future<void> _genDirectToken(bool write) async {
    if (_genLoading) return;
    setState(() => _genLoading = true);
    try {
      final res = await _client.apiTokenCreate(
        body: {
          'name': 'AI 记忆远程${write ? '读写' : '只读'} ${DateTime.now().toIso8601String()}',
          'scopes': write ? const ['ai-memory:read', 'ai-memory:write'] : const ['ai-memory:read'],
        },
      );
      final token = '${res['token'] ?? ''}';
      if (!mounted) return;
      setState(() => _directToken = token);
      NasSnack.show(context, tr('ai.memory.remote.tokenOnce'));
    } catch (e) {
      if (mounted) NasSnack.show(context, _friendly(e), error: true);
    } finally {
      if (mounted) setState(() => _genLoading = false);
    }
  }

  String get _directUrl {
    final base = ApiSession.instance.baseUrl.replaceFirst(RegExp(r'/+$'), '');
    return '$base/api/v1/ai-memory/mcp';
  }

  String _directConfigText() {
    final token = _directToken.isEmpty ? '<YOUR_TOKEN>' : _directToken;
    return const JsonEncoder.withIndent('  ').convert(<String, dynamic>{
      'mcpServers': <String, dynamic>{
        'colanas-ai-memory': <String, dynamic>{
          'type': 'http',
          'url': _directUrl,
          'headers': <String, String>{'Authorization': 'Bearer $token'},
        },
      },
    });
  }

  Future<void> _saveConfig() async {
    if (_saving) return;
    final port = int.tryParse(_cfgPort.text.trim());
    if (port == null || port < 1024 || port > 65535) {
      NasSnack.show(context, tr('ai.memory.err.loadFail', {'msg': 'port 1024–65535'}), error: true);
      return;
    }
    setState(() => _saving = true);
    try {
      final body = <String, dynamic>{
        'enabled': _cfgEnabled,
        'autoStart': _cfgAutoStart,
        'port': port,
        'llmProvider': _cfgLlm,
        'llmBaseUrl': _cfgBase.text.trim(),
        'llmModel': _cfgModel.text.trim(),
        'embeddingModel': _cfgEmbedding,
      };
      final key = _cfgKey.text.trim();
      if (key.isNotEmpty) body['llmApiKey'] = key;
      await _client.aiMemorySetConfig(body: body);
      if (!mounted) return;
      _cfgKey.clear();
      NasSnack.show(context, tr('ai.memory.settings.saved'));
      await _loadStatus();
    } catch (e) {
      if (mounted) NasSnack.show(context, _friendly(e), error: true);
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  // ------------------------------------------------------------------ 视图

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return ListView(
      padding: const EdgeInsets.all(NasTokens.spaceLg),
      children: [
        Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 980),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Text(
                  tr('ai.memory.subtitle'),
                  style: TextStyle(color: scheme.onSurfaceVariant, height: 1.5),
                ),
                const SizedBox(height: 12),
                if (_loadError != null)
                  Padding(
                    padding: const EdgeInsets.only(bottom: 8),
                    child: Text(_loadError!, style: TextStyle(color: scheme.error, fontSize: 12)),
                  ),
                _statusCard(),
                const SizedBox(height: 12),
                _bridgeCard(),
                const SizedBox(height: 12),
                _remoteCard(),
                const SizedBox(height: 12),
                _wikiCard(),
                const SizedBox(height: 12),
                _settingsCard(),
                const SizedBox(height: 24),
              ],
            ),
          ),
        ),
      ],
    );
  }

  Widget _card({required String title, String? subtitle, Widget? trailing, required List<Widget> children}) {
    final scheme = Theme.of(context).colorScheme;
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
              Expanded(child: Text(title, style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 15))),
              ?trailing,
            ],
          ),
          if (subtitle != null) ...[
            const SizedBox(height: 4),
            Text(subtitle, style: TextStyle(fontSize: 12, color: scheme.onSurfaceVariant, height: 1.5)),
          ],
          const SizedBox(height: 10),
          ...children,
        ],
      ),
    );
  }

  Widget _switchRow(String label, bool value, ValueChanged<bool>? onChanged) {
    return Row(
      children: [
        Expanded(child: Text(label, style: const TextStyle(fontSize: 13.5))),
        Switch(value: value, onChanged: onChanged),
      ],
    );
  }

  Widget _kv(String label, String value, {bool mono = false, Widget? trailing}) {
    final scheme = Theme.of(context).colorScheme;
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 3),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SizedBox(
            width: 112,
            child: Text(label, style: TextStyle(fontSize: 12, color: scheme.onSurfaceVariant)),
          ),
          Expanded(
            child: SelectableText(
              value.isEmpty ? '—' : value,
              style: TextStyle(fontSize: 12.5, fontFamily: mono ? 'monospace' : null, height: 1.4),
            ),
          ),
          ?trailing,
        ],
      ),
    );
  }

  Widget _statusCard() {
    final scheme = Theme.of(context).colorScheme;
    final st = _status;
    final running = st?['running'] == true;
    final installed = st?['installed'] != false;
    final lastError = st?['lastError'];
    final hasError = lastError is String && lastError.isNotEmpty;
    final String stateText;
    final Color stateColor;
    if (st == null) {
      stateText = tr('ai.memory.status.stopped');
      stateColor = scheme.onSurfaceVariant;
    } else if (!installed) {
      stateText = tr('ai.memory.status.missing');
      stateColor = scheme.error;
    } else if (hasError && !running) {
      stateText = tr('ai.memory.status.error');
      stateColor = scheme.error;
    } else if (running) {
      stateText = tr('ai.memory.status.running');
      stateColor = scheme.primary;
    } else {
      stateText = tr('ai.memory.status.stopped');
      stateColor = scheme.onSurfaceVariant;
    }
    return _card(
      title: tr('ai.memory.status.title'),
      trailing: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 2),
            decoration: BoxDecoration(
              color: stateColor.withValues(alpha: 0.12),
              borderRadius: BorderRadius.circular(999),
            ),
            child: Text(stateText, style: TextStyle(fontSize: 12, color: stateColor, fontWeight: FontWeight.w500)),
          ),
        ],
      ),
      children: [
        if (st != null) ...[
          _kv(tr('ai.memory.status.version'), '${st['version'] ?? ''}'),
          _kv(tr('ai.memory.status.address'), '${st['bind'] ?? ''}', mono: true),
          _kv(tr('ai.memory.status.dataDir'), '${st['dataDir'] ?? ''}', mono: true),
          if (hasError) ...[
            const SizedBox(height: 4),
            SelectableText(lastError, style: TextStyle(fontSize: 12, color: scheme.error)),
          ],
        ],
        const SizedBox(height: 8),
        Wrap(
          spacing: 8,
          runSpacing: 8,
          children: [
            FilledButton.icon(
              onPressed: (!_isAdmin || _busy || running) ? null : () => _control('start'),
              icon: const Icon(Icons.play_arrow_outlined, size: 18),
              label: Text(tr('ai.memory.status.start')),
            ),
            OutlinedButton.icon(
              onPressed: (!_isAdmin || _busy || !running) ? null : () => _control('stop'),
              icon: const Icon(Icons.stop_outlined, size: 18),
              label: Text(tr('ai.memory.status.stop')),
            ),
            OutlinedButton.icon(
              onPressed: (!_isAdmin || _busy) ? null : () => _control('restart'),
              icon: const Icon(Icons.restart_alt, size: 18),
              label: Text(tr('ai.memory.status.restart')),
            ),
            OutlinedButton.icon(
              onPressed: _toggleLogs,
              icon: const Icon(Icons.article_outlined, size: 18),
              label: Text(tr('ai.memory.status.logs')),
            ),
            OutlinedButton.icon(
              onPressed: () => _copy(_diagText()),
              icon: const Icon(Icons.copy_all_outlined, size: 18),
              label: Text(tr('ai.memory.status.copyDiag')),
            ),
          ],
        ),
        if (!_isAdmin) ...[
          const SizedBox(height: 6),
          Text(tr('ai.memory.status.adminOnly'), style: TextStyle(fontSize: 12, color: scheme.onSurfaceVariant)),
        ],
        if (_showLogs) ...[
          const SizedBox(height: 10),
          Container(
            width: double.infinity,
            height: 180,
            padding: const EdgeInsets.all(10),
            decoration: BoxDecoration(
              color: scheme.surface,
              borderRadius: BorderRadius.circular(8),
              border: Border.all(color: scheme.outlineVariant),
            ),
            child: _logsLoading
                ? Center(child: Text(tr('ai.memory.wiki.loading')))
                : SingleChildScrollView(
                    child: SelectableText(
                      _logs.isEmpty ? '—' : _logs,
                      style: const TextStyle(fontSize: 11.5, fontFamily: 'monospace', height: 1.4),
                    ),
                  ),
          ),
        ],
      ],
    );
  }

  Widget _bridgeCard() {
    final scheme = Theme.of(context).colorScheme;
    return ValueListenableBuilder<AiBridgeState>(
      valueListenable: _bridge.state,
      builder: (context, bs, _) {
        final bridge = _bridge;
        String stateText;
        Color stateColor;
        if (!bs.supported) {
          stateText = tr('ai.memory.bridge.stopped');
          stateColor = scheme.onSurfaceVariant;
        } else if (!bs.enabled) {
          stateText = tr('ai.memory.bridge.stopped');
          stateColor = scheme.onSurfaceVariant;
        } else if (!bs.running) {
          stateText = tr('ai.memory.bridge.offline');
          stateColor = scheme.onSurfaceVariant;
        } else if (bs.remoteEnabled) {
          stateText = tr('ai.memory.bridge.runningLan');
          stateColor = scheme.primary;
        } else {
          stateText = tr('ai.memory.bridge.runningLocal');
          stateColor = scheme.primary;
        }
        return _card(
          title: tr('ai.memory.bridge.title'),
          subtitle: tr('ai.memory.bridge.subtitle'),
          trailing: bs.supported
              ? Container(
                  padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 2),
                  decoration: BoxDecoration(
                    color: stateColor.withValues(alpha: 0.12),
                    borderRadius: BorderRadius.circular(999),
                  ),
                  child: Text(stateText, style: TextStyle(fontSize: 12, color: stateColor, fontWeight: FontWeight.w500)),
                )
              : null,
          children: [
            if (!bs.supported)
              Text(tr('ai.memory.bridge.desktopOnly'), style: TextStyle(fontSize: 12.5, color: scheme.onSurfaceVariant))
            else ...[
              _switchRow(tr('ai.memory.bridge.enable'), bs.enabled, (v) => bridge.setEnabled(v)),
              if (bs.error != null)
                Padding(
                  padding: const EdgeInsets.only(bottom: 4),
                  child: Text(bs.error!, style: TextStyle(fontSize: 12, color: scheme.error)),
                ),
              if (bs.running) ...[
                _kv(tr('ai.memory.bridge.port'), '${bs.port}'),
                _kv(
                  tr('ai.memory.bridge.localUrl'),
                  bs.localUrl,
                  mono: true,
                  trailing: IconButton(
                    tooltip: tr('ai.memory.bridge.copy'),
                    icon: const Icon(Icons.copy, size: 16),
                    onPressed: () => _copy(bs.localUrl),
                  ),
                ),
                _kv(
                  tr('ai.memory.bridge.localToken'),
                  bs.localToken,
                  mono: true,
                  trailing: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      IconButton(
                        tooltip: tr('ai.memory.bridge.copy'),
                        icon: const Icon(Icons.copy, size: 16),
                        onPressed: () => _copy(bs.localToken),
                      ),
                      TextButton(
                        onPressed: () async {
                          await bridge.resetLocalToken();
                          if (context.mounted) NasSnack.show(context, tr('ai.memory.tools.reconnect'));
                        },
                        child: Text(tr('ai.memory.bridge.resetToken')),
                      ),
                    ],
                  ),
                ),
              ],
              const SizedBox(height: 8),
              const Divider(height: 1),
              const SizedBox(height: 10),
              _toolsBlock(bs),
            ],
          ],
        );
      },
    );
  }

  Widget _toolsBlock(AiBridgeState bs) {
    final scheme = Theme.of(context).colorScheme;
    final bridge = _bridge;
    return ValueListenableBuilder<List<AiLocalTool>>(
      valueListenable: bridge.tools,
      builder: (context, list, _) {
        return ValueListenableBuilder<bool>(
          valueListenable: bridge.busy,
          builder: (context, wiring, _) {
            final installed = list.where((t) => t.installed).toList();
            final wiredCount = list.where((t) => t.wired).length;
            return Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    Expanded(child: Text(tr('ai.memory.tools.title'), style: const TextStyle(fontWeight: FontWeight.w600))),
                    if (wiredCount > 0)
                      TextButton(
                        onPressed: (wiring || !bs.running) ? null : () async {
                          await bridge.unwireAll();
                          if (context.mounted) NasSnack.show(context, tr('ai.memory.bridge.copied'));
                        },
                        child: Text(tr('ai.memory.tools.disconnect')),
                      ),
                    const SizedBox(width: 4),
                    FilledButton.tonalIcon(
                      onPressed: (wiring || !bs.running || installed.isEmpty) ? null : () async {
                        await bridge.wireAll();
                        if (!context.mounted) return;
                        final n = bridge.tools.value.where((t) => t.wired).length;
                        NasSnack.show(context, tr('ai.memory.tools.done', {'tools': '$n'}));
                      },
                      icon: wiring
                          ? const SizedBox(width: 14, height: 14, child: CircularProgressIndicator(strokeWidth: 2))
                          : const Icon(Icons.link_outlined, size: 18),
                      label: Text(tr('ai.memory.tools.oneClick')),
                    ),
                  ],
                ),
                if (!bs.running)
                  Padding(
                    padding: const EdgeInsets.only(top: 2, bottom: 4),
                    child: Text(tr('ai.memory.tools.needBridge'), style: TextStyle(fontSize: 12, color: scheme.onSurfaceVariant)),
                  ),
                if (installed.isEmpty)
                  Padding(
                    padding: const EdgeInsets.only(top: 4),
                    child: Text(tr('ai.memory.tools.noTools'), style: TextStyle(fontSize: 12, color: scheme.onSurfaceVariant)),
                  )
                else
                  for (final t in installed)
                    Padding(
                      padding: const EdgeInsets.symmetric(vertical: 2),
                      child: Row(
                        children: [
                          Icon(
                            t.wired ? Icons.check_circle : Icons.radio_button_unchecked,
                            size: 18,
                            color: t.wired ? scheme.primary : scheme.onSurfaceVariant,
                          ),
                          const SizedBox(width: 8),
                          Expanded(child: Text(t.name)),
                          Text(
                            t.wired ? tr('ai.memory.tools.stateWired') : tr('ai.memory.tools.stateNotWired'),
                            style: TextStyle(fontSize: 12, color: t.wired ? scheme.primary : scheme.onSurfaceVariant),
                          ),
                          if (!t.wired)
                            TextButton(
                              onPressed: (wiring || !bs.running) ? null : () async {
                                final ok = await bridge.wireTool(t.id);
                                if (!context.mounted) return;
                                NasSnack.show(
                                  context,
                                  ok
                                      ? tr('ai.memory.tools.done', {'tools': '1'})
                                      : tr('ai.memory.err.loadFail', {'msg': t.name}),
                                  error: !ok,
                                );
                              },
                              child: Text(tr('ai.memory.tools.connect')),
                            ),
                        ],
                      ),
                    ),
              ],
            );
          },
        );
      },
    );
  }

  Widget _remoteCard() {
    final scheme = Theme.of(context).colorScheme;
    return ValueListenableBuilder<AiBridgeState>(
      valueListenable: _bridge.state,
      builder: (context, bs, _) {
        return _card(
          title: tr('ai.memory.remote.title'),
          children: [
            if (bs.supported) ...[
              _switchRow(tr('ai.memory.remote.enable'), bs.remoteEnabled, (v) => _bridge.setRemoteEnabled(v)),
              if (bs.remoteEnabled) ...[
                Container(
                  width: double.infinity,
                  padding: const EdgeInsets.all(8),
                  decoration: BoxDecoration(
                    color: scheme.errorContainer.withValues(alpha: 0.45),
                    borderRadius: BorderRadius.circular(8),
                  ),
                  child: Text(tr('ai.memory.remote.warning'), style: TextStyle(fontSize: 12, color: scheme.onErrorContainer)),
                ),
                const SizedBox(height: 8),
                if (bs.running)
                  _kv(
                    tr('ai.memory.remote.lanIps'),
                    bs.remoteUrls.isEmpty ? tr('ai.memory.remote.noLanIps') : bs.remoteUrls.join('\n'),
                    mono: true,
                    trailing: bs.remoteUrls.isEmpty
                        ? null
                        : IconButton(
                            tooltip: tr('ai.memory.bridge.copy'),
                            icon: const Icon(Icons.copy, size: 16),
                            onPressed: () => _copy(bs.remoteUrls.join('\n')),
                          ),
                  ),
                _kv(
                  tr('ai.memory.remote.remoteToken'),
                  bs.remoteToken,
                  mono: true,
                  trailing: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      IconButton(
                        tooltip: tr('ai.memory.bridge.copy'),
                        icon: const Icon(Icons.copy, size: 16),
                        onPressed: () => _copy(bs.remoteToken),
                      ),
                      TextButton(
                        onPressed: () async {
                          await _bridge.resetRemoteToken();
                          if (context.mounted) NasSnack.show(context, tr('ai.memory.bridge.copied'));
                        },
                        child: Text(tr('ai.memory.remote.rotate')),
                      ),
                    ],
                  ),
                ),
              ],
              const SizedBox(height: 6),
              const Divider(height: 1),
            ],
            const SizedBox(height: 10),
            Text(tr('ai.memory.remote.directTitle'), style: const TextStyle(fontWeight: FontWeight.w600)),
            const SizedBox(height: 4),
            Text(tr('ai.memory.remote.directHint'), style: TextStyle(fontSize: 12, color: scheme.onSurfaceVariant, height: 1.5)),
            const SizedBox(height: 6),
            _kv(
              tr('ai.memory.remote.directUrl'),
              _directUrl,
              mono: true,
              trailing: IconButton(
                tooltip: tr('ai.memory.bridge.copy'),
                icon: const Icon(Icons.copy, size: 16),
                onPressed: () => _copy(_directUrl),
              ),
            ),
            if (!_isAdmin)
              Padding(
                padding: const EdgeInsets.only(top: 4),
                child: Text(tr('ai.memory.remote.notAdmin'), style: TextStyle(fontSize: 12, color: scheme.onSurfaceVariant)),
              ),
            const SizedBox(height: 6),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                OutlinedButton.icon(
                  onPressed: (!_isAdmin || _genLoading) ? null : () => _genDirectToken(false),
                  icon: const Icon(Icons.key_outlined, size: 18),
                  label: Text(tr('ai.memory.remote.genReadToken')),
                ),
                OutlinedButton.icon(
                  onPressed: (!_isAdmin || _genLoading) ? null : () => _genDirectToken(true),
                  icon: const Icon(Icons.key_outlined, size: 18),
                  label: Text(tr('ai.memory.remote.genWriteToken')),
                ),
                OutlinedButton.icon(
                  onPressed: () => _copy(_directConfigText()),
                  icon: const Icon(Icons.copy, size: 18),
                  label: Text(tr('ai.memory.remote.copyConfig')),
                ),
              ],
            ),
            if (_directToken.isNotEmpty) ...[
              const SizedBox(height: 8),
              Container(
                width: double.infinity,
                padding: const EdgeInsets.all(8),
                decoration: BoxDecoration(
                  color: scheme.surface,
                  borderRadius: BorderRadius.circular(8),
                  border: Border.all(color: scheme.outlineVariant),
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(tr('ai.memory.remote.tokenOnce'), style: TextStyle(fontSize: 12, color: scheme.error)),
                    const SizedBox(height: 4),
                    Row(
                      children: [
                        Expanded(child: SelectableText(_directToken, style: const TextStyle(fontSize: 12, fontFamily: 'monospace'))),
                        IconButton(
                          tooltip: tr('ai.memory.bridge.copy'),
                          icon: const Icon(Icons.copy, size: 16),
                          onPressed: () => _copy(_directToken),
                        ),
                      ],
                    ),
                  ],
                ),
              ),
            ],
          ],
        );
      },
    );
  }

  String _fmtTime(Object? unix) {
    final sec = unix is int ? unix : int.tryParse('$unix');
    if (sec == null || sec <= 0) return '';
    final d = DateTime.fromMillisecondsSinceEpoch(sec * 1000);
    String two(int n) => n.toString().padLeft(2, '0');
    return '${d.year}-${two(d.month)}-${two(d.day)} ${two(d.hour)}:${two(d.minute)}';
  }

  Widget _wikiCard() {
    final scheme = Theme.of(context).colorScheme;
    final ov = _overview;
    final stats = tr('ai.memory.wiki.stats', {
      'pages': '${ov?['pages'] ?? 0}',
      'projects': '${ov?['projects'] ?? 0}',
      'sessions': '${ov?['sessions'] ?? 0}',
    });
    final rows = _searchActive
        ? _hits
        : (ov?['recent'] is List
            ? (ov!['recent'] as List).whereType<Map>().map((e) => Map<String, dynamic>.from(e)).toList()
            : const <Map<String, dynamic>>[]);
    final running = _status?['running'] == true;
    return _card(
      title: tr('ai.memory.wiki.title'),
      trailing: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Text(stats, style: TextStyle(fontSize: 12, color: scheme.onSurfaceVariant)),
          IconButton(
            tooltip: tr('settings.aiAccess.refresh'),
            icon: const Icon(Icons.refresh, size: 18),
            onPressed: () {
              if (_searchActive) {
                unawaited(_doSearch());
              } else {
                unawaited(_loadOverview());
              }
            },
          ),
        ],
      ),
      children: [
        Row(
          children: [
            Expanded(
              child: TextField(
                controller: _q,
                decoration: InputDecoration(
                  isDense: true,
                  prefixIcon: const Icon(Icons.search, size: 18),
                  hintText: tr('ai.memory.wiki.searchPlaceholder'),
                  border: const OutlineInputBorder(),
                ),
                textInputAction: TextInputAction.search,
                onSubmitted: (_) => _doSearch(),
              ),
            ),
            const SizedBox(width: 8),
            FilledButton.tonal(
              onPressed: _wikiBusy || !running ? null : _doSearch,
              child: Text(_wikiBusy ? tr('ai.memory.wiki.loading') : tr('ai.memory.wiki.searchPlaceholder')),
            ),
          ],
        ),
        if (_wikiError != null)
          Padding(
            padding: const EdgeInsets.only(top: 6),
            child: Text(_wikiError!, style: TextStyle(fontSize: 12, color: scheme.error)),
          ),
        const SizedBox(height: 8),
        if (rows.isEmpty)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 10),
            child: Text(
              _searchActive ? tr('ai.memory.wiki.noResult') : tr('ai.memory.wiki.empty'),
              style: TextStyle(fontSize: 12.5, color: scheme.onSurfaceVariant, height: 1.5),
            ),
          )
        else
          for (final r in rows)
            InkWell(
              borderRadius: BorderRadius.circular(8),
              onTap: () => _openPage(r),
              child: Padding(
                padding: const EdgeInsets.symmetric(vertical: 6, horizontal: 4),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Row(
                      children: [
                        Expanded(
                          child: Text(
                            '${r['title'] ?? r['path'] ?? ''}',
                            style: const TextStyle(fontWeight: FontWeight.w500, fontSize: 13.5),
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                          ),
                        ),
                        if (_fmtTime(r['updatedAt']).isNotEmpty)
                          Text(_fmtTime(r['updatedAt']), style: TextStyle(fontSize: 11.5, color: scheme.onSurfaceVariant)),
                      ],
                    ),
                    Text(
                      '${r['workspace'] ?? ''} / ${r['project'] ?? ''} / ${r['path'] ?? ''}',
                      style: TextStyle(fontSize: 11.5, color: scheme.onSurfaceVariant),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                    if ('${r['snippet'] ?? ''}'.isNotEmpty)
                      Padding(
                        padding: const EdgeInsets.only(top: 2),
                        child: Text(
                          '${r['snippet']}',
                          style: TextStyle(fontSize: 12, color: scheme.onSurfaceVariant),
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis,
                        ),
                      ),
                  ],
                ),
              ),
            ),
      ],
    );
  }

  Widget _dropdown({
    required String label,
    required String value,
    required List<(String, String)> options,
    required ValueChanged<String> onChanged,
    bool enabled = true,
  }) {
    return Padding(
      padding: const EdgeInsets.only(bottom: 10),
      child: InputDecorator(
        decoration: InputDecoration(labelText: label, border: const OutlineInputBorder(), isDense: true),
        child: DropdownButtonHideUnderline(
          child: DropdownButton<String>(
            value: options.any((o) => o.$1 == value) ? value : options.first.$1,
            isDense: true,
            isExpanded: true,
            onChanged: enabled ? (v) => onChanged(v ?? value) : null,
            items: [
              for (final o in options)
                DropdownMenuItem<String>(value: o.$1, child: Text(o.$2, style: const TextStyle(fontSize: 13))),
            ],
          ),
        ),
      ),
    );
  }

  Widget _settingsCard() {
    final scheme = Theme.of(context).colorScheme;
    final canEdit = _isAdmin && !_saving;
    return _card(
      title: tr('ai.memory.settings.title'),
      children: [
        _switchRow(tr('ai.memory.settings.enabled'), _cfgEnabled, canEdit ? (v) => setState(() => _cfgEnabled = v) : null),
        _switchRow(tr('ai.memory.settings.autoStart'), _cfgAutoStart, canEdit ? (v) => setState(() => _cfgAutoStart = v) : null),
        const SizedBox(height: 6),
        TextField(
          controller: _cfgPort,
          enabled: canEdit,
          keyboardType: TextInputType.number,
          decoration: const InputDecoration(
            labelText: '端口（1024–65535）',
            border: OutlineInputBorder(),
            isDense: true,
          ),
        ),
        const SizedBox(height: 10),
        _dropdown(
          label: tr('ai.memory.settings.llm'),
          value: _cfgLlm,
          enabled: canEdit,
          options: [
            ('off', tr('ai.memory.settings.llmOff')),
            ('openai-compat', tr('ai.memory.settings.llmOn')),
          ],
          onChanged: (v) => setState(() => _cfgLlm = v),
        ),
        if (_cfgLlm == 'openai-compat') ...[
          TextField(
            controller: _cfgBase,
            enabled: canEdit,
            decoration: InputDecoration(
              labelText: tr('ai.memory.settings.baseUrl'),
              hintText: 'https://api.openai.com/v1',
              border: const OutlineInputBorder(),
              isDense: true,
            ),
          ),
          const SizedBox(height: 10),
          TextField(
            controller: _cfgModel,
            enabled: canEdit,
            decoration: InputDecoration(
              labelText: tr('ai.memory.settings.model'),
              border: const OutlineInputBorder(),
              isDense: true,
            ),
          ),
          const SizedBox(height: 10),
          TextField(
            controller: _cfgKey,
            enabled: canEdit,
            obscureText: true,
            decoration: InputDecoration(
              labelText: tr('ai.memory.settings.apiKey'),
              hintText: _apiKeyConfigured ? tr('ai.memory.settings.apiKeySet') : '',
              border: const OutlineInputBorder(),
              isDense: true,
            ),
          ),
          const SizedBox(height: 10),
        ],
        _dropdown(
          label: tr('ai.memory.settings.embedding'),
          value: _cfgEmbedding,
          enabled: canEdit,
          options: const [
            ('none', 'none（不下载本地模型）'),
            ('all-MiniLM-L6-v2', 'all-MiniLM-L6-v2（~87MB）'),
            ('multilingual-e5-small', 'multilingual-e5-small（多语言）'),
          ],
          onChanged: (v) => setState(() => _cfgEmbedding = v),
        ),
        if (!_isAdmin)
          Padding(
            padding: const EdgeInsets.only(bottom: 6),
            child: Text(tr('ai.memory.status.adminOnly'), style: TextStyle(fontSize: 12, color: scheme.onSurfaceVariant)),
          ),
        const SizedBox(height: 4),
        Align(
          alignment: Alignment.centerLeft,
          child: FilledButton.icon(
            onPressed: canEdit ? _saveConfig : null,
            icon: _saving
                ? const SizedBox(width: 14, height: 14, child: CircularProgressIndicator(strokeWidth: 2))
                : const Icon(Icons.save_outlined, size: 18),
            label: Text(tr('ai.memory.settings.save')),
          ),
        ),
      ],
    );
  }
}