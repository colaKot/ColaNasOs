import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:nas_ui/nas_ui.dart';
import 'package:url_launcher/url_launcher.dart';

import '../../core/page_origin.dart';
import '../../core/session.dart';
import '../../core/settings_store.dart';
import '../../shell/app_nav_shell.dart';
import '../../shell/app_shell.dart';
import '../files/files_page.dart';
import '../rss/rss_page.dart';
import 'transmission_settings_page.dart';

/// 下载器（Transmission）：单一任务列表 + 状态筛选 + 多选批量操作 + 全局限速。
///
/// 早先是「下载中 / 暂停 / 做种」三个分区，分区把批量操作割成三段（想同时暂停
/// 下载中和做种的任务得点两次），信息密度也低。现在统一成一个列表：
/// 状态靠行首图标 + 颜色区分，顶部按状态筛，操作走全站统一的多选浮层条
/// （`NasSelectionController` + `NasSelectionFloatingBar`）。
///
/// 全局限速是 transmission 的 `session-set`：界面按 MB/s 输入，服务端换算成 KB/s。
/// 自定义规则存在服务端配置里（限速是下载器级别的，多端应看到同一份）。
class TransmissionPage extends StatefulWidget {
  const TransmissionPage({super.key});

  @override
  State<TransmissionPage> createState() => _TransmissionPageState();
}

/// 任务在界面上的七种状态（对齐 transmission 的 status + errorString）
enum _TaskState {
  downloading('transmission.state.downloading', Icons.arrow_downward),
  verifying('transmission.state.verifying', Icons.sync),
  queued('transmission.state.queued', Icons.schedule),
  seeding('transmission.state.seeding', Icons.arrow_upward),
  paused('transmission.state.paused', Icons.pause),
  completed('transmission.state.completed', Icons.check),
  error('transmission.state.error', Icons.priority_high);

  const _TaskState(this.labelKey, this.icon);

  final String labelKey;
  final IconData icon;

  /// 枚举顺序 = 默认排序优先级（下载中 > 校验中 > 排队中 > 做种中 > 暂停 > 完成 > 错误）
  int get priority => index;
}

/// 列表排序方式
enum _SortBy {
  smart('transmission.sort.smart'),
  added('transmission.sort.added'),
  name('transmission.sort.name'),
  size('transmission.sort.size');

  const _SortBy(this.labelKey);

  final String labelKey;
}

class _TransmissionPageState extends State<TransmissionPage> {
  bool _loading = true;
  String _error = '';
  String _hint = '';
  String _webPath = '';
  String _webTicket = '';
  bool _webReady = false;
  String _source = '';
  bool _ready = true;
  List<Map<String, dynamic>> _items = const [];

  /// hash → peer 连接情况（隐藏路由 `/pt/torrents/peers`）
  Map<String, Map<String, dynamic>> _peers = const {};

  /// 全局速度与限速现状（KB/s）
  int _downRate = 0;
  int _upRate = 0;
  int _downLimitKB = 0;
  int _upLimitKB = 0;

  /// 累计上传 / 端口连通性（隐藏路由 `/pt/torrents/net`）
  int _upTotal = 0;
  int _peerPort = 0;
  bool _portKnown = false;
  bool _portOpen = false;

  /// 限速规则（内置三套 + 自定义）
  List<_LimitRule> _rules = const [];

  final _sel = NasSelectionController();
  final _searchCtrl = TextEditingController();
  String _search = '';

  /// null = 全部
  _TaskState? _filter;

  /// 排序：默认「智能」= 状态优先 + 添加时间倒序
  _SortBy _sort = _SortBy.smart;

  bool _compact = false;
  bool _showRatio = true;
  bool _showPeers = true;
  bool _showSize = true;

  final Set<String> _completedHashes = <String>{};
  Timer? _timer;

  /// 轮询防叠加 / 防乱序：只认最后一次发起的请求
  int _loadSeq = 0;
  bool _refreshInFlight = false;

  /// 最近一次轮询没拿到下载器响应，但列表还在沿用上一次成功的数据
  bool _stale = false;
  DateTime? _lastOkAt;

  static const _kCompact = 'transmission.compact';
  static const _kColumns = 'transmission.columns';
  static const _kSort = 'transmission.sort';

  @override
  void initState() {
    super.initState();
    _sel.addListener(_onSelection);
    _searchCtrl.addListener(_onSearch);
    _restorePrefs();
    _load();
    unawaited(_loadRules());
    _timer = Timer.periodic(const Duration(seconds: 5), (_) => _load(silent: true));
  }

  @override
  void dispose() {
    _timer?.cancel();
    _sel.removeListener(_onSelection);
    _sel.dispose();
    _searchCtrl.removeListener(_onSearch);
    _searchCtrl.dispose();
    super.dispose();
  }

  void _onSelection() {
    if (mounted) setState(() {});
  }

  void _onSearch() {
    if (mounted) setState(() => _search = _searchCtrl.text.trim());
  }

  /// 紧凑模式 / 显示列是「这台设备的习惯」，存本地设置（桌面 settings.json / Web localStorage）
  void _restorePrefs() {
    final store = SettingsStore.instance;
    _compact = store.getBool(_kCompact) ?? false;
    final cols = store.getString(_kColumns);
    if (cols != null) {
      final hidden = cols.split(',').map((e) => e.trim()).toSet();
      _showRatio = !hidden.contains('ratio');
      _showPeers = !hidden.contains('peers');
      _showSize = !hidden.contains('size');
    }
    final sort = store.getString(_kSort);
    for (final v in _SortBy.values) {
      if (v.name == sort) _sort = v;
    }
  }

  Future<void> _savePrefs() async {
    final store = SettingsStore.instance;
    await store.setBool(_kCompact, _compact);
    await store.setString(
      _kColumns,
      <String>[
        if (!_showRatio) 'ratio',
        if (!_showPeers) 'peers',
        if (!_showSize) 'size',
      ].join(','),
    );
    await store.setString(_kSort, _sort.name);
  }

  // ------------------------------------------------------------------ 数据

  Future<void> _load({bool silent = false}) async {
    // 上一轮还没回来就不叠加：下载器慢的时候，5s 定时器会和上一次请求撞在一起
    if (silent && _refreshInFlight) return;
    final seq = ++_loadSeq;
    _refreshInFlight = true;
    if (!silent) {
      setState(() {
        _loading = true;
        _error = '';
      });
    }
    try {
      final results = await Future.wait<Object?>([
        ApiSession.instance.client.ptTorrents(),
        _fetchPeers(),
        _fetchNet(),
      ]);
      if (!mounted || seq != _loadSeq) return;
      final res = results[0] as Map<String, dynamic>;
      final peers = results[1] as Map<String, Map<String, dynamic>>?;
      final net = results[2] as Map<String, dynamic>?;
      final list = (res['items'] as List? ?? const [])
          .whereType<Map>()
          .map((e) => Map<String, dynamic>.from(e))
          .toList();
      final ok = res['ok'] != false;
      final session = (res['session'] as Map?) ?? const {};
      final hint = (res['message'] ?? '').toString();
      final source = hint.contains('内置 transmission')
          ? tr('transmission.builtin')
          : hint.contains('自动发现')
              ? tr('transmission.external')
              : '';

      // 已经有列表在显示时，这次轮询失败只标记「暂时失联」：不清空列表，
      // 也不把速度和端口统计清零。下载负载高时 RPC 偶尔超时，
      // 整页闪成「下载器不可用」比晚几秒刷新更糟（惯性显示上一帧）。
      if (!ok && list.isEmpty && _items.isNotEmpty) {
        setState(() {
          _ready = false;
          _stale = true;
          _hint = hint;
          if (source.isNotEmpty) _source = source;
          _loading = false;
          _error = '';
        });
        return;
      }

      final hashes = list.map((e) => _hashOf(e)).toSet();
      // 轮询后列表变了：选择态里已经不存在的任务要清掉（先算好再进 setState，
      // 免得 controller 的 notify 在 setState 回调里再触发一次重建）
      final alive = _sel.ids.where(hashes.contains).toList();
      if (alive.length != _sel.count) _sel.selectAll(alive);
      setState(() {
        _items = list;
        if (peers != null) _peers = peers;
        if (net != null) {
          _upTotal = (net['upTotal'] as num?)?.toInt() ?? 0;
          _peerPort = (net['peerPort'] as num?)?.toInt() ?? 0;
          _portKnown = net['portKnown'] == true;
          _portOpen = net['portOpen'] == true;
        }
        _downRate = (session['downRate'] as num?)?.toInt() ?? 0;
        _upRate = (session['upRate'] as num?)?.toInt() ?? 0;
        _downLimitKB = (session['downLimitKB'] as num?)?.toInt() ?? 0;
        _upLimitKB = (session['upLimitKB'] as num?)?.toInt() ?? 0;
        _hint = hint;
        _webPath = (res['webPath'] ?? '').toString();
        _webTicket = (res['webTicket'] ?? '').toString();
        _webReady = res['webReady'] == true;
        if (source.isNotEmpty) _source = source;
        _ready = ok;
        _stale = !ok;
        if (ok) _lastOkAt = DateTime.now();
        _error = '';
        _loading = false;
      });
      if (ok) unawaited(_syncCompleted(list));
    } catch (e) {
      if (!mounted || seq != _loadSeq) return;
      setState(() {
        _loading = false;
        _error = '$e';
        // 有旧列表就继续显示，只标成暂时失联；从来没加载出数据才落到错误页
        if (_items.isNotEmpty) {
          _ready = false;
          _stale = true;
        }
      });
    } finally {
      if (seq == _loadSeq) _refreshInFlight = false;
    }
  }

  Future<void> _loadRules() async {
    try {
      final res = await ApiSession.instance.client.ptLimitRules();
      final list = (res['items'] as List? ?? const [])
          .whereType<Map>()
          .map((e) => _LimitRule.fromJson(Map<String, dynamic>.from(e)))
          .toList();
      if (!mounted) return;
      setState(() => _rules = list);
    } catch (_) {
      // 规则列表拿不到不影响任务列表；限速下拉只剩「全速」
    }
  }

  Future<void> _syncCompleted(List<Map<String, dynamic>> list) async {
    final done = list
        .where((e) => ((e['percent'] as num?)?.toDouble() ?? 0) >= 1)
        .map(_hashOf)
        .where((h) => h.isNotEmpty)
        .toSet();
    final fresh = done.difference(_completedHashes);
    _completedHashes
      ..clear()
      ..addAll(done);
    if (fresh.isEmpty) return;
    try {
      await ApiSession.instance.client.ptDownloadSyncStatus();
    } catch (_) {
      /* 同步失败不影响列表展示，下次轮询还会再试 */
    }
  }

  Future<Map<String, Map<String, dynamic>>?> _fetchPeers() async {
    try {
      final client = ApiSession.instance.client;
      final token = ApiSession.instance.token;
      final res = await client.transport.send(
        'GET',
        Uri.parse('${client.baseUrl}/api/v1/pt/torrents/peers'),
        headers: <String, String>{
          if (token != null && token.isNotEmpty) 'authorization': 'Bearer $token',
        },
      );
      final data = res.json;
      // 没拿到就返回 null，调用方保留上一次的连接数，别把表格清成 0
      if (data is! Map || data['ok'] == false) return null;
      final out = <String, Map<String, dynamic>>{};
      if (data['items'] is List) {
        for (final e in data['items'] as List) {
          if (e is! Map) continue;
          final hash = '${e['hash'] ?? ''}';
          if (hash.isEmpty) continue;
          out[hash] = Map<String, dynamic>.from(e);
        }
      }
      return out;
    } catch (_) {
      return null;
    }
  }

  /// 累计上传量 + peer 端口连通性。端口探测在服务端后台跑，这里只取结论。
  Future<Map<String, dynamic>?> _fetchNet() async {
    try {
      final client = ApiSession.instance.client;
      final token = ApiSession.instance.token;
      final res = await client.transport.send(
        'GET',
        Uri.parse('${client.baseUrl}/api/v1/pt/torrents/net'),
        headers: <String, String>{
          if (token != null && token.isNotEmpty) 'authorization': 'Bearer $token',
        },
      );
      final data = res.json;
      // 同样：失败返回 null，保留上次的累计上传 / 端口结论
      if (data is! Map || data['ok'] == false) return null;
      return Map<String, dynamic>.from(data);
    } catch (_) {
      return null;
    }
  }

  // ------------------------------------------------------------------ 状态

  static String _hashOf(Map<String, dynamic> t) => (t['hash'] ?? '').toString();

  int _statusOf(Map<String, dynamic> t) => (t['status'] as num?)?.toInt() ?? 0;

  double _percentOf(Map<String, dynamic> t) =>
      ((t['percent'] as num?)?.toDouble() ?? 0).clamp(0.0, 1.0);

  /// transmission status：0 停止、1 校验等待、2 校验中、3 下载等待、4 下载中、
  /// 5 做种等待、6 做种。接口里的 `error` 是 errorString（不是 severity 数字），
  /// 停止且带错误串就是「出错」（tracker 连不上 / 文件被删这类）。
  _TaskState _stateOf(Map<String, dynamic> t) {
    final status = _statusOf(t);
    switch (status) {
      case 1:
      case 2:
        return _TaskState.verifying;
      case 3:
      case 5:
        return _TaskState.queued;
      case 4:
        return _TaskState.downloading;
      case 6:
        return _TaskState.seeding;
      default:
        if ((t['error'] ?? '').toString().trim().isNotEmpty) {
          return _TaskState.error;
        }
        return _percentOf(t) >= 1 ? _TaskState.completed : _TaskState.paused;
    }
  }

  static const List<_TaskState> _filterStages = <_TaskState>[
    _TaskState.downloading,
    _TaskState.verifying,
    _TaskState.queued,
    _TaskState.seeding,
    _TaskState.paused,
    _TaskState.completed,
    _TaskState.error,
  ];

  /// 先按状态优先级、同状态按添加时间倒序（「智能」）；也可以按名字 / 体积排
  List<Map<String, dynamic>> get _visible {
    final keyword = _search.toLowerCase();
    final list = _items.where((t) {
      if (_filter != null && _stateOf(t) != _filter) return false;
      if (keyword.isEmpty) return true;
      final name = '${_titleOf(t)} ${t['name'] ?? ''}'.toLowerCase();
      return name.contains(keyword);
    }).toList();
    int addedOf(Map<String, dynamic> t) => (t['addedAt'] as num?)?.toInt() ?? 0;
    switch (_sort) {
      case _SortBy.smart:
        list.sort((a, b) {
          final byState = _stateOf(a).priority.compareTo(_stateOf(b).priority);
          if (byState != 0) return byState;
          return addedOf(b).compareTo(addedOf(a));
        });
      case _SortBy.added:
        list.sort((a, b) => addedOf(b).compareTo(addedOf(a)));
      case _SortBy.name:
        list.sort(
          (a, b) => _titleOf(a).toLowerCase().compareTo(_titleOf(b).toLowerCase()),
        );
      case _SortBy.size:
        list.sort((a, b) {
          final as = (a['sizeBytes'] as num?)?.toInt() ?? 0;
          final bs = (b['sizeBytes'] as num?)?.toInt() ?? 0;
          return bs.compareTo(as);
        });
    }
    return list;
  }

  int _countOf(_TaskState? state) => state == null
      ? _items.length
      : _items.where((t) => _stateOf(t) == state).length;

  // ------------------------------------------------------------------ 操作

  Future<void> _runAction(
    List<String> hashes,
    String action, {
    bool deleteLocalData = false,
  }) async {
    if (hashes.isEmpty) return;
    final showProgress = action == 'remove';
    BuildContext? dialogCtx;
    if (showProgress) {
      unawaited(showDialog<void>(
        context: context,
        barrierDismissible: false,
        builder: (ctx) {
          dialogCtx = ctx;
          return const _RemoveProgressDialog();
        },
      ));
      await Future<void>.delayed(const Duration(milliseconds: 60));
    }
    void closeProgress() {
      final ctx = dialogCtx;
      if (ctx != null && ctx.mounted) Navigator.of(ctx).pop();
      dialogCtx = null;
    }

    try {
      final res = await ApiSession.instance.client.ptTorrentAction(
        body: {
          'hashes': hashes,
          'action': action,
          if (action == 'remove') 'deleteLocalData': deleteLocalData,
        },
      );
      if (res['ok'] != true) throw StateError((res['message'] ?? '').toString());
      if (!mounted) {
        closeProgress();
        return;
      }
      closeProgress();
      if (action == 'remove') _sel.clear();
      if (action == 'verify' && mounted) {
        NasSnack.show(context, tr('transmission.verifyStarted'));
      }
      await _load(silent: true);
    } catch (e) {
      closeProgress();
      if (!mounted) return;
      final raw = e.toString();
      final friendly = raw.contains('aborted') || raw.contains('timeout')
          ? tr('transmission.actionTimeout')
          : raw;
      NasSnack.show(context, '${tr('transmission.actionFailed')}: $friendly');
      await _load(silent: true);
    }
  }

  Future<void> _confirmRemove(List<String> hashes) async {
    if (hashes.isEmpty) return;
    var deleteFiles = false;
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => StatefulBuilder(
        builder: (ctx, setLocal) => AlertDialog(
          title: Text(tr('transmission.batchRemove')),
          content: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(tr('transmission.removeConfirm')),
              CheckboxListTile(
                value: deleteFiles,
                onChanged: (v) => setLocal(() => deleteFiles = v == true),
                dense: true,
                contentPadding: EdgeInsets.zero,
                controlAffinity: ListTileControlAffinity.leading,
                title: Text(tr('transmission.removeFiles')),
              ),
            ],
          ),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(ctx, false),
              child: Text(tr('common.cancel')),
            ),
            TextButton(
              onPressed: () => Navigator.pop(ctx, true),
              child: Text(tr('common.confirm')),
            ),
          ],
        ),
      ),
    );
    if (ok == true) await _runAction(hashes, 'remove', deleteLocalData: deleteFiles);
  }

  /// 打开下载保存目录：路径在 NAS 上，落到文件 App 里看
  void _openDir(String dir) {
    final path = dir.trim();
    if (path.isEmpty) return;
    FilesPage.openRequest.value = path;
    AppShell.openApp('files');
  }

  Future<void> _copy(String text, String label) async {
    if (text.isEmpty) return;
    await Clipboard.setData(ClipboardData(text: text));
    if (!mounted) return;
    NasSnack.show(context, '${tr('transmission.copied')}: $label');
  }

  String _magnetOf(Map<String, dynamic> t) {
    final hash = _hashOf(t);
    if (hash.isEmpty) return '';
    final name = Uri.encodeComponent(_titleOf(t));
    return 'magnet:?xt=urn:btih:$hash&dn=$name';
  }

  Future<void> _applyLimit(_LimitRule? rule) async {
    final label = rule?.label ?? tr('transmission.limit.off');
    try {
      final res = await ApiSession.instance.client.ptSpeedLimit(
        body: {
          'downMB': rule?.downMB ?? 0,
          'upMB': rule?.upMB ?? 0,
        },
      );
      if (res['ok'] != true) throw StateError((res['message'] ?? '').toString());
      if (!mounted) return;
      setState(() {
        _downLimitKB = (res['downLimitKB'] as num?)?.toInt() ?? 0;
        _upLimitKB = (res['upLimitKB'] as num?)?.toInt() ?? 0;
      });
      NasSnack.show(context, tr('transmission.limit.applied', {'name': label}));
      await _load(silent: true);
    } catch (e) {
      if (!mounted) return;
      NasSnack.show(context, '${tr('transmission.limit.failed')}: $e');
    }
  }

  Future<void> _manageRules() async {
    final next = await showDialog<List<_LimitRule>>(
      context: context,
      builder: (_) => _LimitRulesDialog(initial: _rules),
    );
    if (next == null || !mounted) return;
    setState(() => _rules = next);
  }

  // ------------------------------------------------------------------ 限速菜单

  _LimitRule? get _activeRule {
    if (_downLimitKB == 0 && _upLimitKB == 0) return null;
    for (final rule in _rules) {
      if (rule.downKB == _downLimitKB && rule.upKB == _upLimitKB) return rule;
    }
    return null;
  }

  bool get _limited => _downLimitKB > 0 || _upLimitKB > 0;

  String get _limitLabel {
    if (!_limited) return tr('transmission.limit.off');
    final active = _activeRule;
    if (active != null) return active.label;
    return tr('transmission.limit.custom', {
      'down': _mb(_downLimitKB),
      'up': _mb(_upLimitKB),
    });
  }

  Widget _limitMenu() {
    final scheme = Theme.of(context).colorScheme;
    final presets = _rules.where((r) => r.preset).toList();
    final custom = _rules.where((r) => !r.preset).toList();
    final active = _activeRule;

    PopupMenuItem<String> ruleItem(_LimitRule rule) {
      final selected = active?.id == rule.id;
      return PopupMenuItem<String>(
        value: 'rule:${rule.id}',
        height: 52,
        child: Row(
          children: [
            Icon(
              selected ? Icons.check : Icons.speed,
              size: 16,
              color: selected ? scheme.primary : context.nasTextSecondary,
            ),
            const SizedBox(width: NasTokens.spaceSm),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: [
                  Text(
                    rule.label,
                    style: TextStyle(fontSize: NasTokens.fontCaption,
                        color: selected ? scheme.primary : null),
                  ),
                  Text(
                    rule.detail,
                    style: TextStyle(
                      fontSize: NasTokens.fontMicro,
                      color: context.nasTextSecondary,
                    ),
                  ),
                ],
              ),
            ),
          ],
        ),
      );
    }

    return PopupMenuButton<String>(
      tooltip: tr('transmission.limit.title'),
      onSelected: (value) {
        if (value == 'manage') {
          unawaited(_manageRules());
          return;
        }
        if (value == 'off') {
          unawaited(_applyLimit(null));
          return;
        }
        final id = value.startsWith('rule:') ? value.substring(5) : '';
        _LimitRule? hit;
        for (final rule in _rules) {
          if (rule.id == id) hit = rule;
        }
        if (hit != null) unawaited(_applyLimit(hit));
      },
      itemBuilder: (ctx) => [
        PopupMenuItem<String>(
          value: 'off',
          height: 44,
          child: Row(
            children: [
              Icon(
                _limited ? Icons.speed : Icons.check,
                size: 16,
                color: _limited ? context.nasTextSecondary : scheme.primary,
              ),
              const SizedBox(width: NasTokens.spaceSm),
              Text(tr('transmission.limit.off')),
            ],
          ),
        ),
        if (presets.isNotEmpty) ...[
          const PopupMenuDivider(),
          _menuHeader(tr('transmission.limit.presetGroup')),
          for (final rule in presets) ruleItem(rule),
        ],
        if (custom.isNotEmpty) ...[
          const PopupMenuDivider(),
          _menuHeader(tr('transmission.limit.customGroup')),
          for (final rule in custom) ruleItem(rule),
        ],
        const PopupMenuDivider(),
        PopupMenuItem<String>(
          value: 'manage',
          height: 44,
          child: Row(
            children: [
              const Icon(Icons.settings_outlined, size: 16),
              const SizedBox(width: NasTokens.spaceSm),
              Text(tr('transmission.limit.manage')),
            ],
          ),
        ),
      ],
      child: Container(
        padding: const EdgeInsets.symmetric(
          horizontal: NasTokens.spaceSm,
          vertical: 6,
        ),
        decoration: BoxDecoration(
          color: _limited
              ? scheme.primary.withValues(alpha: 0.12)
              : scheme.surfaceContainerHighest,
          borderRadius: BorderRadius.circular(NasTokens.radiusSm),
          border: Border.all(
            color: _limited
                ? scheme.primary.withValues(alpha: 0.4)
                : scheme.outlineVariant,
          ),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(
              _limited ? Icons.speed : Icons.bolt,
              size: 14,
              color: _limited ? scheme.primary : context.nasTextSecondary,
            ),
            const SizedBox(width: 4),
            Text(
              _limitLabel,
              style: TextStyle(
                fontSize: NasTokens.fontMicro,
                color: _limited ? scheme.primary : context.nasTextSecondary,
                fontWeight: _limited ? FontWeight.w600 : FontWeight.w400,
              ),
            ),
            Icon(
              Icons.arrow_drop_down,
              size: 18,
              color: _limited ? scheme.primary : context.nasTextSecondary,
            ),
          ],
        ),
      ),
    );
  }

  PopupMenuItem<String> _menuHeader(String text) {
    return PopupMenuItem<String>(
      enabled: false,
      height: 28,
      child: Text(
        text,
        style: TextStyle(
          fontSize: 10,
          color: context.nasTextSecondary,
          letterSpacing: 0.3,
        ),
      ),
    );
  }

  // ------------------------------------------------------------------ 页面

  @override
  Widget build(BuildContext context) {
    // 「下载」一级菜单下有两个二级页：下载本体 / RSS（RSS 是从发现挪过来的）
    return AppNavShell(
      appId: 'transmission',
      defaultKey: 'download',
      content: (key) => _content(key),
    );
  }

  /// 二级菜单分发（`tool/check/app-nav-check.js` 按这个方法名做对账）
  Widget _content(String key) {
    switch (key) {
      case 'rss':
        return const RssPage();
      case 'settings':
        return const TransmissionSettingsPage();
      // nav-default: download
      default:
        return _downloadView();
    }
  }

  Widget _downloadView() {
    return NasSelectionOverlay(
      bar: _sel.active ? _batchBar() : null,
      child: Column(
        children: [
          _statusBar(),
          if (_stale && _items.isNotEmpty) _staleHint(),
          _portHint(),
          _toolbar(),
          const Divider(height: 1),
          Expanded(child: _list()),
        ],
      ),
    );
  }

  /// 轮询失败但还在沿用上次数据时的一行小提示（不占地方、不盖列表）
  Widget _staleHint() {
    final scheme = Theme.of(context).colorScheme;
    final at = _lastOkAt ?? DateTime.now();
    final clock = '${at.hour.toString().padLeft(2, '0')}:'
        '${at.minute.toString().padLeft(2, '0')}:'
        '${at.second.toString().padLeft(2, '0')}';
    return Padding(
      padding: const EdgeInsets.fromLTRB(
        NasTokens.spaceMd,
        0,
        NasTokens.spaceMd,
        NasTokens.spaceXs,
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Icon(Icons.cloud_off_outlined, size: 14, color: scheme.tertiary),
          const SizedBox(width: 6),
          Expanded(
            child: Text(
              tr('transmission.staleData', {'time': clock}),
              style: TextStyle(
                fontSize: NasTokens.fontMicro,
                color: context.nasTextSecondary,
              ),
            ),
          ),
        ],
      ),
    );
  }

  /// 端口没开放时的提示：外网 peer 连不进本机，做种几乎不会有上传。
  ///
  /// 只在「探测过、确实没开」的时候出现 —— 探测本身在服务端后台跑，
  /// 拿不到结论（首次加载、下载器没起）时不占位置。
  Widget _portHint() {
    if (!_portKnown || _portOpen || _peerPort <= 0) return const SizedBox.shrink();
    final scheme = Theme.of(context).colorScheme;
    return Padding(
      padding: const EdgeInsets.fromLTRB(
        NasTokens.spaceMd,
        0,
        NasTokens.spaceMd,
        NasTokens.spaceXs,
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Icon(Icons.wifi_tethering_off, size: 14, color: scheme.tertiary),
          const SizedBox(width: 6),
          Expanded(
            child: Text(
              tr('transmission.portClosed', {'port': '$_peerPort'}),
              style: TextStyle(
                fontSize: NasTokens.fontMicro,
                color: context.nasTextSecondary,
              ),
            ),
          ),
        ],
      ),
    );
  }

  /// 顶部状态条：下载器来源 + 全局速度 + 限速
  Widget _statusBar() {
    final scheme = Theme.of(context).colorScheme;
    final wide = MediaQuery.sizeOf(context).width >= 720;
    final speed = Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        Text(
          tr('transmission.globalSpeed'),
          style: TextStyle(
            fontSize: NasTokens.fontMicro,
            color: context.nasTextSecondary,
          ),
        ),
        const SizedBox(width: 6),
        Text(
          '↓ ${_speed(_downRate)}',
          style: TextStyle(fontSize: NasTokens.fontMicro, color: scheme.primary),
        ),
        const SizedBox(width: 8),
        Text(
          '↑ ${_speed(_upRate)}',
          style: TextStyle(fontSize: NasTokens.fontMicro, color: scheme.tertiary),
        ),
        // 累计上传量：分享率就靠它，做种有没有产出看这一个数就够了
        if (_upTotal > 0) ...[
          const SizedBox(width: 10),
          Text(
            tr('transmission.totalUp', {'size': _size(_upTotal)}),
            style: TextStyle(fontSize: NasTokens.fontMicro, color: context.nasTextSecondary),
          ),
        ],
      ],
    );
    final source = Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        Icon(
          _ready ? Icons.check_circle : Icons.error_outline,
          size: 14,
          color: _ready ? scheme.primary : scheme.error,
        ),
        const SizedBox(width: 6),
        Text(
          _source.isNotEmpty ? _source : tr('transmission.title'),
          style: TextStyle(
            fontSize: NasTokens.fontCaption,
            color: context.nasTextSecondary,
          ),
        ),
      ],
    );
    return Padding(
      padding: const EdgeInsets.fromLTRB(
        NasTokens.spaceMd,
        NasTokens.spaceXs,
        NasTokens.spaceMd,
        0,
      ),
      child: wide
          ? Row(
              children: [
                Expanded(child: source),
                speed,
                const SizedBox(width: NasTokens.spaceSm),
                _limitMenu(),
                IconButton(
                  icon: const Icon(Icons.open_in_new, size: 18),
                  tooltip: tr('transmission.fullUi'),
                  visualDensity: VisualDensity.compact,
                  onPressed: _openWebUi,
                ),
                IconButton(
                  icon: const Icon(Icons.refresh, size: 18),
                  tooltip: tr('common.refresh'),
                  visualDensity: VisualDensity.compact,
                  onPressed: () => _load(),
                ),
              ],
            )
          : Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    Expanded(child: source),
                    _limitMenu(),
                    IconButton(
                      icon: const Icon(Icons.refresh, size: 18),
                      tooltip: tr('common.refresh'),
                      visualDensity: VisualDensity.compact,
                      onPressed: () => _load(),
                    ),
                  ],
                ),
                const SizedBox(height: 4),
                // 窄屏时「速度 + 总上传」可能超出屏宽：缩到合适大小，别撑出横向滚动
                FittedBox(
                  fit: BoxFit.scaleDown,
                  alignment: Alignment.centerLeft,
                  child: speed,
                ),
              ],
            ),
    );
  }

  /// 工具栏：状态筛选 + 搜索 + 多选 / 紧凑 / 显示项
  Widget _toolbar() {
    final wide = MediaQuery.sizeOf(context).width >= 900;
    final tabs = NasPillTabs(
      labels: [
        tr('transmission.filter.all'),
        for (final s in _filterStages) tr(s.labelKey),
      ],
      counts: [
        _countOf(null),
        for (final s in _filterStages) _countOf(s),
      ],
      selectedIndex: _filter == null ? 0 : _filterStages.indexOf(_filter!) + 1,
      onSelect: (i) => setState(
        () => _filter = i == 0 ? null : _filterStages[i - 1],
      ),
      padding: EdgeInsets.zero,
    );
    final search = SizedBox(
      width: wide ? 200 : 150,
      child: NasSearchField(
        controller: _searchCtrl,
        hintText: tr('transmission.searchHint'),
      ),
    );
    final controls = Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        NasSelectionToggleButton(
          active: _sel.active,
          onPressed: () => setState(() {
            if (_sel.active) {
              _sel.exit();
            } else {
              _sel.enter();
            }
          }),
        ),
        IconButton(
          tooltip: tr('transmission.compact'),
          visualDensity: VisualDensity.compact,
          iconSize: 19,
          onPressed: () {
            setState(() => _compact = !_compact);
            unawaited(_savePrefs());
          },
          style: _compact
              ? IconButton.styleFrom(
                  backgroundColor:
                      Theme.of(context).colorScheme.primary.withValues(alpha: 0.14),
                )
              : null,
          icon: Icon(
            _compact ? Icons.view_headline : Icons.view_agenda_outlined,
            color: _compact ? Theme.of(context).colorScheme.primary : null,
          ),
        ),
        PopupMenuButton<String>(
          tooltip: tr('transmission.sort'),
          icon: const Icon(Icons.sort, size: 19),
          onSelected: (key) {
            setState(() {
              for (final v in _SortBy.values) {
                if (v.name == key) _sort = v;
              }
            });
            // 排序也记住：下次打开还是自己习惯的顺序
            unawaited(_savePrefs());
          },
          itemBuilder: (ctx) => [
            for (final v in _SortBy.values)
              CheckedPopupMenuItem<String>(
                value: v.name,
                checked: _sort == v,
                child: Text(tr(v.labelKey)),
              ),
          ],
        ),
        PopupMenuButton<String>(
          tooltip: tr('transmission.columns'),
          icon: const Icon(Icons.view_column_outlined, size: 19),
          onSelected: (key) {
            setState(() {
              switch (key) {
                case 'ratio':
                  _showRatio = !_showRatio;
                case 'peers':
                  _showPeers = !_showPeers;
                case 'size':
                  _showSize = !_showSize;
              }
            });
            unawaited(_savePrefs());
          },
          itemBuilder: (ctx) => [
            CheckedPopupMenuItem<String>(
              value: 'ratio',
              checked: _showRatio,
              child: Text(tr('transmission.column.ratio')),
            ),
            CheckedPopupMenuItem<String>(
              value: 'peers',
              checked: _showPeers,
              child: Text(tr('transmission.column.peers')),
            ),
            CheckedPopupMenuItem<String>(
              value: 'size',
              checked: _showSize,
              child: Text(tr('transmission.column.size')),
            ),
          ],
        ),
      ],
    );

    return Padding(
      padding: const EdgeInsets.fromLTRB(
        NasTokens.spaceMd,
        NasTokens.spaceXs,
        NasTokens.spaceSm,
        NasTokens.spaceXs,
      ),
      child: wide
          ? Row(
              children: [
                Expanded(child: tabs),
                const SizedBox(width: NasTokens.spaceSm),
                search,
                const SizedBox(width: NasTokens.spaceXs),
                controls,
              ],
            )
          : Column(
              children: [
                tabs,
                const SizedBox(height: NasTokens.spaceXs),
                Row(
                  children: [
                    search,
                    const Spacer(),
                    controls,
                  ],
                ),
              ],
            ),
    );
  }

  Widget _batchBar() {
    final visible = _visible.map(_hashOf).where((h) => h.isNotEmpty).toList();
    return NasSelectionFloatingBar(
      title: '${tr('transmission.selectedCount')} ${_sel.count}',
      allSelected: visible.isNotEmpty && visible.every(_sel.contains),
      onToggleAll: () => setState(() => _sel.toggleAll(visible)),
      onClose: () => setState(_sel.exit),
      actions: [
        NasSelectionAction(
          label: tr('transmission.batchStart'),
          icon: Icons.play_arrow,
          enabled: _sel.isNotEmpty,
          onPressed: () => _runAction(_sel.ids.toList(), 'resume'),
        ),
        NasSelectionAction(
          label: tr('transmission.batchPause'),
          icon: Icons.pause,
          enabled: _sel.isNotEmpty,
          onPressed: () => _runAction(_sel.ids.toList(), 'pause'),
        ),
        NasSelectionAction(
          label: tr('transmission.batchVerify'),
          icon: Icons.fact_check_outlined,
          enabled: _sel.isNotEmpty,
          onPressed: () => _runAction(_sel.ids.toList(), 'verify'),
        ),
        NasSelectionAction(
          label: tr('transmission.batchRemove'),
          icon: Icons.delete_outline,
          enabled: _sel.isNotEmpty,
          danger: true,
          onPressed: () => _confirmRemove(_sel.ids.toList()),
        ),
      ],
    );
  }

  Widget _list() {
    if (_loading && _items.isEmpty) return const NasLoading();
    if (_error.isNotEmpty && _items.isEmpty) {
      return NasErrorState(message: _error, onRetry: _load);
    }
    if (_items.isEmpty) {
      return ListView(
        children: [
          const SizedBox(height: NasTokens.spaceXl),
          NasEmptyState(
            title: _ready ? tr('transmission.empty') : tr('transmission.noDaemon'),
            message: _ready
                ? tr('transmission.emptyHint')
                : (_hint.isEmpty ? tr('transmission.emptyHint') : _hint),
            icon: _ready ? Icons.download_outlined : Icons.error_outline,
          ),
        ],
      );
    }
    final rows = _visible;
    if (rows.isEmpty) {
      return ListView(
        children: [
          const SizedBox(height: NasTokens.spaceXl),
          NasEmptyState(
            title: tr('transmission.emptyFilter'),
            icon: Icons.filter_alt_off_outlined,
          ),
        ],
      );
    }
    final wide = MediaQuery.sizeOf(context).width >= 720;
    return RefreshIndicator(
      onRefresh: () => _load(),
      child: ListView.builder(
        padding: const EdgeInsets.only(bottom: NasTokens.spaceXl),
        itemCount: rows.length,
        itemBuilder: (context, i) => _row(rows[i], wide: wide),
      ),
    );
  }

  // ------------------------------------------------------------------ 行

  Widget _row(Map<String, dynamic> t, {required bool wide}) {
    final hash = _hashOf(t);
    final state = _stateOf(t);
    final percent = _percentOf(t);
    final size = (t['sizeBytes'] as num?)?.toInt() ?? 0;
    final done = (t['downloadedBytes'] as num?)?.toInt() ?? 0;
    final upTotal = (t['uploadedBytes'] as num?)?.toInt() ?? 0;
    final rateDown = (t['rateDownload'] as num?)?.toInt() ?? 0;
    final rateUp = (t['rateUpload'] as num?)?.toInt() ?? 0;
    final ratio = (t['uploadRatio'] as num?)?.toDouble() ?? 0;
    final rawError = (t['error'] ?? '').toString();
    final peer = _peers[hash];
    final peerText = _peerText(peer);
    final selected = _sel.contains(hash);
    final scheme = Theme.of(context).colorScheme;
    final accent = _stateColor(state, scheme);

    // 每个任务的固定字段顺序（用户 2026-12-05 指定）：
    //   下载中：状态 · 下载速度 · 进度% · 已下载/总量 · 上传速度 · 上传总量 · 分享率 · 连接数
    //   做种中：状态 · 大小 · 上传速度 · 上传总量 · 分享率 · 连接数
    final parts = <String>[];
    final pct = '${(percent * 100).toStringAsFixed(1)}%';
    final downloadedOf = '${_size(done)} / ${_size(size)}';
    void addTraffic() {
      parts.add('↑ ${_speed(rateUp)}');
      parts.add(tr('transmission.totalUp', {'size': _size(upTotal)}));
      if (_showRatio) {
        parts.add('${tr('transmission.ratio')} ${ratio.toStringAsFixed(2)}');
      }
      // 连接数放最后；peers 路由没回来时这一项自然缺席
      if (_showPeers && peerText.isNotEmpty) parts.add(peerText);
    }

    switch (state) {
      case _TaskState.error:
        parts.add(_errorText(rawError));
        addTraffic();
      case _TaskState.downloading:
        parts.add(tr('transmission.state.downloading'));
        parts.add('↓ ${_speed(rateDown)}');
        parts.add(pct);
        parts.add(downloadedOf);
        addTraffic();
      case _TaskState.seeding:
        parts.add(tr('transmission.state.seeding'));
        if (_showSize) {
          parts.add(tr('transmission.size', {'size': _size(size)}));
        }
        addTraffic();
      case _TaskState.completed:
        parts.add(tr('transmission.completed'));
        if (_showSize) {
          parts.add(tr('transmission.size', {'size': _size(size)}));
        }
        addTraffic();
      case _TaskState.verifying:
        parts.add('${tr('transmission.state.verifying')} $pct');
        parts.add(downloadedOf);
        addTraffic();
      case _TaskState.queued:
        parts.add('${tr('transmission.state.queued')} $pct');
        parts.add(downloadedOf);
        addTraffic();
      case _TaskState.paused:
        parts.add(tr('transmission.state.paused'));
        parts.add(pct);
        parts.add(downloadedOf);
        addTraffic();
    }
    // tracker 警告：状态仍是下载/做种，但把原因带出来，别让人猜
    if (state != _TaskState.error && rawError.isNotEmpty) {
      parts.add(_errorText(rawError));
    }

    final actions = <Widget>[
      if (wide)
        IconButton(
          visualDensity: VisualDensity.compact,
          tooltip: tr('transmission.menu.openDir'),
          icon: const Icon(Icons.folder_open_outlined, size: 18),
          onPressed: () => _openDir((t['downloadDir'] ?? '').toString()),
        ),
      IconButton(
        visualDensity: VisualDensity.compact,
        tooltip: state == _TaskState.paused || state == _TaskState.completed
            ? tr('transmission.batchStart')
            : tr('transmission.batchPause'),
        icon: Icon(
          state == _TaskState.paused || state == _TaskState.completed
              ? Icons.play_arrow
              : Icons.pause,
          size: 20,
        ),
        onPressed: () => _runAction(
          [hash],
          state == _TaskState.paused || state == _TaskState.completed
              ? 'resume'
              : 'pause',
        ),
      ),
      IconButton(
        visualDensity: VisualDensity.compact,
        tooltip: tr('transmission.batchRemove'),
        icon: const Icon(Icons.delete_outline, size: 19),
        onPressed: () => _confirmRemove([hash]),
      ),
      IconButton(
        visualDensity: VisualDensity.compact,
        tooltip: tr('common.more'),
        icon: const Icon(Icons.more_horiz, size: 19),
        onPressed: () => showNasActionSheet(context, _menuEntries(t)),
      ),
    ];

    final body = Padding(
      padding: EdgeInsets.fromLTRB(
        NasTokens.spaceSm,
        _compact ? 2 : 6,
        NasTokens.spaceXs,
        _compact ? 2 : 6,
      ),
      child: Row(
        children: [
          if (_sel.active)
            SizedBox(
              width: 30,
              child: Checkbox(
                value: selected,
                visualDensity: VisualDensity.compact,
                materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
                onChanged: (_) => _sel.toggle(hash),
              ),
            ),
          // 状态标识：图标 + 颜色，扫一眼就能分辨
          Tooltip(
            message: tr(state.labelKey),
            child: Container(
              width: 24,
              height: 24,
              decoration: BoxDecoration(
                color: accent.withValues(alpha: 0.14),
                borderRadius: BorderRadius.circular(6),
              ),
              child: Icon(state.icon, size: 15, color: accent),
            ),
          ),
          const SizedBox(width: NasTokens.spaceSm),
          if (!_compact) ...[
            _thumb(t, state),
            const SizedBox(width: NasTokens.spaceSm),
          ],
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: [
                Row(
                  children: [
                    Expanded(
                      child: Tooltip(
                        message: _titleOf(t),
                        waitDuration: const Duration(milliseconds: 500),
                        child: Text(
                          _titleOf(t),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: const TextStyle(
                            fontSize: NasTokens.fontCaption,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 1),
                // 字段多（状态/速度/进度/总量/分享率/连接数），窄屏允许折成两行，
                // 别让后面的分享率、连接数被省略号吃掉
                Text(
                  parts.where((e) => e.isNotEmpty).join(' · '),
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: NasTokens.fontMicro,
                    color: state == _TaskState.error
                        ? scheme.error
                        : context.nasTextSecondary,
                  ),
                ),
                if (state == _TaskState.downloading ||
                    state == _TaskState.verifying ||
                    (percent > 0 && percent < 0.999))
                  Padding(
                    padding: const EdgeInsets.only(top: 4, right: 8),
                    child: ClipRRect(
                      borderRadius: BorderRadius.circular(2),
                      child: LinearProgressIndicator(
                        value: percent,
                        minHeight: _compact ? 2 : 3,
                        color: accent,
                        backgroundColor: accent.withValues(alpha: 0.12),
                      ),
                    ),
                  ),
              ],
            ),
          ),
          ...actions,
        ],
      ),
    );

    return NasContextMenuRegion(
      entries: _menuEntries(t),
      longPressSheet: true,
      child: Material(
        color: selected
            ? scheme.primary.withValues(alpha: 0.08)
            : Colors.transparent,
        child: InkWell(
          onTap: () {
            if (_sel.active) {
              _sel.toggle(hash);
            } else {
              unawaited(_showDetail(t));
            }
          },
          child: body,
        ),
      ),
    );
  }

  /// 右键 / 「更多」/ 长按共用同一批动作
  List<NasMenuEntry> _menuEntries(Map<String, dynamic> t) {
    final hash = _hashOf(t);
    final state = _stateOf(t);
    final dir = (t['downloadDir'] ?? '').toString();
    final pausedOrDone =
        state == _TaskState.paused || state == _TaskState.completed;
    return <NasMenuEntry>[
      NasMenuEntry(
        label: pausedOrDone
            ? tr('transmission.batchStart')
            : tr('transmission.batchPause'),
        icon: pausedOrDone ? Icons.play_arrow : Icons.pause,
        onSelected: () => _runAction([hash], pausedOrDone ? 'resume' : 'pause'),
      ),
      NasMenuEntry(
        label: tr('transmission.batchVerify'),
        icon: Icons.fact_check_outlined,
        onSelected: () => _runAction([hash], 'verify'),
      ),
      const NasMenuEntry.divider(),
      NasMenuEntry(
        label: tr('transmission.menu.openDir'),
        icon: Icons.folder_open_outlined,
        onSelected: dir.isEmpty ? null : () => _openDir(dir),
      ),
      NasMenuEntry(
        label: tr('transmission.menu.copyPath'),
        icon: Icons.content_copy,
        onSelected: dir.isEmpty ? null : () => _copy(dir, tr('transmission.menu.copyPath')),
      ),
      NasMenuEntry(
        label: tr('transmission.menu.copyMagnet'),
        icon: Icons.link,
        onSelected: () => _copy(_magnetOf(t), tr('transmission.menu.copyMagnet')),
      ),
      const NasMenuEntry.divider(),
      NasMenuEntry(
        label: tr('transmission.menu.detail'),
        icon: Icons.info_outline,
        onSelected: () => unawaited(_showDetail(t)),
      ),
      NasMenuEntry(
        label: tr('transmission.batchRemove'),
        icon: Icons.delete_outline,
        danger: true,
        onSelected: () => _confirmRemove([hash]),
      ),
    ];
  }

  Future<void> _showDetail(Map<String, dynamic> t) async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (_) => _TaskDetailDialog(
        task: t,
        state: _stateOf(t),
        peers: _peers[_hashOf(t)],
        title: _titleOf(t),
      ),
    );
    if (ok == true && mounted) _openDir((t['downloadDir'] ?? '').toString());
  }

  // ------------------------------------------------------------------ 展示辅助

  Color _stateColor(_TaskState state, ColorScheme scheme) {
    switch (state) {
      case _TaskState.downloading:
        return scheme.primary;
      case _TaskState.verifying:
        return scheme.tertiary;
      case _TaskState.queued:
        return scheme.outline;
      case _TaskState.seeding:
        return context.nasSuccess;
      case _TaskState.completed:
        return context.nasSuccess;
      case _TaskState.paused:
        return scheme.onSurfaceVariant;
      case _TaskState.error:
        return scheme.error;
    }
  }

  String _peerText(Map<String, dynamic>? p) {
    if (p == null) return '';
    final connected = (p['connected'] as num?)?.toInt() ?? 0;
    final known =
        ((p['seeders'] as num?)?.toInt() ?? 0) + ((p['leechers'] as num?)?.toInt() ?? 0);
    return known > 0
        ? tr('transmission.peers', {'connected': '$connected', 'known': '$known'})
        : tr('transmission.peersOnly', {'connected': '$connected'});
  }

  String _errorText(String raw) {
    final s = raw.trim();
    if (s.isEmpty) return s;
    if (s.contains('already are downloading the same torrent') ||
        s.contains('You already are downloading')) {
      return tr('transmission.errDuplicate');
    }
    return s;
  }

  String _titleOf(Map<String, dynamic> t) {
    final title = (t['title'] ?? '').toString().trim();
    if (title.isNotEmpty) return title;
    return (t['name'] ?? '').toString();
  }

  Widget _thumb(Map<String, dynamic> t, _TaskState state) {
    final poster = (t['posterPath'] ?? '').toString().trim();
    final w = _compact ? 28.0 : 36.0;
    final h = _compact ? 40.0 : 50.0;
    if (poster.isEmpty) {
      return SizedBox(
        width: w,
        height: h,
        child: Icon(
          Icons.movie_outlined,
          size: 18,
          color: context.nasTextSecondary,
        ),
      );
    }
    final base = ApiSession.instance.baseUrl.replaceAll(RegExp(r'/+$'), '');
    final url =
        '$base/api/v1/discover/image?path=${Uri.encodeComponent(poster)}&size=w185';
    return ClipRRect(
      borderRadius: BorderRadius.circular(NasTokens.radiusSm),
      child: SizedBox(
        width: w,
        height: h,
        child: NasCoverImage(url: url, cacheWidth: 120, icon: Icons.movie_outlined),
      ),
    );
  }

  static String _mb(int kb) {
    if (kb <= 0) return '∞';
    final v = kb / 1024;
    return '${v.toStringAsFixed(v >= 10 ? 0 : 1)} MB/s';
  }

  static String _size(int bytes) {
    if (bytes <= 0) return '-';
    const units = ['B', 'KB', 'MB', 'GB', 'TB'];
    var v = bytes.toDouble();
    var i = 0;
    while (v >= 1024 && i < units.length - 1) {
      v /= 1024;
      i++;
    }
    return '${v.toStringAsFixed(v >= 100 ? 0 : 1)} ${units[i]}';
  }

  static String _speed(int bytesPerSec) {
    if (bytesPerSec <= 0) return '0 B/s';
    return '${_size(bytesPerSec)}/s';
  }

  static bool _isLoopback(String url) {
    final host = Uri.tryParse(url)?.host ?? '';
    return host == '127.0.0.1' || host == 'localhost' || host == '::1' || host.isEmpty;
  }

  String _webUiUrl() {
    final origin = pageOrigin();
    var base = ApiSession.instance.baseUrl.trim();
    if (base.isEmpty && origin.isNotEmpty) base = origin;
    if (_isLoopback(base) && origin.isNotEmpty && !_isLoopback(origin)) {
      base = origin;
    }
    final path = _webPath.isEmpty ? '/transmission/web/' : _webPath;
    final q = _webTicket.isEmpty ? '' : '?t=${Uri.encodeComponent(_webTicket)}';
    return '${base.replaceAll(RegExp(r'/+$'), '')}$path$q';
  }

  Future<void> _openWebUi() async {
    if (!_webReady) {
      NasSnack.show(context, tr('transmission.webUiMissing'));
      return;
    }
    final ok = await launchUrl(
      Uri.parse(_webUiUrl()),
      mode: LaunchMode.externalApplication,
    );
    if (!ok && mounted) {
      NasSnack.show(context, tr('transmission.openFailed'));
    }
  }
}

/// 一条限速规则；MB/s 是界面单位，换算成 KB/s 交给 RPC
class _LimitRule {
  const _LimitRule({
    required this.id,
    required this.name,
    required this.downMB,
    required this.upMB,
    required this.preset,
  });

  final String id;
  final String name;
  final double downMB;
  final double upMB;
  final bool preset;

  int get downKB => (downMB * 1024).round();
  int get upKB => (upMB * 1024).round();

  factory _LimitRule.fromJson(Map<String, dynamic> json) => _LimitRule(
        id: '${json['id'] ?? ''}',
        name: '${json['name'] ?? ''}',
        downMB: (json['downMB'] as num?)?.toDouble() ?? 0,
        upMB: (json['upMB'] as num?)?.toDouble() ?? 0,
        preset: json['preset'] == true,
      );

  Map<String, dynamic> toJson() => <String, dynamic>{
        'id': id,
        'name': name,
        'downMB': downMB,
        'upMB': upMB,
        'preset': preset,
      };

  _LimitRule copyWith({String? name, double? downMB, double? upMB, bool? preset}) =>
      _LimitRule(
        id: id,
        name: name ?? this.name,
        downMB: downMB ?? this.downMB,
        upMB: upMB ?? this.upMB,
        preset: preset ?? this.preset,
      );

  /// 预设规则没有名字，按 id 取文案；改过之后就是用户自己的名字
  String get label {
    if (preset && name.isEmpty) {
      switch (id) {
        case 'light':
          return tr('transmission.limit.presetLight');
        case 'seed':
          return tr('transmission.limit.presetSeed');
        case 'reserve':
          return tr('transmission.limit.presetReserve');
      }
    }
    return name.isEmpty ? id : name;
  }

  String get detail {
    final down = downMB > 0
        ? tr('transmission.limit.down', {'value': '${_num(downMB)} MB/s'})
        : tr('transmission.limit.down', {
            'value': tr('transmission.limit.unlimited'),
          });
    final up = upMB > 0
        ? tr('transmission.limit.up', {'value': '${_num(upMB)} MB/s'})
        : tr('transmission.limit.up', {
            'value': tr('transmission.limit.unlimited'),
          });
    return '$down · $up';
  }

  static String _num(double v) =>
      v == v.roundToDouble() ? v.toStringAsFixed(0) : v.toStringAsFixed(1);
}

/// 管理限速规则：列表 + 新增/编辑/删除，保存时整表提交
class _LimitRulesDialog extends StatefulWidget {
  const _LimitRulesDialog({required this.initial});

  final List<_LimitRule> initial;

  @override
  State<_LimitRulesDialog> createState() => _LimitRulesDialogState();
}

class _LimitRulesDialogState extends State<_LimitRulesDialog> {
  late final List<_LimitRule> _rules = <_LimitRule>[...widget.initial];
  bool _saving = false;
  String? _error;

  Future<void> _edit({_LimitRule? rule}) async {
    final next = await showDialog<_LimitRule>(
      context: context,
      builder: (_) => _RuleFormDialog(editing: rule),
    );
    if (next == null || !mounted) return;
    setState(() {
      final index = _rules.indexWhere((r) => r.id == next.id);
      if (index >= 0) {
        _rules[index] = next;
      } else {
        if (_rules.length >= 20) {
          _error = tr('transmission.limit.maxRules');
          return;
        }
        _rules.add(next);
      }
      _error = null;
    });
  }

  void _remove(_LimitRule rule) {
    setState(() {
      _rules.removeWhere((r) => r.id == rule.id);
      _error = null;
    });
  }

  Future<void> _save() async {
    setState(() {
      _saving = true;
      _error = null;
    });
    try {
      final res = await ApiSession.instance.client.ptLimitRulesSet(
        body: {'items': [for (final r in _rules) r.toJson()]},
      );
      final saved = (res['items'] as List? ?? const [])
          .whereType<Map>()
          .map((e) => _LimitRule.fromJson(Map<String, dynamic>.from(e)))
          .toList();
      if (!mounted) return;
      Navigator.pop(context, saved);
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _saving = false;
        _error = '$e';
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return AlertDialog(
      title: Text(tr('transmission.limit.manageTitle')),
      content: SizedBox(
        width: 520,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Flexible(
              child: ListView(
                shrinkWrap: true,
                children: [
                  // 全速是「不启用限速」的状态，不是一条可编辑的规则
                  ListTile(
                    dense: true,
                    contentPadding: EdgeInsets.zero,
                    leading: const Icon(Icons.bolt, size: 20),
                    title: Text(tr('transmission.limit.off')),
                    subtitle: Text(
                      tr('transmission.limit.presetFreeHint'),
                      style: TextStyle(fontSize: NasTokens.fontMicro,
                          color: context.nasTextSecondary),
                    ),
                  ),
                  const Divider(height: 1),
                  for (final rule in _rules)
                    ListTile(
                      dense: true,
                      contentPadding: EdgeInsets.zero,
                      title: Row(
                        children: [
                          Expanded(child: Text(rule.label)),
                          if (rule.preset)
                            Container(
                              margin: const EdgeInsets.only(left: 6),
                              padding: const EdgeInsets.symmetric(
                                  horizontal: 5, vertical: 1),
                              decoration: BoxDecoration(
                                color: scheme.surfaceContainerHighest,
                                borderRadius: BorderRadius.circular(3),
                              ),
                              child: Text(
                                tr('transmission.limit.presetTag'),
                                style: TextStyle(
                                  fontSize: 9,
                                  color: context.nasTextSecondary,
                                ),
                              ),
                            ),
                        ],
                      ),
                      subtitle: Text(
                        rule.detail,
                        style: TextStyle(
                          fontSize: NasTokens.fontMicro,
                          color: context.nasTextSecondary,
                        ),
                      ),
                      trailing: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          IconButton(
                            tooltip: tr('transmission.limit.edit'),
                            visualDensity: VisualDensity.compact,
                            iconSize: 18,
                            onPressed: () => _edit(rule: rule),
                            icon: const Icon(Icons.edit_outlined),
                          ),
                          IconButton(
                            tooltip: tr('common.delete'),
                            visualDensity: VisualDensity.compact,
                            iconSize: 18,
                            onPressed: () => _remove(rule),
                            icon: const Icon(Icons.delete_outline),
                          ),
                        ],
                      ),
                    ),
                  if (_rules.isEmpty)
                    Padding(
                      padding: const EdgeInsets.symmetric(vertical: 12),
                      child: Text(
                        tr('transmission.limit.empty'),
                        textAlign: TextAlign.center,
                        style: TextStyle(
                          fontSize: NasTokens.fontCaption,
                          color: context.nasTextSecondary,
                        ),
                      ),
                    ),
                ],
              ),
            ),
            const SizedBox(height: NasTokens.spaceSm),
            OutlinedButton.icon(
              onPressed: () => _edit(),
              icon: const Icon(Icons.add, size: 18),
              label: Text(tr('transmission.limit.add')),
            ),
            if (_error != null)
              Padding(
                padding: const EdgeInsets.only(top: NasTokens.spaceXs),
                child: Text(
                  _error!,
                  style: TextStyle(
                    fontSize: NasTokens.fontMicro,
                    color: scheme.error,
                  ),
                ),
              ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: _saving ? null : () => Navigator.pop(context),
          child: Text(tr('common.cancel')),
        ),
        FilledButton(
          onPressed: _saving ? null : _save,
          child: Text(tr('common.save')),
        ),
      ],
    );
  }
}

/// 新增 / 编辑一条规则
class _RuleFormDialog extends StatefulWidget {
  const _RuleFormDialog({this.editing});

  final _LimitRule? editing;

  @override
  State<_RuleFormDialog> createState() => _RuleFormDialogState();
}

class _RuleFormDialogState extends State<_RuleFormDialog> {
  late final TextEditingController _name =
      TextEditingController(text: widget.editing?.name ?? '');
  late final TextEditingController _down = TextEditingController(
    text: (widget.editing?.downMB ?? 0) > 0
        ? _trim(widget.editing!.downMB)
        : '',
  );
  late final TextEditingController _up = TextEditingController(
    text: (widget.editing?.upMB ?? 0) > 0
        ? _trim(widget.editing!.upMB)
        : '',
  );
  String? _error;

  static String _trim(double v) =>
      v == v.roundToDouble() ? v.toStringAsFixed(0) : v.toStringAsFixed(1);

  @override
  void dispose() {
    _name.dispose();
    _down.dispose();
    _up.dispose();
    super.dispose();
  }

  void _submit() {
    final name = _name.text.trim();
    final down = double.tryParse(_down.text.trim()) ?? 0;
    final up = double.tryParse(_up.text.trim()) ?? 0;
    if (name.isEmpty) {
      setState(() => _error = tr('transmission.limit.nameRequired'));
      return;
    }
    if (down <= 0 && up <= 0) {
      setState(() => _error = tr('transmission.limit.needOne'));
      return;
    }
    if (down > 100000 || up > 100000) {
      setState(() => _error = tr('transmission.limit.tooLarge'));
      return;
    }
    final editing = widget.editing;
    Navigator.pop(
      context,
      _LimitRule(
        id: editing?.id ?? 'r${DateTime.now().millisecondsSinceEpoch}',
        name: name,
        downMB: down,
        upMB: up,
        // 预设被改过就变成自定义规则，不再跟随预设文案
        preset: editing?.preset == true && name.isEmpty,
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: Text(
        widget.editing == null
            ? tr('transmission.limit.add')
            : tr('transmission.limit.edit'),
      ),
      content: SizedBox(
        width: 380,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            TextField(
              controller: _name,
              maxLength: 20,
              decoration: InputDecoration(
                labelText: tr('transmission.limit.name'),
                helperText: tr('transmission.limit.nameHint'),
              ),
            ),
            const SizedBox(height: NasTokens.spaceXs),
            Row(
              children: [
                Expanded(
                  child: TextField(
                    controller: _down,
                    keyboardType: const TextInputType.numberWithOptions(decimal: true),
                    decoration: InputDecoration(
                      labelText: tr('transmission.limit.downMB'),
                      helperText: tr('transmission.limit.blankUnlimited'),
                    ),
                  ),
                ),
                const SizedBox(width: NasTokens.spaceSm),
                Expanded(
                  child: TextField(
                    controller: _up,
                    keyboardType: const TextInputType.numberWithOptions(decimal: true),
                    decoration: InputDecoration(
                      labelText: tr('transmission.limit.upMB'),
                      helperText: tr('transmission.limit.blankUnlimited'),
                    ),
                  ),
                ),
              ],
            ),
            if (_error != null)
              Padding(
                padding: const EdgeInsets.only(top: NasTokens.spaceXs),
                child: Text(
                  _error!,
                  style: TextStyle(
                    fontSize: NasTokens.fontMicro,
                    color: Theme.of(context).colorScheme.error,
                  ),
                ),
              ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: Text(tr('common.cancel')),
        ),
        FilledButton(onPressed: _submit, child: Text(tr('common.save'))),
      ],
    );
  }
}

/// 任务详情：把行里放不下的信息（hash / 路径 / 误差原因）摊开看
class _TaskDetailDialog extends StatelessWidget {
  const _TaskDetailDialog({
    required this.task,
    required this.state,
    required this.title,
    this.peers,
  });

  final Map<String, dynamic> task;
  final _TaskState state;
  final String title;
  final Map<String, dynamic>? peers;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final total = (task['sizeBytes'] as num?)?.toInt() ?? 0;
    final done = (task['downloadedBytes'] as num?)?.toInt() ?? 0;
    final upTotal = (task['uploadedBytes'] as num?)?.toInt() ?? 0;
    final ratio = (task['uploadRatio'] as num?)?.toDouble() ?? 0;
    final added = (task['addedAt'] as num?)?.toInt() ?? 0;
    final dir = (task['downloadDir'] ?? '').toString();
    final hash = (task['hash'] ?? '').toString();
    final error = (task['error'] ?? '').toString();

    Widget line(String label, String value, {bool mono = false}) => Padding(
          padding: const EdgeInsets.only(bottom: 6),
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              SizedBox(
                width: 88,
                child: Text(
                  label,
                  style: TextStyle(
                    fontSize: NasTokens.fontMicro,
                    color: context.nasTextSecondary,
                  ),
                ),
              ),
              Expanded(
                child: SelectableText(
                  value.isEmpty ? '-' : value,
                  style: TextStyle(
                    fontSize: NasTokens.fontCaption,
                    fontFamily: mono ? 'Consolas' : null,
                    fontFamilyFallback: mono ? const ['monospace'] : null,
                  ),
                ),
              ),
            ],
          ),
        );

    return AlertDialog(
      title: Text(tr('transmission.menu.detail')),
      content: SizedBox(
        width: 520,
        child: SingleChildScrollView(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(
                title,
                style: const TextStyle(
                  fontSize: NasTokens.fontSubtitle,
                  fontWeight: FontWeight.w600,
                ),
              ),
              const SizedBox(height: NasTokens.spaceSm),
              line(tr('transmission.detail.state'), tr(state.labelKey)),
              line(tr('transmission.detail.progress'),
                  '${((task['percent'] as num?)?.toDouble() ?? 0) * 100 ~/ 1}%'),
              line(tr('transmission.detail.downloaded'),
                  '${_TransmissionPageState._size(done)} / ${_TransmissionPageState._size(total)}'),
              line(tr('transmission.detail.uploaded'),
                  _TransmissionPageState._size(upTotal)),
              line(tr('transmission.detail.ratio'), ratio.toStringAsFixed(2)),
              line(
                tr('transmission.detail.speed'),
                '↓ ${_TransmissionPageState._speed((task['rateDownload'] as num?)?.toInt() ?? 0)}'
                    '  ↑ ${_TransmissionPageState._speed((task['rateUpload'] as num?)?.toInt() ?? 0)}',
              ),
              if (peers != null)
                line(
                  tr('transmission.detail.peers'),
                  '${(peers!['connected'] as num?)?.toInt() ?? 0}',
                ),
              line(tr('transmission.detail.addedAt'), _dateTime(added)),
              line(tr('transmission.detail.path'), dir, mono: true),
              line(tr('transmission.detail.hash'), hash, mono: true),
              if (error.isNotEmpty)
                Padding(
                  padding: const EdgeInsets.only(top: 4),
                  child: Text(
                    error,
                    style: TextStyle(
                      fontSize: NasTokens.fontCaption,
                      color: scheme.error,
                    ),
                  ),
                ),
            ],
          ),
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context, false),
          child: Text(tr('common.close')),
        ),
        if (dir.isNotEmpty)
          FilledButton(
            onPressed: () => Navigator.pop(context, true),
            child: Text(tr('transmission.menu.openDir')),
          ),
      ],
    );
  }

  static String _dateTime(int seconds) {
    if (seconds <= 0) return '';
    final d = DateTime.fromMillisecondsSinceEpoch(seconds * 1000);
    String two(int v) => v.toString().padLeft(2, '0');
    return '${d.year}-${two(d.month)}-${two(d.day)} ${two(d.hour)}:${two(d.minute)}';
  }
}

/// 删除种子时的不可关闭进度框：Transmission 不返回删除进度，用不确定进度条
class _RemoveProgressDialog extends StatelessWidget {
  const _RemoveProgressDialog();

  @override
  Widget build(BuildContext context) {
    return PopScope(
      canPop: false,
      child: AlertDialog(
        title: Text(tr('transmission.deleting')),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              tr('transmission.deletingHint'),
              style: TextStyle(
                fontSize: NasTokens.fontCaption,
                color: context.nasTextSecondary,
              ),
            ),
            const SizedBox(height: NasTokens.spaceMd),
            ClipRRect(
              borderRadius: BorderRadius.circular(3),
              child: const LinearProgressIndicator(minHeight: 6),
            ),
          ],
        ),
      ),
    );
  }
}
