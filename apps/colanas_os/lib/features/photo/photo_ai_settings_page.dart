import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';

/// AI 设置：任务进度 / MCP 开放平台 / GPU / 识别模块开关 / 人脸参数。
class PhotoAiSettingsPage extends StatefulWidget {
  const PhotoAiSettingsPage({super.key, this.embedded = true});

  final bool embedded;

  @override
  State<PhotoAiSettingsPage> createState() => _PhotoAiSettingsPageState();
}

class _PhotoAiSettingsPageState extends State<PhotoAiSettingsPage> {
  bool _loading = true;
  String? _error;
  PhotoAiSettings? _settings;
  PhotoMcpStatus? _mcp;
  List<Map<String, dynamic>> _users = const [];

  double _matchSim = 0.45;
  int _minVotes = 2;
  int _threads = 3;

  // 模型 API（Agent 用）：与全局 system.settings#llm 共用一份，明文 Key 不回前端
  final _modelBaseCtrl = TextEditingController();
  final _modelNameCtrl = TextEditingController();
  final _modelKeyCtrl = TextEditingController();
  PhotoModelApi? _modelApi;
  bool _modelEnabled = true;
  bool _modelKeyVisible = false;
  bool _modelBusy = false;

  Timer? _timer;
  bool _busy = false;

  /// 描述导入前备份的旧场景/活动标签（按批次，可回滚）
  List<Map<String, dynamic>> _labelBackups = const [];
  int _labelsLocked = 0;
  bool _labelsBusy = false;

  ApiClient get _client => ApiSession.instance.client;

  @override
  void initState() {
    super.initState();
    _load();
    _timer = Timer.periodic(const Duration(seconds: 5), (_) => _refresh());
  }

  @override
  void dispose() {
    _timer?.cancel();
    _modelBaseCtrl.dispose();
    _modelNameCtrl.dispose();
    _modelKeyCtrl.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final results = await Future.wait([
        _client.photoAiConfig(),
        _client.photoMcpStatus(),
      ]);
      final settings = results[0] as PhotoAiSettings;
      final users = <Map<String, dynamic>>[];
      try {
        final raw = await _client.userList();
        final items = raw['items'] as List<dynamic>? ?? const [];
        for (final item in items) {
          if (item is Map<String, dynamic>) users.add(item);
        }
      } catch (_) {
        /* 普通用户没有账号列表权限时只显示当前挂载 uid */
      }
      if (!mounted) return;
      setState(() {
        _settings = settings;
        _mcp = results[1] as PhotoMcpStatus;
        _users = users;
        _matchSim = settings.config.tuning.matchSim;
        _minVotes = settings.config.tuning.minVotes;
        _threads = settings.config.tuning.threads;
        _loading = false;
      });
      await _loadModelApi();
      await _loadLabelBackups();
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = e.toString();
        _loading = false;
      });
    }
  }

  Future<void> _refresh() async {
    if (_busy) return;
    try {
      final results = await Future.wait([
        _client.photoAiConfig(),
        _client.photoMcpStatus(),
      ]);
      if (!mounted) return;
      setState(() {
        _settings = results[0] as PhotoAiSettings;
        _mcp = results[1] as PhotoMcpStatus;
      });
    } catch (_) {
      /* 轮询失败保持上一屏，不弹错误 */
    }
  }

  Future<void> _run(String label, Future<Object?> Function() job) async {
    if (_busy) return;
    setState(() => _busy = true);
    try {
      final res = await job();
      if (!mounted) return;
      final msg = res is PhotoAiOpResponse
          ? (res.message ?? label)
          : res is PhotoAiTuningResponse
              ? tr('photo.ai.saved')
              : label;
      NasSnack.show(context, msg);
      await _refresh();
    } catch (e) {
      if (!mounted) return;
      NasSnack.show(context, '$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  /// 提交整库识别到内核队列（`photo.ai.scan`）。
  ///
  /// 以前是客户端循环调 analyze（每次 20 张）：客户端一关 / 服务端一重启就断，
  /// 表现就是「识别没跑完，再打开也不会继续」。入队之后内核重启会由队列
  /// recover() 接着跑，进度靠页面 5 秒轮询的 config 反映。
  Future<void> _queueScan({
    bool ocr = false,
    bool activity = false,
  }) async {
    if (_busy) return;
    setState(() => _busy = true);
    try {
      final res = await _client.photoAiScan(
        body: PhotoAiScanBody(ocr: ocr, activity: activity),
      );
      if (!mounted) return;
      NasSnack.show(
        context,
        res.reused ? tr('photo.ai.alreadyQueued') : tr('photo.ai.queued'),
      );
      await _refresh();
    } catch (e) {
      if (!mounted) return;
      NasSnack.show(context, '$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  /// 四项识别（人脸 / 场景 / 活动 / 文字）本来就是同一次解码、同一次 analyze 出来的，
  /// 所以共用一个总开关。拆成四个开关反而会造出「AI_DONE_BASE 已记、某项却没跑」的
  /// 不一致状态——BASE 一个位同时管人脸/场景/向量，单项开关并不能真正独立。
  bool _aiMasterOn(PhotoAiSettings s) =>
      s.config.faceEnabled &&
      s.config.placeEnabled &&
      s.config.activityEnabled &&
      s.config.ocrEnabled;

  Future<void> _setAiMaster(bool v) async {
    await _save(
      PhotoAiConfigBody(
        faceEnabled: v,
        placeEnabled: v,
        activityEnabled: v,
        ocrEnabled: v,
      ),
    );
    if (v) await _startAll();
  }

  /// 四项一起跑：ocr / activity 必须显式传 true，
  /// 服务端用 `body ?? 开关` 判定，传 false 会把开关打开的活动识别按掉。
  Future<void> _startAll() => _queueScan(ocr: true, activity: true);

  /// 只补人脸框（不重算场景/嵌入）：头像墙依赖 bbox，老数据需要补一次
  Future<void> _backfillFaces() async {
    setState(() => _busy = true);
    final messenger = ScaffoldMessenger.of(context);
    try {
      final res = await _client.photoFaceBackfill(
        body: const PhotoFaceBackfillBody(limit: 300),
      );
      NasSnack.showOn(
        messenger,
        tr('photo.ai.backfillDone', {
          'photos': '${res.photos}',
          'faces': '${res.faces}',
          'remaining': '${res.remaining}',
        }),
        duration: const Duration(seconds: 5),
      );
      await _refresh();
    } catch (e) {
      NasSnack.showOn(messenger, '$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _save(PhotoAiConfigBody body) async {
    try {
      await _client.photoAiConfigSet(body: body);
      await _refresh();
    } catch (e) {
      if (!mounted) return;
      NasSnack.show(context, '$e');
      await _refresh();
    }
  }

  /// 掩码视图：服务端只回 hasKey / 尾 4 位，密钥输入框永远是空的
  /// 标签备份列表（描述导入会替换场景/活动，覆盖前自动备份）
  Future<void> _loadLabelBackups() async {
    try {
      final token = ApiSession.instance.token;
      final res = await _client.transport.send(
        'GET',
        Uri.parse('${_client.baseUrl}/api/v1/photo/labels/backups?limit=10'),
        headers: <String, String>{
          'content-type': 'application/json',
          if (token != null && token.isNotEmpty) 'authorization': 'Bearer $token',
        },
      );
      if (!mounted || !res.isOk) return;
      final data = res.json;
      final items = data is Map ? data['items'] : null;
      final locked = data is Map ? (data['locked'] as num?)?.toInt() ?? 0 : 0;
      setState(() {
        _labelsLocked = locked;
        _labelBackups = items is List
            ? items
                .whereType<Map>()
                .map((e) => Map<String, dynamic>.from(e))
                .toList()
            : const [];
      });
    } catch (_) {
      /* 读不到备份列表不影响其它设置项 */
    }
  }

  Future<void> _restoreLabelBatch(Map<String, dynamic> batch) async {
    final id = '${batch['id'] ?? ''}';
    if (id.isEmpty || _labelsBusy) return;
    final messenger = ScaffoldMessenger.of(context);
    final ok = await _confirm(
      tr('photo.labels.restore'),
      tr('photo.labels.restoreConfirm'),
    );
    if (!ok) return;
    setState(() => _labelsBusy = true);
    try {
      final token = ApiSession.instance.token;
      final res = await _client.transport.send(
        'POST',
        Uri.parse('${_client.baseUrl}/api/v1/photo/labels/restore'),
        headers: <String, String>{
          'content-type': 'application/json',
          if (token != null && token.isNotEmpty) 'authorization': 'Bearer $token',
        },
        body: utf8.encode(jsonEncode({'batchId': id})),
      );
      if (!res.isOk) throw StateError('HTTP ${res.statusCode}: ${res.text}');
      if (!mounted) return;
      NasSnack.showOn(messenger, tr('photo.labels.restored'));
      await _loadLabelBackups();
    } catch (e) {
      if (!mounted) return;
      NasSnack.showOn(
        messenger,
        tr('photo.labels.restoreFailed', {'error': '$e'}),
        error: true,
      );
    } finally {
      if (mounted) setState(() => _labelsBusy = false);
    }
  }

  Future<void> _unlockLabels() async {
    if (_labelsBusy) return;
    final messenger = ScaffoldMessenger.of(context);
    final ok = await _confirm(
      tr('photo.labels.unlock'),
      tr('photo.labels.unlockConfirm'),
    );
    if (!ok) return;
    setState(() => _labelsBusy = true);
    try {
      final token = ApiSession.instance.token;
      final res = await _client.transport.send(
        'POST',
        Uri.parse('${_client.baseUrl}/api/v1/photo/labels/unlock'),
        headers: <String, String>{
          'content-type': 'application/json',
          if (token != null && token.isNotEmpty) 'authorization': 'Bearer $token',
        },
        body: utf8.encode('{}'),
      );
      if (!res.isOk) throw StateError('HTTP ${res.statusCode}: ${res.text}');
      final data = res.json;
      final count = data is Map ? (data['count'] as num?)?.toInt() ?? 0 : 0;
      if (!mounted) return;
      NasSnack.showOn(messenger, tr('photo.labels.unlocked', {'count': '$count'}));
      await _loadLabelBackups();
    } catch (e) {
      if (!mounted) return;
      NasSnack.showOn(
        messenger,
        tr('photo.labels.unlockFailed', {'error': '$e'}),
        error: true,
      );
    } finally {
      if (mounted) setState(() => _labelsBusy = false);
    }
  }

  Widget _labelBackupCard() {
    return _card(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          _titleRow(
            title: tr('photo.labels.title'),
            subtitle: tr('photo.labels.hint'),
            trailing: IconButton(
              tooltip: tr('photo.labels.title'),
              onPressed: _labelsBusy ? null : _loadLabelBackups,
              icon: const Icon(Icons.refresh, size: 18),
            ),
          ),
          const SizedBox(height: 8),
          if (_labelsLocked > 0)
            Row(
              children: [
                Expanded(
                  child: Text(
                    tr('photo.labels.locked', {'count': '$_labelsLocked'}),
                    style: TextStyle(
                      fontSize: 11,
                      color: context.nasTextSecondary,
                    ),
                  ),
                ),
                TextButton(
                  onPressed: _labelsBusy ? null : _unlockLabels,
                  child: Text(tr('photo.labels.unlock')),
                ),
              ],
            ),
          if (_labelBackups.isEmpty)
            Text(
              tr('photo.labels.empty'),
              style: TextStyle(
                fontSize: NasTokens.fontCaption,
                color: context.nasTextSecondary,
              ),
            )
          else
            for (final b in _labelBackups) _labelBackupRow(b),
        ],
      ),
    );
  }

  String _two(int n) => n.toString().padLeft(2, '0');

  Widget _labelBackupRow(Map<String, dynamic> b) {
    final ts = (b['createdAt'] as num?)?.toInt() ?? 0;
    final dt = DateTime.fromMillisecondsSinceEpoch(ts * 1000);
    final date =
        '${dt.year}-${_two(dt.month)}-${_two(dt.day)} ${_two(dt.hour)}:${_two(dt.minute)}';
    final restored = b['restoredAt'] != null;
    final photos = (b['photoCount'] as num?)?.toInt() ?? 0;
    final scene = (b['sceneRows'] as num?)?.toInt() ?? 0;
    final tags = (b['sceneTagRows'] as num?)?.toInt() ?? 0;
    final activity = (b['activityRows'] as num?)?.toInt() ?? 0;
    return Padding(
      padding: const EdgeInsets.only(top: 6),
      child: Row(
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(date, style: const TextStyle(fontSize: 13)),
                Text(
                  tr('photo.labels.batchLine', {
                    'photos': '$photos',
                    'scene': '$scene',
                    'tags': '$tags',
                    'activity': '$activity',
                  }),
                  style: TextStyle(
                    fontSize: 11,
                    color: context.nasTextSecondary,
                  ),
                ),
              ],
            ),
          ),
          if (restored)
            Text(
              tr('photo.labels.restoredAt'),
              style: TextStyle(fontSize: 12, color: context.nasTextSecondary),
            )
          else
            TextButton(
              onPressed: _labelsBusy ? null : () => _restoreLabelBatch(b),
              child: Text(tr('photo.labels.restore')),
            ),
        ],
      ),
    );
  }

  Future<void> _loadModelApi() async {    try {
      final api = await _client.photoAiModelApi();
      if (!mounted) return;
      setState(() {
        _modelApi = api;
        _modelBaseCtrl.text = api.baseUrl;
        _modelNameCtrl.text = api.model;
        _modelEnabled = api.enabled;
      });
    } catch (_) {
      // 没有读权限时不挡其它设置项
    }
  }

  Future<void> _saveModelApi() async {
    if (_modelBusy) return;
    setState(() => _modelBusy = true);
    try {
      final key = _modelKeyCtrl.text.trim();
      await _client.photoAiModelApiSet(
        body: PhotoModelApiBody(
          baseUrl: _modelBaseCtrl.text.trim(),
          model: _modelNameCtrl.text.trim(),
          enabled: _modelEnabled,
          apiKey: key.isEmpty ? null : key,
        ),
      );
      _modelKeyCtrl.clear();
      await _loadModelApi();
      if (mounted) NasSnack.show(context, tr('photo.ai.saved'));
    } catch (e) {
      if (mounted) NasSnack.show(context, '$e');
    } finally {
      if (mounted) setState(() => _modelBusy = false);
    }
  }

  /// 测试用输入框里的值，没保存也能测；密钥留空则用已保存的那把
  Future<void> _testModelApi() async {
    if (_modelBusy) return;
    setState(() => _modelBusy = true);
    try {
      final key = _modelKeyCtrl.text.trim();
      final res = await _client.photoAiModelApiTest(
        body: PhotoModelApiTestBody(
          baseUrl: _modelBaseCtrl.text.trim(),
          model: _modelNameCtrl.text.trim(),
          apiKey: key.isEmpty ? null : key,
        ),
      );
      if (!mounted) return;
      final head = res.ok ? tr('photo.modelApi.ok') : tr('photo.modelApi.fail');
      final extra = res.ok
          ? ' · ${res.latencyMs}ms'
              '${res.models.isEmpty ? '' : ' · ${tr('photo.modelApi.models')} ${res.models.length}'}'
          : ' · ${res.message}';
      NasSnack.show(context, '$head$extra');
    } catch (e) {
      if (mounted) NasSnack.show(context, '${tr('photo.modelApi.fail')}: $e');
    } finally {
      if (mounted) setState(() => _modelBusy = false);
    }
  }

  Widget _modelApiCard() {
    final api = _modelApi;
    return _card(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          _titleRow(
            title: tr('photo.modelApi.title'),
            subtitle: tr('photo.modelApi.hint'),
          ),
          const SizedBox(height: 12),
          TextField(
            controller: _modelBaseCtrl,
            decoration: InputDecoration(
              labelText: tr('photo.modelApi.base'),
              isDense: true,
              border: const OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 10),
          TextField(
            controller: _modelNameCtrl,
            decoration: InputDecoration(
              labelText: tr('photo.modelApi.model'),
              isDense: true,
              border: const OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 10),
          TextField(
            controller: _modelKeyCtrl,
            obscureText: !_modelKeyVisible,
            decoration: InputDecoration(
              labelText: tr('photo.modelApi.key'),
              helperText: api?.hasKey == true
                  ? '${tr('photo.modelApi.keyKept')} ····${api!.keyTail}'
                  : tr('photo.modelApi.noKey'),
              isDense: true,
              border: const OutlineInputBorder(),
              suffixIcon: IconButton(
                icon: Icon(
                  _modelKeyVisible ? Icons.visibility_off : Icons.visibility,
                  size: 18,
                ),
                onPressed: () => setState(() => _modelKeyVisible = !_modelKeyVisible),
              ),
            ),
          ),
          SwitchListTile(
            value: _modelEnabled,
            onChanged: (v) => setState(() => _modelEnabled = v),
            title: Text(tr('settings.llm.enable')),
            dense: true,
            contentPadding: EdgeInsets.zero,
          ),
          const SizedBox(height: 6),
          Wrap(
            spacing: 10,
            runSpacing: 8,
            children: [
              FilledButton(
                onPressed: _modelBusy ? null : _saveModelApi,
                child: Text(tr('photo.modelApi.save')),
              ),
              OutlinedButton(
                onPressed: _modelBusy ? null : _testModelApi,
                child: Text(
                  _modelBusy ? tr('photo.modelApi.testing') : tr('photo.modelApi.test'),
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    if (_loading) return const NasLoading();
    if (_error != null) return NasErrorState(message: _error!, onRetry: _load);
    final s = _settings!;
    return ListView(
      padding: const EdgeInsets.fromLTRB(16, 12, 16, 28),
      children: [
        Text(
          tr('photo.ai.hint'),
          style: TextStyle(
            fontSize: NasTokens.fontCaption,
            color: context.nasTextSecondary,
          ),
        ),
        const SizedBox(height: 14),
        _modelApiCard(),
        const SizedBox(height: 14),
        _mcpCard(),
        const SizedBox(height: 14),
        _gpuCard(s),
        const SizedBox(height: 14),
        _modulesCard(s),
        const SizedBox(height: 14),
        _labelBackupCard(),
        const SizedBox(height: 14),
        _faceCard(s),
      ],
    );
  }

  Widget _card({required Widget child, EdgeInsets? padding}) {
    // 各设置卡统一走面板材质，不再用近黑的 surfaceContainerHigh
    final style = context.nasStyle;
    return Container(
      padding: padding ?? const EdgeInsets.all(16),
      decoration: BoxDecoration(
        color: style.panelColor,
        borderRadius: BorderRadius.circular(14),
        border: Border.all(color: style.panelBorderColor),
      ),
      child: child,
    );
  }

  Widget _titleRow({
    required String title,
    String? subtitle,
    Widget? trailing,
  }) {
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(title, style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 14)),
              if (subtitle != null) ...[
                const SizedBox(height: 3),
                Text(
                  subtitle,
                  style: TextStyle(
                    fontSize: NasTokens.fontCaption,
                    color: context.nasTextSecondary,
                  ),
                ),
              ],
            ],
          ),
        ),
        if (trailing != null) ...[const SizedBox(width: 10), trailing],
      ],
    );
  }

  Widget _mcpCard() {
    final mcp = _mcp;
    if (mcp == null) return const SizedBox.shrink();
    final scheme = Theme.of(context).colorScheme;
    return _card(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          _titleRow(
            title: tr('photo.ai.mcp'),
            subtitle: tr('photo.ai.mcp.readonly'),
            trailing: Switch(
              value: mcp.enabled,
              onChanged: (v) => _run(
                tr('photo.ai.mcp'),
                () => _client.photoMcpConfigSet(body: PhotoMcpConfigBody(enabled: v)),
              ),
            ),
          ),
          const SizedBox(height: 12),
          _kv(tr('photo.ai.mcp.endpoint'), mcp.baseUrl),
          _kv(tr('photo.ai.mcp.token'), mcp.tokenMasked),
          Row(
            children: [
              Expanded(child: Text(tr('photo.ai.mcp.uid'), style: TextStyle(fontSize: 12, color: context.nasTextSecondary))),
              NasDropdown<String>(
                value: mcp.uid.isEmpty ? null : mcp.uid,
                hint: Text(tr('photo.ai.mcp.noUid')),
                underline: const SizedBox.shrink(),
                items: [
                  for (final u in _users)
                    DropdownMenuItem(
                      value: '${u['id'] ?? u['uid'] ?? ''}',
                      child: Text('${u['name'] ?? u['username'] ?? u['id'] ?? ''}'),
                    ),
                  if (mcp.uid.isNotEmpty && !_users.any((u) => '${u['id'] ?? u['uid'] ?? ''}' == mcp.uid))
                    DropdownMenuItem(value: mcp.uid, child: Text(mcp.uid)),
                ],
                onChanged: (v) {
                  if (v == null) return;
                  _run(
                    tr('photo.ai.mcp'),
                    () => _client.photoMcpConfigSet(body: PhotoMcpConfigBody(uid: v)),
                  );
                },
              ),
            ],
          ),
          _kv(tr('photo.ai.mcp.tools'), mcp.tools.join(' · ')),
          const SizedBox(height: 8),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              OutlinedButton(
                onPressed: () async {
                  final ok = await _confirm(
                    tr('photo.ai.mcp.rotate'),
                    tr('photo.ai.mcp.rotateConfirm'),
                  );
                  if (!ok) return;
                  await _run(tr('photo.ai.mcp.rotate'), () async {
                    final res = await _client.photoMcpTokenRotate();
                    await Clipboard.setData(ClipboardData(text: res.token));
                    return null;
                  });
                },
                child: Text(tr('photo.ai.mcp.rotate')),
              ),
              OutlinedButton(
                onPressed: () async {
                  final token = mcp.tokenMasked;
                  final body =
                      '{"mcpServers":{"colanas-photo":{"type":"http","url":"${mcp.baseUrl}","headers":{"Authorization":"Bearer ${tr('photo.ai.mcpTokenPlaceholder')}"}}}}';
                  await Clipboard.setData(ClipboardData(text: body));
                  if (!mounted) return;
                  NasSnack.show(context, '${tr('photo.ai.mcp.copied')} $token');
                },
                child: Text(tr('photo.ai.mcp.copy')),
              ),
            ],
          ),
          if (scheme.brightness == Brightness.dark) const SizedBox(height: 0),
        ],
      ),
    );
  }

  Widget _kv(String key, String value) {
    return Padding(
      padding: const EdgeInsets.only(bottom: 6),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SizedBox(
            width: 86,
            child: Text(
              key,
              style: TextStyle(fontSize: 12, color: context.nasTextSecondary),
            ),
          ),
          Expanded(
            child: SelectableText(
              value,
              style: const TextStyle(fontSize: 12, fontFamily: 'monospace'),
            ),
          ),
        ],
      ),
    );
  }

  Widget _gpuCard(PhotoAiSettings s) {
    return _card(
      child: _switchRow(
        title: tr('photo.ai.gpu'),
        subtitle: tr('photo.ai.gpuHint'),
        value: s.config.gpuPrefer,
        onChanged: (v) => _save(PhotoAiConfigBody(gpuPrefer: v)),
      ),
    );
  }

  /// 已完成 / 总数：面板要显示「120/19113」，只有百分比时几千张里跑十张看着像没动
  (int, int) _counts(PhotoAiSettings s, String key) {
    for (final job in s.queue.jobs) {
      if (job.key == key) return (job.done, job.total);
    }
    return (0, 0);
  }

  /// 「（120/19113 · 1%）」；没有条目口径（total=0）时返回空串
  String _progressSuffix(int percent, (int, int) counts) {
    final (done, total) = counts;
    if (total <= 0) return '';
    return tr('photo.ai.progressDoneTotal', {
      'done': '$done',
      'total': '$total',
      'percent': '$percent',
    });
  }

  Widget _modulesCard(PhotoAiSettings s) {
    return _card(
      child: Column(
        children: [
          // 一个人脸 / 场景 / 活动 / 文字的总开关：一次解码全部跑完，
          // 单独开关只会在「BASE 位」上互相踩（见 _aiMasterOn 注释）。
          _switchRow(
            title: tr('photo.ai.master'),
            subtitle: tr('photo.ai.masterHint'),
            value: _aiMasterOn(s),
            onChanged: _setAiMaster,
            onStart: _startAll,
            startTooltip: tr('photo.ai.startAll'),
          ),
          const SizedBox(height: 6),
          // 合并开关后仍要能单独清空某一类结果重跑。
          // 人脸 / 场景 / 向量共用 AI_DONE_BASE 一个位，所以只能整组重置。
          Wrap(
            spacing: 4,
            runSpacing: 2,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text(
                '${tr('photo.ai.resetKind')}：',
                style: TextStyle(fontSize: 12, color: context.nasTextSecondary),
              ),
              _kindReset(tr('photo.ai.kind.base'), 'place'),
              _kindReset(tr('photo.ai.kind.activity'), 'activity'),
              _kindReset(tr('photo.ai.kind.ocr'), 'ocr'),
            ],
          ),
          const Divider(height: 22),
          _moduleRow(
            title: tr('photo.ai.enableSimilar'),
            subtitle: tr('photo.ai.sub.similar'),
            percent: s.progress.similarScan,
            counts: _counts(s, 'similar'),
            secondPercent: s.progress.similarCompare,
            value: s.config.similarEnabled,
            onChanged: (v) => _save(PhotoAiConfigBody(similarEnabled: v)),
            onReset: () => _run(
              tr('photo.ai.reset'),
              () => _client.photoAiReset(body: const PhotoAiResetBody(kind: 'similar')),
            ),
          ),
          const Divider(height: 22),
          SwitchListTile(
            value: s.config.petEnabled,
            onChanged: (v) => _save(PhotoAiConfigBody(petEnabled: v)),
            title: Text(tr('photo.ai.enablePet')),
            subtitle: Text(tr('photo.ai.sub.pet')),
            dense: true,
            contentPadding: EdgeInsets.zero,
          ),
        ],
      ),
    );
  }

  Widget _kindReset(String label, String kind) {
    return TextButton(
      onPressed: _busy
          ? null
          : () => _run(
                tr('photo.ai.reset'),
                () => _client.photoAiReset(body: PhotoAiResetBody(kind: kind)),
              ),
      style: TextButton.styleFrom(
        minimumSize: const Size(0, 30),
        padding: const EdgeInsets.symmetric(horizontal: 6),
        tapTargetSize: MaterialTapTargetSize.shrinkWrap,
      ),
      child: Text(label, style: const TextStyle(fontSize: 12)),
    );
  }

  Widget _moduleRow({
    required String title,
    required String subtitle,
    required int percent,
    required (int, int) counts,
    required bool value,
    required ValueChanged<bool> onChanged,
    required VoidCallback onReset,
    VoidCallback? onStart,
    String? startTooltip,
    int? secondPercent,
  }) {
    return _titleRow(
      title: '$title${_progressSuffix(percent, counts)}',
      subtitle: secondPercent == null
          ? subtitle
          : '$subtitle · ${tr('photo.ai.scanCompare', {'scan': '$percent', 'compare': '$secondPercent'})}',
      trailing: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (onStart != null) IconButton(
            tooltip: startTooltip ?? title,
            onPressed: _busy ? null : onStart,
            icon: const Icon(Icons.play_arrow, size: 20),
          ),
          TextButton(onPressed: _busy ? null : onReset, child: Text(tr('photo.ai.reset'))),
          const SizedBox(width: 8),
          Switch(value: value, onChanged: onChanged),
        ],
      ),
    );
  }

  Widget _faceCard(PhotoAiSettings s) {
    return _card(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          // 人脸识别的总开关已并进上面那张卡的「开启 AI 识别」，这里只留人脸专属设置，
          // 避免同一件事出现两个开关、互相看起来像没联动。
          Row(
            children: [
              Expanded(
                child: Text(
                  tr('photo.ai.faceSection'),
                  style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 14),
                ),
              ),
              Text(
                tr('photo.ai.progressDoneTotal', {
                  'done': '${_counts(s, 'face').$1}',
                  'total': '${_counts(s, 'face').$2}',
                  'percent': '${s.progress.face}',
                }),
                style: TextStyle(fontSize: 12, color: context.nasTextSecondary),
              ),
            ],
          ),
          const Divider(height: 22),
          _titleRow(
            title: tr('photo.ai.backfillTitle'),
            subtitle: tr('photo.ai.backfillHint'),
            trailing: FilledButton.tonalIcon(
              onPressed: _busy ? null : _backfillFaces,
              icon: const Icon(Icons.crop_free, size: 16),
              label: Text(tr('photo.ai.backfillRun')),
            ),
          ),
          const Divider(height: 22),
          _titleRow(
            title: tr('photo.ai.autoHide'),
            subtitle: tr('photo.ai.autoHideHint'),
            trailing: NasDropdown<int>(
              value: s.config.faceMinShowCount,
              underline: const SizedBox.shrink(),
              items: [
                for (final n in const [0, 3, 5, 10])
                  DropdownMenuItem(
                    value: n,
                    child: Text(n == 0 ? tr('photo.ai.hideNone') : tr('photo.ai.hideLess', {'count': '$n'})),
                  ),
              ],
              onChanged: (v) {
                if (v == null) return;
                _save(PhotoAiConfigBody(faceMinShowCount: v));
              },
            ),
          ),
          const Divider(height: 22),
          Row(
            children: [
              Expanded(
                child: Text(
                  tr('photo.ai.faceTuning'),
                  style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 14),
                ),
              ),
              TextButton.icon(
                onPressed: _busy
                    ? null
                    : () => _run(
                          tr('photo.ai.save'),
                          () => _client.photoFaceTuning(
                            body: PhotoAiTuningBody(
                              matchSim: _matchSim,
                              minVotes: _minVotes,
                              threads: _threads,
                            ),
                          ),
                        ),
                icon: const Icon(Icons.save_outlined, size: 16),
                label: Text(tr('photo.ai.save')),
              ),
            ],
          ),
          const SizedBox(height: 2),
          Text(
            tr('photo.ai.faceTuningHint'),
            style: TextStyle(fontSize: NasTokens.fontCaption, color: context.nasTextSecondary),
          ),
          const SizedBox(height: 10),
          _slider(
            label: tr('photo.ai.matchSim'),
            hint: tr('photo.ai.matchSimHint'),
            valueText: _matchSim.toStringAsFixed(2),
            child: Slider(
              value: _matchSim,
              min: 0.3,
              max: 0.75,
              divisions: 9,
              label: _matchSim.toStringAsFixed(2),
              onChanged: (v) => setState(() => _matchSim = v),
            ),
          ),
          _slider(
            label: tr('photo.ai.minVotes'),
            hint: tr('photo.ai.minVotesHint'),
            valueText: '$_minVotes',
            child: Slider(
              value: _minVotes.toDouble(),
              min: 1,
              max: 8,
              divisions: 7,
              label: '$_minVotes',
              onChanged: (v) => setState(() => _minVotes = v.round()),
            ),
          ),
          _titleRow(
            title: tr('photo.ai.threads'),
            subtitle: tr('photo.ai.threadsHint'),
            trailing: NasDropdown<int>(
              value: _threads,
              underline: const SizedBox.shrink(),
              items: [
                for (final n in const [1, 2, 3, 4, 6, 8])
                  DropdownMenuItem(value: n, child: Text('$n')),
              ],
              onChanged: (v) {
                if (v != null) setState(() => _threads = v);
              },
            ),
          ),
          const SizedBox(height: 14),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              OutlinedButton.icon(
                onPressed: _busy
                    ? null
                    : () => _run(
                          tr('photo.ai.rescanMissing'),
                          () => _client.photoFaceRescanMissing(
                            body: const PhotoFaceRescanBody(limit: 200),
                          ),
                        ),
                icon: const Icon(Icons.find_in_page_outlined, size: 16),
                label: Text(tr('photo.ai.rescanMissing')),
              ),
              OutlinedButton.icon(
                onPressed: _busy
                    ? null
                    : () => _run(
                          tr('photo.ai.mergeSimilar'),
                          () => _client.photoFaceMergeSimilar(
                            body: const PhotoFaceMergeSimilarBody(dryRun: false, rounds: 1),
                          ),
                        ),
                icon: const Icon(Icons.merge_type, size: 16),
                label: Text(tr('photo.ai.mergeSimilar')),
              ),
              OutlinedButton.icon(
                onPressed: _busy
                    ? null
                    : () async {
                        final ok = await _confirm(
                          tr('photo.ai.resetAll'),
                          tr('photo.ai.resetAllConfirm'),
                        );
                        if (!ok) return;
                        await _run(
                          tr('photo.ai.resetAll'),
                          () => _client.photoFaceResetAll(),
                        );
                      },
                icon: const Icon(Icons.delete_forever_outlined, size: 16),
                label: Text(tr('photo.ai.resetAll')),
              ),
              OutlinedButton.icon(
                onPressed: _busy
                    ? null
                    : () => _run(
                          tr('photo.ai.purge'),
                          () => _client.photoFacePurge(),
                        ),
                icon: const Icon(Icons.cleaning_services_outlined, size: 16),
                label: Text(tr('photo.ai.purge')),
              ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _slider({
    required String label,
    required String hint,
    required String valueText,
    required Widget child,
  }) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            Expanded(child: Text(label, style: const TextStyle(fontSize: 13))),
            Text(valueText, style: const TextStyle(fontWeight: FontWeight.w700, fontSize: 13)),
          ],
        ),
        Text(
          hint,
          style: TextStyle(fontSize: NasTokens.fontCaption, color: context.nasTextSecondary),
        ),
        child,
      ],
    );
  }

  Widget _switchRow({
    required String title,
    required String subtitle,
    required bool value,
    required ValueChanged<bool> onChanged,
    VoidCallback? onStart,
    String? startTooltip,
  }) {
    return _titleRow(
      title: title,
      subtitle: subtitle,
      trailing: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (onStart != null)
            IconButton(
              tooltip: startTooltip ?? title,
              onPressed: _busy ? null : onStart,
              icon: const Icon(Icons.play_arrow, size: 20),
            ),
          Switch(value: value, onChanged: onChanged),
        ],
      ),
    );
  }

  Future<bool> _confirm(String title, String message) async {
    final res = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: Text(title),
        content: Text(message),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(context).pop(false),
            child: Text(tr('common.cancel')),
          ),
          FilledButton(
            onPressed: () => Navigator.of(context).pop(true),
            child: Text(tr('common.ok')),
          ),
        ],
      ),
    );
    return res == true;
  }
}