import 'dart:async';
import 'dart:convert';

import 'package:file_selector/file_selector.dart';
import 'package:material_ui/material_ui.dart';
import 'package:url_launcher/url_launcher.dart';

import '../../shell/app_widgets.dart';

import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/app_settings.dart';
import '../../core/app_version.dart';
import '../../core/autostart.dart';
import '../../core/display_labels.dart';
import '../../core/external_link.dart';
import '../../core/i18n_setup.dart';
import '../../core/perf_diagnostics.dart';
import '../../core/session.dart';
import '../../core/settings_store.dart';
import '../accounts/account_format.dart';
import '../accounts/account_switcher_panel.dart';
import '../accounts/account_switch_confirm.dart';
import '../update/changelog_view.dart';
import '../update/update_section.dart';
import 'help_page.dart';
import 'legal_dialog.dart';
import 'style_thumb.dart';
import '../../shell/mobile_frame.dart';
import '../../shell/app_nav_shell.dart';
import '../../shell/app_shell.dart';
import '../../shell/desktop_tray.dart';

/// 设置（配置中心）：左侧二级导航分组 —— 服务器（服务器配置 + AI 服务）、
/// 账号（服务与账号 + 当前登录账号 + 退出登录）、外观（外观 + 语言）、
/// 日志（服务端日志）、其他（性能 + 索引维护）、关于（版本号 + 项目主页 + 检查更新）。
///
/// 媒体库管理已移到各模块（相册来源 / 影视库管理 / 音乐库管理 / 书房），
/// 设置页不再放「媒体库」栏目。
///
/// 权限口径（用户 2026-11-22 定）：
///   * **每个登录账号都能进设置**（改语言、看版本、退出、检查更新不需要系统权限）；
///   * 只有「服务器」与「日志」两个分组要 `system:read` —— 那才是服务端页面；
///   * 「账号 / 外观 / 其他 / 关于」四个分组人人可见。
class SettingsPage extends StatefulWidget {
  const SettingsPage({super.key});

  @override
  State<SettingsPage> createState() => _SettingsPageState();
}

class _SettingsPageState extends State<SettingsPage> {
  final _urlCtrl = TextEditingController(text: ApiSession.instance.baseUrl);
  final _portCtrl = TextEditingController();
  final _concurrencyCtrl = TextEditingController();
  final _hostnameCtrl = TextEditingController();
  final _welcomeCtrl = TextEditingController();
  final _proxyCtrl = TextEditingController();
  final _httpsPortCtrl = TextEditingController(text: '8443');

  String _activeProxy = '';
  bool _loadingServer = true;
  bool _serverForbidden = false;
  String? _serverError;
  bool _savingServer = false;
  bool _proxyEnabled = false;
  bool _httpsEnabled = false;

  // AI 服务（与播客页共用同一份配置：这里改了，播客页刷新就是新值）
  final _llmKeyCtrl = TextEditingController();
  final _llmBaseCtrl = TextEditingController();
  final _llmModelCtrl = TextEditingController();
  bool _llmEnabled = true;
  bool _llmWebSearch = false;
  String _llmProvider = 'deepseek';
  bool _llmKeyVisible = false;
  SystemTlsInfoResponse? _tls;

  SystemCacheInfoResponse? _cache;
  bool _cacheLoading = true;
  bool _clearingCache = false;
  bool _compactingDb = false;

  bool _restarting = false;

  /// 二级导航当前分组：server / account / appearance / logs / other / about
  String _tab = _initialTab();

  static const _tabs = {'server', 'account', 'appearance', 'logs', 'other', 'about'};

  /// 能不能看「服务端」相关分组（服务器配置 / 日志）。
  ///
  /// 与内核 `secured('system:read')` 同口径：管理员等同全权。其余账号只有
  /// 「账号 / 外观 / 其他 / 关于」——设置本身对所有人开放。
  static bool get _canSystem {
    final s = ApiSession.instance;
    return s.isAdmin || s.scopes.contains('system:read');
  }

  /// 能不能做服务端运维动作（清缓存 / 整理库 / 重启）。
  static bool get _canSystemWrite {
    final s = ApiSession.instance;
    return s.isAdmin || s.scopes.contains('system:write');
  }

  static String _initialTab() {
    final saved = SettingsStore.instance.getString('ui.settings.tab');
    // 账号永远是第一项：没有记录 / 没权限停在上次的服务端分组时都回落到账号
    if (saved == null || !_tabs.contains(saved)) return 'account';
    if (!_canSystem && (saved == 'server' || saved == 'logs')) return 'account';
    return saved;
  }

  SystemLogsResponse? _logs;
  bool _logsLoading = false;
  String? _logsError;
  bool _logsAuto = false;
  Timer? _logsTimer;

  /// 日志级别筛选：errorWarn（默认）/ error / warn / info（由服务端过滤）
  String _logsLevel = 'errorWarn';

  /// 分页：第 1 页是最新日志，往后翻是更旧的内容
  int _logPage = 0;
  int _logPageSize = 50;

  @override
  void initState() {
    super.initState();
    // 单列树形布局下，设置的二级标签挂在 AppShell 的 TreeSidebar 里
    SettingsNavBridge.bind(_selectTab);
    SettingsNavBridge.publish(_tab);
    // 没有系统权限的账号根本看不到服务端分组：别去请求，免得白拿一条 403
    if (_canSystem) _loadServer();
    if (_canSystem) _loadCache();
    if (_tab == 'logs') _loadLogs();
    // 旧版「设置 → AI 接入」已迁到一级菜单 AI → AI 接入：旧 tab 记录直接跳过去
    if (SettingsStore.instance.getString('ui.settings.tab') == 'mcp') {
      SettingsStore.instance.setString('ui.settings.tab', 'account');
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) return;
        AppNavBridge.select('ai', 'access');
        AppShell.openApp('ai');
      });
    }
  }

  /// sideFlyout 布局：设置自己的二级菜单浮层是否展开
  bool _flyoutOpen = false;

  @override
  void dispose() {
    SettingsNavBridge.unbind(_selectTab);
    _logsTimer?.cancel();
    _urlCtrl.dispose();
    _portCtrl.dispose();
    _concurrencyCtrl.dispose();
    _hostnameCtrl.dispose();
    _welcomeCtrl.dispose();
    _proxyCtrl.dispose();
    super.dispose();
  }

  String? _hint(Object e) {
    final text = e.toString();
    if (text.contains('403')) return tr('settings.needAdmin');
    return errorMessageOf(e);
  }

  Future<void> _loadServer() async {
    setState(() {
      _loadingServer = true;
      _serverError = null;
      _serverForbidden = false;
    });
    try {
      final res = await ApiSession.instance.client.systemSettingsGet();
      if (!mounted) return;
      final s = res.settings;
      setState(() {
        _activeProxy = res.activeProxy;
        _portCtrl.text = '${s.httpPort}';
        _concurrencyCtrl.text = '${s.apiConcurrency}';
        _hostnameCtrl.text = s.hostname;
        _welcomeCtrl.text = s.welcome;
        _proxyCtrl.text = s.proxy;
        _proxyEnabled = s.proxy.isNotEmpty;
        _httpsEnabled = s.httpsEnabled;
        _httpsPortCtrl.text = '${s.httpsPort}';
        _llmEnabled = s.llm.enabled;
        _llmProvider = switch (s.llm.provider) {
          'openai' => 'openai',
          'deepseek' => 'deepseek',
          // 老配置里可能还存着 bailian（已下线）：按自定义处理，地址 / 模型原样保留
          _ => 'custom',
        };
        _llmWebSearch = s.llm.webSearch;
        _llmKeyCtrl.text = s.llm.apiKey;
        _llmBaseCtrl.text = s.llm.baseUrl;
        _llmModelCtrl.text = s.llm.model;
        _loadingServer = false;
      });
      // 证书状态单独取（老服务端没有该接口时不阻断设置页）
      try {
        final tls = await ApiSession.instance.client.systemTlsInfo();
        if (!mounted) return;
        setState(() => _tls = tls);
      } catch (_) {
        /* 忽略 */
      }
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _serverForbidden = _hint(e) != null;
        _serverError = _hint(e) ?? e.toString();
        _loadingServer = false;
      });
    }
  }

  Future<void> _saveServer() async {
    setState(() => _savingServer = true);
    final messenger = ScaffoldMessenger.of(context);
    try {
      final res = await ApiSession.instance.client.systemSettingsSet(
        body: SystemSettingsBody(
          httpPort: int.tryParse(_portCtrl.text.trim()),
          httpsPort: int.tryParse(_httpsPortCtrl.text.trim()),
          httpsEnabled: _httpsEnabled,
          apiConcurrency: int.tryParse(_concurrencyCtrl.text.trim()),
          hostname: _hostnameCtrl.text.trim(),
          welcome: _welcomeCtrl.text.trim(),
          proxy: _proxyEnabled ? _proxyCtrl.text.trim() : '',
          llm: SystemLlmPatch(
            enabled: _llmEnabled,
            provider: _llmProvider,
            apiKey: _llmKeyCtrl.text.trim(),
            baseUrl: _llmBaseCtrl.text.trim(),
            model: _llmModelCtrl.text.trim(),
            webSearch: _llmWebSearch,
          ),
        ),
      );
      if (!mounted) return;
      setState(() {
        _activeProxy = res.activeProxy;
        _proxyCtrl.text = res.settings.proxy;
      });
      NasSnack.showOn(messenger, tr('settings.saved'));
    } catch (e) {
      NasSnack.showOn(
        messenger,
        tr('common.saveFailed', {'error': '${_hint(e) ?? e}'}),
      );
    } finally {
      if (mounted) setState(() => _savingServer = false);
    }
  }

  Future<void> _uploadTls() async {
    final certFile = await openFile(
      acceptedTypeGroups: const [
        XTypeGroup(label: 'cert', extensions: ['pem', 'crt', 'cer']),
      ],
    );
    if (certFile == null) return;
    final keyFile = await openFile(
      acceptedTypeGroups: const [
        XTypeGroup(label: 'key', extensions: ['pem', 'key']),
      ],
    );
    if (keyFile == null) return;
    if (!mounted) return;
    final messenger = ScaffoldMessenger.of(context);
    try {
      final cert = utf8.decode(await certFile.readAsBytes());
      final key = utf8.decode(await keyFile.readAsBytes());
      final info = await ApiSession.instance.client.systemTlsUpload(
        body: SystemTlsUploadBody(cert: cert, key: key),
      );
      if (!mounted) return;
      setState(() {
        _tls = info;
        _httpsPortCtrl.text = '${info.port}';
      });
      NasSnack.showOn(messenger, tr('settings.tlsUploaded'));
    } catch (e) {
      NasSnack.showOn(
        messenger,
        tr('common.saveFailed', {'error': '${_hint(e) ?? e}'}),
      );
    }
  }

  Future<void> _clearTls() async {
    if (!mounted) return;
    final messenger = ScaffoldMessenger.of(context);
    try {
      await ApiSession.instance.client.systemTlsClear();
      final info = await ApiSession.instance.client.systemTlsInfo();
      if (!mounted) return;
      setState(() => _tls = info);
    } catch (e) {
      NasSnack.showOn(messenger, '$e');
    }
  }

  Future<void> _loadCache() async {
    setState(() => _cacheLoading = true);
    try {
      final res = await ApiSession.instance.client.systemCacheInfo();
      if (!mounted) return;
      setState(() {
        _cache = res;
        _cacheLoading = false;
      });
    } catch (_) {
      if (!mounted) return;
      setState(() => _cacheLoading = false);
    }
  }

  void _selectTab(String id) {
    if (_tab == id) {
      SettingsNavBridge.publish(id);
      return;
    }
    final leavingLogs = _tab == 'logs';
    setState(() {
      _tab = id;
      _flyoutOpen = false;
    });
    SettingsNavBridge.publish(id);
    SettingsStore.instance.setString('ui.settings.tab', id);
    if (id == 'logs') {
      _loadLogs();
      if (_logsAuto) _startLogsTimer();
    } else if (leavingLogs) {
      _logsTimer?.cancel();
      _logsTimer = null;
    }
  }

  Future<void> _loadLogs({bool resetPage = false}) async {
    if (!mounted) return;
    setState(() {
      if (resetPage) _logPage = 0;
      _logsLoading = true;
      _logsError = null;
    });
    try {
      // 服务端倒读分页 + 逐行级别过滤：一次只拿本页，不再把 200 行全铺开
      final res = await ApiSession.instance.client.systemLogs(
        limit: _logPageSize,
        offset: _logPage * _logPageSize,
        level: switch (_logsLevel) {
          'error' => 'error',
          'info' => 'info',
          _ => 'warn', // errorWarn：warn + error/fatal
        },
      );
      if (!mounted) return;
      setState(() {
        _logs = res;
        _logsLoading = false;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _logsError = _hint(e) ?? '$e';
        _logsLoading = false;
      });
    }
  }

  void _goLogPage(int page) {
    final next = page < 0 ? 0 : page;
    if (next == _logPage) return;
    // 不动 timer：_startLogsTimer 里按 _logPage == 0 判断，翻回第 1 页会自动恢复追新
    setState(() => _logPage = next);
    _loadLogs();
  }

  void _startLogsTimer() {
    _logsTimer?.cancel();
    _logsTimer = Timer.periodic(const Duration(seconds: 5), (_) {
      // 只在第 1 页追最新日志；历史页冻结，避免内容在眼前跳
      if (_logPage == 0) _loadLogs();
    });
  }

  void _setLogsAuto(bool on) {
    setState(() => _logsAuto = on);
    if (on) {
      _loadLogs(resetPage: true);
      _startLogsTimer();
    } else {
      _logsTimer?.cancel();
      _logsTimer = null;
    }
  }

  Future<void> _clearCache() async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text(tr('settings.cacheClear')),
        content: Text(
          tr('settings.cacheUsage', {
            'size': formatBytes(_cache?.bytes ?? 0),
            'files': '${_cache?.files ?? 0}',
          }),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: Text(tr('common.cancel')),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, true),
            child: Text(tr('settings.cacheClear')),
          ),
        ],
      ),
    );
    if (ok != true) return;
    if (!mounted) return;
    setState(() => _clearingCache = true);
    final messenger = ScaffoldMessenger.of(context);
    try {
      final res = await ApiSession.instance.client.systemCacheClear();
      await _loadCache();
      NasSnack.showOn(
        messenger,
        tr('settings.cacheCleared', {'size': formatBytes(res.freedBytes)}),
      );
    } catch (e) {
      NasSnack.showOn(
        messenger,
        tr('common.errorWith', {'error': '${_hint(e) ?? e}'}),
      );
    } finally {
      if (mounted) setState(() => _clearingCache = false);
    }
  }

  Future<void> _compactDb() async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text(tr('settings.dbCompact')),
        content: Text(tr('settings.dbCompactHint')),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: Text(tr('common.cancel')),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, true),
            child: Text(tr('settings.dbCompact')),
          ),
        ],
      ),
    );
    if (ok != true) return;
    if (!mounted) return;
    setState(() => _compactingDb = true);
    final messenger = ScaffoldMessenger.of(context);
    try {
      final res = await ApiSession.instance.client.systemDbCompact();
      if (!mounted) return;
      NasSnack.showOn(
        messenger,
        tr('settings.dbCompacted', {'size': formatBytes(res.freedBytes)}),
      );
    } catch (e) {
      if (!mounted) return;
      NasSnack.showOn(
        messenger,
        tr('common.errorWith', {'error': '${_hint(e) ?? e}'}),
      );
    } finally {
      if (mounted) setState(() => _compactingDb = false);
    }
  }

  Future<void> _restart() async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text(tr('settings.restart')),
        content: Text(tr('settings.restartConfirm')),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: Text(tr('common.cancel')),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, true),
            child: Text(tr('settings.restart')),
          ),
        ],
      ),
    );
    if (ok != true) return;
    if (!mounted) return;
    setState(() => _restarting = true);
    final messenger = ScaffoldMessenger.of(context);
    try {
      await ApiSession.instance.client.systemRestart();
      NasSnack.showOn(messenger, tr('settings.restarting'));
    } catch (e) {
      if (!mounted) return;
      setState(() => _restarting = false);
      NasSnack.showOn(
        messenger,
        tr('common.errorWith', {'error': '${_hint(e) ?? e}'}),
      );
    }
  }

  Widget _section(String title, List<Widget> children) {
    return Card(
      margin: const EdgeInsets.symmetric(
        horizontal: NasTokens.spaceMd,
        vertical: NasTokens.spaceSm,
      ),
      child: Padding(
        padding: EdgeInsets.all(NasTokens.spaceMd),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(title, style: Theme.of(context).textTheme.titleMedium),
            SizedBox(height: NasTokens.spaceSm),
            ...children,
          ],
        ),
      ),
    );
  }

  /// AI 服务：与「播客 → AI 新闻」页共用同一份 llm 配置（服务端 system.settings#llm）
  Widget _llmSection() {
    return _section(tr('settings.llm.title'), [
      Text(
        tr('settings.llm.hint'),
        style: TextStyle(
          fontSize: NasTokens.fontCaption,
          color: context.nasTextSecondary,
        ),
      ),
      SwitchListTile(
        contentPadding: EdgeInsets.zero,
        value: _llmEnabled,
        onChanged: (v) => setState(() => _llmEnabled = v),
        title: Text(tr('settings.llm.enable')),
      ),
      Row(
        children: [
          SizedBox(
            width: 150,
            child: NasDropdown<String>(
              expanded: true,
              value: _llmProvider,
              items: [
                const DropdownMenuItem(
                  value: 'deepseek',
                  child: Text('DeepSeek'),
                ),
                const DropdownMenuItem(value: 'openai', child: Text('OpenAI')),
                DropdownMenuItem(
                  value: 'custom',
                  child: Text(tr('settings.llm.custom')),
                ),
              ],
              onChanged: (v) {
                if (v == null) return;
                setState(() => _llmProvider = v);
                if (v == 'deepseek') {
                  _llmBaseCtrl.text = 'https://api.deepseek.com';
                  _llmModelCtrl.text = 'deepseek-flash';
                  _llmWebSearch = false;
                } else if (v == 'openai') {
                  _llmBaseCtrl.text = 'https://api.openai.com/v1';
                  _llmModelCtrl.text = 'gpt-4o-mini';
                }
              },
            ),
          ),
          const SizedBox(width: NasTokens.spaceSm),
          Expanded(
            child: TextField(
              controller: _llmModelCtrl,
              decoration: InputDecoration(
                labelText: tr('settings.llm.model'),
                isDense: true,
              ),
            ),
          ),
        ],
      ),
      SwitchListTile(
        contentPadding: EdgeInsets.zero,
        value: _llmWebSearch,
        onChanged: (v) => setState(() => _llmWebSearch = v),
        title: Text(tr('settings.llm.webSearch')),
        subtitle: Text(
          tr('settings.llm.webSearchHint'),
          style: TextStyle(
            fontSize: NasTokens.fontCaption,
            color: context.nasTextSecondary,
          ),
        ),
      ),
      const SizedBox(height: NasTokens.spaceSm),
      TextField(
        controller: _llmKeyCtrl,
        obscureText: !_llmKeyVisible,
        decoration: InputDecoration(
          labelText: tr('settings.llm.key'),
          isDense: true,
          suffixIcon: IconButton(
            tooltip: _llmKeyVisible
                ? tr('settings.llm.hideKey')
                : tr('settings.llm.showKey'),
            icon: Icon(
              _llmKeyVisible
                  ? Icons.visibility_off_outlined
                  : Icons.visibility_outlined,
            ),
            onPressed: () => setState(() => _llmKeyVisible = !_llmKeyVisible),
          ),
        ),
      ),
      const SizedBox(height: NasTokens.spaceSm),
      TextField(
        controller: _llmBaseCtrl,
        decoration: InputDecoration(
          labelText: tr('settings.llm.base'),
          isDense: true,
        ),
      ),
    ]);
  }

  Widget _serverSection() {
    if (_loadingServer) {
      return _section(tr('settings.server'), [const LinearProgressIndicator()]);
    }
    if (_serverForbidden) {
      return _section(tr('settings.server'), [
        Text(
          tr('settings.needAdmin'),
          style: TextStyle(color: context.nasTextSecondary),
        ),
      ]);
    }
    if (_serverError != null) {
      return _section(tr('settings.server'), [
        Text(_serverError!, style: TextStyle(color: context.nasDanger)),
        const SizedBox(height: NasTokens.spaceSm),
        OutlinedButton(onPressed: _loadServer, child: Text(tr('common.retry'))),
      ]);
    }
    return _section(tr('settings.server'), [
      Row(
        children: [
          Expanded(
            child: TextField(
              controller: _portCtrl,
              keyboardType: TextInputType.number,
              decoration: InputDecoration(
                labelText: tr('settings.port'),
                isDense: true,
              ),
            ),
          ),
          const SizedBox(width: NasTokens.spaceSm),
          Expanded(
            child: TextField(
              controller: _concurrencyCtrl,
              keyboardType: TextInputType.number,
              decoration: InputDecoration(
                labelText: tr('settings.concurrency'),
                isDense: true,
              ),
            ),
          ),
        ],
      ),
      const SizedBox(height: NasTokens.spaceXs),
      Text(
        tr('settings.restartHint'),
        style: TextStyle(
          fontSize: NasTokens.fontCaption,
          color: context.nasTextSecondary,
        ),
      ),
      const SizedBox(height: NasTokens.spaceSm),
      TextField(
        controller: _hostnameCtrl,
        maxLength: 10,
        decoration: InputDecoration(
          labelText: tr('settings.hostname'),
          helperText: tr('settings.hostnameHint'),
          isDense: true,
        ),
      ),
      TextField(
        controller: _welcomeCtrl,
        maxLength: 100,
        decoration: InputDecoration(
          labelText: tr('settings.welcome'),
          helperText: tr('settings.welcomeHint'),
          isDense: true,
        ),
      ),
      const Divider(height: 1),
      SwitchListTile(
        contentPadding: EdgeInsets.zero,
        dense: true,
        title: Text(tr('settings.https')),
        subtitle: Text(
          tr('settings.httpsHint'),
          style: TextStyle(fontSize: NasTokens.fontCaption),
        ),
        value: _httpsEnabled,
        onChanged: (v) => setState(() => _httpsEnabled = v),
      ),
      Row(
        crossAxisAlignment: CrossAxisAlignment.center,
        children: [
          Expanded(
            child: TextField(
              controller: _httpsPortCtrl,
              keyboardType: TextInputType.number,
              decoration: InputDecoration(
                labelText: tr('settings.httpsPort'),
                isDense: true,
              ),
            ),
          ),
          const SizedBox(width: NasTokens.spaceSm),
          Expanded(
            child: Wrap(
              alignment: WrapAlignment.start,
              spacing: NasTokens.spaceXs,
              children: [
                TextButton.icon(
                  onPressed: _uploadTls,
                  icon: const Icon(Icons.upload_file, size: 18),
                  label: Text(tr('settings.tlsCert')),
                ),
                if (_tls?.hasCert == true)
                  TextButton.icon(
                    onPressed: _clearTls,
                    icon: const Icon(Icons.delete_outline, size: 18),
                    label: Text(tr('settings.tlsClear')),
                  ),
              ],
            ),
          ),
        ],
      ),
      Text(
        _tls?.hasCert == true
            ? '${tr('settings.tlsSubject', {'subject': _tls!.subject})}\n'
                  '${tr('settings.tlsValid', {'from': _tls!.validFrom, 'to': _tls!.validTo})}'
            : tr('settings.tlsNone'),
        style: TextStyle(
          fontSize: NasTokens.fontCaption,
          color: context.nasTextSecondary,
        ),
      ),
      const SizedBox(height: NasTokens.spaceSm),
      SwitchListTile(
        contentPadding: EdgeInsets.zero,
        dense: true,
        title: Text(tr('settings.proxy')),
        subtitle: Text(
          tr('settings.proxyHint'),
          style: TextStyle(fontSize: NasTokens.fontCaption),
        ),
        value: _proxyEnabled,
        onChanged: (v) => setState(() => _proxyEnabled = v),
      ),
      if (_proxyEnabled)
        TextField(
          controller: _proxyCtrl,
          decoration: const InputDecoration(
            labelText: 'http://127.0.0.1:7890',
            isDense: true,
          ),
        ),
      const SizedBox(height: NasTokens.spaceXs),
      Text(
        _activeProxy.isEmpty
            ? tr('settings.proxyOff')
            : tr('settings.proxyActive', {'proxy': _activeProxy}),
        style: TextStyle(
          fontSize: NasTokens.fontCaption,
          color: context.nasTextSecondary,
        ),
      ),

      const SizedBox(height: NasTokens.spaceSm),
      Align(
        alignment: Alignment.centerLeft,
        child: FilledButton(
          onPressed: _savingServer ? null : _saveServer,
          child: Text(tr('common.save')),
        ),
      ),
    ]);
  }

  /// 外观页顶部一行偏好条：底色 / 配色 / 字体 / 语言 各一个紧凑胶囊，
  /// 点开下拉直接选——把原来三块大卡片压到一行，把版面留给布局与风格画廊。
  Widget _prefPillsBar() {
    return Card(
      margin: const EdgeInsets.symmetric(
        horizontal: NasTokens.spaceMd,
        vertical: NasTokens.spaceXs,
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(
          horizontal: NasTokens.spaceMd,
          vertical: NasTokens.spaceSm,
        ),
        child: Wrap(
          spacing: NasTokens.spaceSm,
          runSpacing: NasTokens.spaceXs,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            // ① 底色：黑底 / 白底 / 跟随系统
            ValueListenableBuilder<ThemeMode>(
              valueListenable: AppSettings.instance.themeMode,
              builder: (context, mode, _) {
                final options = <_PrefOption>[
                  _PrefOption(
                    'dark',
                    tr('ui.settings.005'),
                    icon: Icons.dark_mode_outlined,
                  ),
                  _PrefOption(
                    'light',
                    tr('ui.settings.006'),
                    icon: Icons.light_mode_outlined,
                  ),
                  _PrefOption(
                    'system',
                    tr('ui.settings.007'),
                    icon: Icons.brightness_auto_outlined,
                  ),
                ];
                final id = mode.name;
                final cur = options.firstWhere(
                  (o) => o.value == id,
                  orElse: () => options.last,
                );
                return _PrefPill(
                  label: tr('settings.appearance.mode'),
                  value: cur.label,
                  icon: cur.icon,
                  options: options,
                  onSelected: (v) => AppSettings.instance.setThemeMode(
                    v == 'dark'
                        ? ThemeMode.dark
                        : v == 'light'
                            ? ThemeMode.light
                            : ThemeMode.system,
                  ),
                );
              },
            ),
            // ② 配色：6 个精选色（原来 25 个没人逐个试，反而挤成一片）
            ValueListenableBuilder<String>(
              valueListenable: AppSettings.instance.schemeId,
              builder: (context, id, _) {
                final options = <_PrefOption>[
                  for (final option in NasColorSchemes.curated)
                    _PrefOption(
                      option.id,
                      option.label,
                      leading: CircleAvatar(
                        backgroundColor: option.color,
                        radius: 6,
                      ),
                    ),
                ];
                return _PrefPill(
                  label: tr('ui.settings.008'),
                  value: _schemeLabel(id),
                  leading: CircleAvatar(
                    backgroundColor: NasColorSchemes.colorOf(id),
                    radius: 6,
                  ),
                  options: options,
                  onSelected: (v) => AppSettings.instance.setScheme(v),
                );
              },
            ),
            // ③ 字体：只留「系统默认 / 无衬线」两档
            ValueListenableBuilder<String>(
              valueListenable: AppSettings.instance.fontId,
              builder: (context, id, _) {
                final options = <_PrefOption>[
                  for (final font in NasFonts.visibleIds)
                    _PrefOption(font, tr('settings.font.$font')),
                ];
                final cur = options.firstWhere(
                  (o) => o.value == id,
                  orElse: () => options.first,
                );
                return _PrefPill(
                  label: tr('settings.font'),
                  value: cur.label,
                  options: options,
                  onSelected: (v) => AppSettings.instance.setFont(v),
                );
              },
            ),
            // ④ 语言
            ValueListenableBuilder<int>(
              valueListenable: i18nRevision,
              builder: (context, _, _) {
                final options = <_PrefOption>[
                  for (final locale in supportedLocales)
                    _PrefOption(locale.$1, locale.$2),
                ];
                final cur = options.firstWhere(
                  (o) => o.value == I18n.instance.locale,
                  orElse: () => options.first,
                );
                return _PrefPill(
                  label: tr('settings.language'),
                  value: cur.label,
                  options: options,
                  onSelected: setLocale,
                );
              },
            ),
            // ⑤ 一级菜单名显示开关：只在桌面左侧栏布局出现，手机端不显示
            ValueListenableBuilder<String>(
              valueListenable: AppSettings.instance.layoutId,
              builder: (context, layoutId, _) {
                if (_isCompactShell()) return const SizedBox.shrink();
                final kind = NasLayoutRegistry.kindOf(layoutId);
                if (kind != NasLayoutKind.sideDouble &&
                    kind != NasLayoutKind.singleSidebar &&
                    kind != NasLayoutKind.sideFlyout) {
                  return const SizedBox.shrink();
                }
                return ValueListenableBuilder<bool>(
                  valueListenable: AppSettings.instance.firstLevelNames,
                  builder: (context, show, _) => _PrefTogglePill(
                    label: tr('settings.firstLevelName'),
                    value: show,
                    onChanged: AppSettings.instance.setFirstLevelNames,
                  ),
                );
              },
            ),
          ],
        ),
      ),
    );
  }

  String _schemeLabel(String id) {
    for (final option in NasColorSchemes.options) {
      if (option.id == id) return option.label;
    }
    return id;
  }

  /// 布局画廊：导航机箱（5 种，来自 [NasLayoutRegistry]）——缩略图按各布局骨架绘制。
  Widget _layoutGallery() {
    final hintStyle = TextStyle(
      fontSize: NasTokens.fontCaption,
      color: context.nasTextSecondary,
    );
    return _section(tr('layout.title'), [
      Text(tr('layout.hint'), style: hintStyle),
      const SizedBox(height: NasTokens.spaceSm),
      ValueListenableBuilder<String>(
        valueListenable: AppSettings.instance.layoutId,
        builder: (context, savedLayout, _) {
          final currentLayout = NasLayoutRegistry.contains(savedLayout)
              ? savedLayout
              : NasLayoutRegistry.defaultId;
          return ValueListenableBuilder<String>(
            valueListenable: AppSettings.instance.styleId,
            builder: (context, savedStyle, _) {
              final currentStyle = NasStyleRegistry.contains(savedStyle)
                  ? savedStyle
                  : NasStyleRegistry.defaultId;
              return _cardWrap([
                for (final option in NasLayoutRegistry.options)
                  _PreviewCard(
                    styleId: currentStyle,
                    layoutId: option.id,
                    title: tr(option.nameKey),
                    desc: tr(option.descKey),
                    selected: option.id == currentLayout,
                    onTap: () => AppSettings.instance.setLayout(option.id),
                  ),
              ]);
            },
          );
        },
      ),
    ]);
  }

  /// 视觉风格画廊：风格清单来自 [NasStyleRegistry]（以后新增风格不用改这里）。
  /// 缩略图 = 当前布局骨架 × 该风格配色材质；切布局后跟着变。
  Widget _styleGallery() {
    final hintStyle = TextStyle(
      fontSize: NasTokens.fontCaption,
      color: context.nasTextSecondary,
    );
    return _section(tr('style.title'), [
      Text(tr('style.galleryHint'), style: hintStyle),
      const SizedBox(height: NasTokens.spaceSm),
      ValueListenableBuilder<String>(
        valueListenable: AppSettings.instance.styleId,
        builder: (context, savedId, _) {
          final current = NasStyleRegistry.contains(savedId)
              ? savedId
              : NasStyleRegistry.defaultId;
          return ValueListenableBuilder<String>(
            valueListenable: AppSettings.instance.layoutId,
            builder: (context, savedLayout, _) {
              final layoutId = NasLayoutRegistry.contains(savedLayout)
                  ? savedLayout
                  : NasLayoutRegistry.defaultId;
              return Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  _cardWrap([
                    for (final pack in NasStyleRegistry.primaryPacks)
                      _PreviewCard(
                        styleId: pack.id,
                        layoutId: layoutId,
                        title: tr(pack.nameKey),
                        desc: tr(pack.descKey),
                        selected: pack.id == current,
                        onTap: () => AppSettings.instance.setStyle(pack.id),
                      ),
                  ]),
                  const SizedBox(height: NasTokens.spaceSm),
                  Theme(
                    data: Theme.of(context)
                        .copyWith(dividerColor: Colors.transparent),
                    child: ExpansionTile(
                      tilePadding: EdgeInsets.zero,
                      childrenPadding:
                          const EdgeInsets.only(top: NasTokens.spaceXs),
                      initiallyExpanded: NasStyleRegistry.legacyPacks
                          .any((p) => p.id == current),
                      title: Text(
                        tr('style.legacy'),
                        style: TextStyle(
                          fontSize: NasTokens.fontBody,
                          color: context.nasTextSecondary,
                        ),
                      ),
                      children: [
                        _cardWrap([
                          for (final pack in NasStyleRegistry.legacyPacks)
                            _PreviewCard(
                              styleId: pack.id,
                              layoutId: layoutId,
                              title: tr(pack.nameKey),
                              desc: tr(pack.descKey),
                              selected: pack.id == current,
                              onTap: () =>
                                  AppSettings.instance.setStyle(pack.id),
                            ),
                        ]),
                      ],
                    ),
                  ),
                ],
              );
            },
          );
        },
      ),
    ]);
  }

  /// 画廊通用网格：宽屏 5 列（1210 宽时每格约 224），依次 4 / 3 / 2 列
  Widget _cardWrap(List<Widget> cards) {
    if (cards.isEmpty) return const SizedBox.shrink();
    return LayoutBuilder(
      builder: (context, constraints) {
        final width = constraints.maxWidth;
        final cols = width >= 1080
            ? 5
            : width >= 820
                ? 4
                : width >= 560
                    ? 3
                    : 2;
        const gap = 10.0;
        final itemWidth = (width - gap * (cols - 1)) / cols;
        return Wrap(
          spacing: gap,
          runSpacing: gap,
          children: [
            for (final card in cards)
              SizedBox(width: itemWidth, child: card),
          ],
        );
      },
    );
  }

  /// 系统与设备：以前混在「外观」里的系统行为 / 排查开关统一挪到这里。
  Widget _systemSection() {
    final hintStyle = TextStyle(
      fontSize: NasTokens.fontCaption,
      color: context.nasTextSecondary,
    );
    return _section(tr('settings.system.title'), [
      ValueListenableBuilder<bool>(
        valueListenable: AppSettings.instance.tvMode,
        builder: (context, on, _) => SwitchListTile(
          contentPadding: EdgeInsets.zero,
          secondary: const Icon(Icons.tv_outlined),
          title: Text(tr('ui.settings.019')),
          subtitle: Text(tr('ui.settings.020'), style: hintStyle),
          value: on,
          onChanged: AppSettings.instance.setTvMode,
        ),
      ),
      // 端能力提示：默认关（横幅常驻只会挤占内容），需要排查端差异时在这里开
      ValueListenableBuilder<bool>(
        valueListenable: AppSettings.instance.capabilityNotice,
        builder: (context, on, _) => SwitchListTile(
          contentPadding: EdgeInsets.zero,
          secondary: const Icon(Icons.devices_other_outlined),
          title: Text(tr('settings.capabilityNotice')),
          subtitle: Text(tr('settings.capabilityNoticeHint'), style: hintStyle),
          value: on,
          onChanged: AppSettings.instance.setCapabilityNotice,
        ),
      ),
      // 开机自动启动：托盘菜单里也有一份，两处读同一个设置
      ValueListenableBuilder<bool>(
        valueListenable: AppSettings.instance.startAtBoot,
        builder: (context, on, _) => SwitchListTile(
          contentPadding: EdgeInsets.zero,
          secondary: const Icon(Icons.power_settings_new_rounded),
          title: Text(tr('settings.autostart')),
          subtitle: Text(
            autostartSupported
                ? tr('settings.autostartHint')
                : tr('settings.autostartUnsupported'),
            style: hintStyle,
          ),
          value: on,
          onChanged: autostartSupported
              ? AppSettings.instance.setStartAtBoot
              : null,
        ),
      ),
      // 静默启动：开机自启 / 双击图标都直接缩进托盘，点托盘图标才叫出主窗口。
      // 只有桌面端有托盘，其他端这个开关没有意义（置灰而不是隐藏，用户能找到它）。
      ValueListenableBuilder<bool>(
        valueListenable: AppSettings.instance.startInTray,
        builder: (context, on, _) => SwitchListTile(
          contentPadding: EdgeInsets.zero,
          secondary: const Icon(Icons.expand_circle_down_outlined),
          title: Text(tr('settings.startInTray')),
          subtitle: Text(
            desktopTray.supported
                ? tr('settings.startInTrayHint')
                : tr('settings.startInTrayUnsupported'),
            style: hintStyle,
          ),
          value: on,
          onChanged: desktopTray.supported
              ? AppSettings.instance.setStartInTray
              : null,
        ),
      ),
    ]);
  }

  /// 账号分组（方向 B）：当前账号卡 + 最近登录列表 + 连接新地址入口。
  ///
  /// 列表里的账号都是登录成功过的，按最近一次登录倒序：刚刚登录的排第一，
  /// 上一次登录的排第二；切换成功后当前账号自动置顶。
  Widget _accountTab() {
    final s = ApiSession.instance;
    final scheme = Theme.of(context).colorScheme;
    final saved = s.savedAccounts;
    final current = _currentSavedAccount(saved, s);
    final rows = <SavedAccount>[...saved];
    if (current != null && !rows.any((a) => a.key == current.key)) {
      rows.insert(0, current);
    }
    final name = (s.username ?? '').trim();
    final initial = name.isEmpty ? '?' : name.substring(0, 1).toUpperCase();
    final role = s.isAdmin
        ? tr('settings.account.roleAdmin')
        : tr('settings.account.roleLimited');
    final compact = MediaQuery.sizeOf(context).width < 720;

    final heroInfo = Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Flexible(
              child: Text(
                name.isEmpty ? tr('settings.notLoggedIn') : name,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: const TextStyle(
                  fontSize: 19,
                  fontWeight: FontWeight.w600,
                ),
              ),
            ),
            const SizedBox(width: 8),
            Container(
              padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 1),
              decoration: BoxDecoration(
                color: s.isAdmin
                    ? scheme.primary.withValues(alpha: 0.10)
                    : scheme.onSurface.withValues(alpha: 0.07),
                borderRadius: BorderRadius.circular(999),
              ),
              child: Text(
                role,
                style: TextStyle(
                  fontSize: 11,
                  fontWeight: FontWeight.w500,
                  color: s.isAdmin ? scheme.primary : scheme.onSurfaceVariant,
                ),
              ),
            ),
          ],
        ),
        const SizedBox(height: 4),
        Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(
              Icons.dns_outlined,
              size: 14,
              color: context.nasTextSecondary,
            ),
            const SizedBox(width: 6),
            Flexible(
              child: Text(
                s.baseUrl,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontSize: 12.5,
                  color: context.nasTextSecondary,
                ),
              ),
            ),
          ],
        ),
      ],
    );

    final heroActions = Wrap(
      spacing: 9,
      runSpacing: 8,
      children: [
        FilledButton.icon(
          onPressed: _switchingKey != null ? null : _openAccountSwitcher,
          icon: const Icon(Icons.swap_horiz, size: 16),
          label: Text(tr('settings.accounts.switch')),
        ),
        OutlinedButton.icon(
          onPressed: _switchingKey != null ? null : _logoutAccount,
          icon: const Icon(Icons.logout, size: 16),
          label: Text(tr('ui.settings.016')),
        ),
      ],
    );

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Card(
          margin: const EdgeInsets.symmetric(
            horizontal: NasTokens.spaceMd,
            vertical: NasTokens.spaceSm,
          ),
          child: Container(
            padding: const EdgeInsets.all(20),
            decoration: BoxDecoration(
              borderRadius: BorderRadius.circular(NasTokens.radiusLg),
              gradient: LinearGradient(
                begin: Alignment.topLeft,
                end: Alignment.bottomRight,
                colors: [
                  scheme.primary.withValues(alpha: 0.08),
                  scheme.primary.withValues(alpha: 0.035),
                ],
              ),
              border: Border.all(
                color: scheme.primary.withValues(alpha: 0.14),
              ),
            ),
            child: compact
                ? Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Row(
                        children: [
                          _accountAvatar(initial, 28),
                          const SizedBox(width: 14),
                          Expanded(child: heroInfo),
                        ],
                      ),
                      const SizedBox(height: 14),
                      heroActions,
                    ],
                  )
                : Row(
                    children: [
                      _accountAvatar(initial, 28),
                      const SizedBox(width: 14),
                      Expanded(child: heroInfo),
                      const SizedBox(width: 12),
                      heroActions,
                    ],
                  ),
          ),
        ),
        _section(tr('settings.accounts.recent'), [
          Padding(
            padding: const EdgeInsets.only(bottom: 4),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.center,
              children: [
                Container(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 8,
                    vertical: 2,
                  ),
                  decoration: BoxDecoration(
                    color: scheme.primary.withValues(alpha: 0.10),
                    borderRadius: BorderRadius.circular(999),
                  ),
                  child: Text(
                    '${rows.length}',
                    style: TextStyle(
                      fontSize: 11,
                      fontWeight: FontWeight.w600,
                      color: scheme.primary,
                    ),
                  ),
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    tr('settings.accounts.hint'),
                    style: TextStyle(
                      fontSize: NasTokens.fontCaption,
                      color: context.nasTextSecondary,
                      height: 1.5,
                    ),
                  ),
                ),
                const SizedBox(width: 8),
                TextButton.icon(
                  onPressed: _addAccount,
                  icon: const Icon(Icons.add, size: 15),
                  label: Text(tr('settings.accounts.add')),
                  style: TextButton.styleFrom(
                    visualDensity: VisualDensity.compact,
                    padding: const EdgeInsets.symmetric(horizontal: 8),
                  ),
                ),
              ],
            ),
          ),
          if (rows.isEmpty)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 16),
              child: Text(
                tr('settings.accounts.empty'),
                style: TextStyle(color: context.nasTextSecondary),
              ),
            )
          else
            for (final a in rows)
              _savedAccountRow(
                a,
                isCurrent:
                    current != null
                        ? a.key == current.key
                        : s.isCurrentSavedAccount(a),
              ),
          const SizedBox(height: 4),
        ]),
        Card(
          margin: const EdgeInsets.symmetric(
            horizontal: NasTokens.spaceMd,
            vertical: NasTokens.spaceSm,
          ),
          child: InkWell(
            borderRadius: BorderRadius.circular(NasTokens.radiusLg),
            onTap: _editServerAddress,
            child: Padding(
              padding: const EdgeInsets.symmetric(
                horizontal: 18,
                vertical: 14,
              ),
              child: Row(
                children: [
                  Icon(
                    Icons.dns_outlined,
                    size: 16,
                    color: context.nasTextSecondary,
                  ),
                  const SizedBox(width: 10),
                  Expanded(
                    child: Text(
                      tr('settings.accounts.otherServer'),
                      style: TextStyle(
                        fontSize: 13,
                        color: context.nasTextSecondary,
                      ),
                    ),
                  ),
                  Text(
                    tr('settings.accounts.enterAddress'),
                    style: TextStyle(
                      fontSize: 13,
                      fontWeight: FontWeight.w500,
                      color: scheme.primary,
                    ),
                  ),
                  Icon(Icons.chevron_right, size: 16, color: scheme.primary),
                ],
              ),
            ),
          ),
        ),
        const SizedBox(height: NasTokens.spaceLg),
      ],
    );
  }

  String? _switchingKey;

  SavedAccount? _currentSavedAccount(
    List<SavedAccount> accounts,
    ApiSession s,
  ) {
    for (final a in accounts) {
      if (s.isCurrentSavedAccount(a)) return a;
    }
    final user = (s.username ?? '').trim();
    if (user.isEmpty || s.token == null) return null;
    return SavedAccount(
      server: s.baseUrl,
      username: user,
      token: s.token,
      lastLoginAt: DateTime.now().millisecondsSinceEpoch,
      isAdmin: s.isAdmin,
      scopes: s.scopes,
      allowedApps: s.allowedApps,
    );
  }

  Widget _accountAvatar(String initial, double radius) {
    final scheme = Theme.of(context).colorScheme;
    return CircleAvatar(
      radius: radius,
      backgroundColor: scheme.primary.withValues(alpha: 0.16),
      child: Text(
        initial,
        style: TextStyle(
          fontSize: radius * 0.82,
          fontWeight: FontWeight.w700,
          color: scheme.primary,
        ),
      ),
    );
  }

  Widget _savedAccountRow(SavedAccount a, {required bool isCurrent}) {
    final scheme = Theme.of(context).colorScheme;
    final initial = a.username.isEmpty
        ? '?'
        : a.username.substring(0, 1).toUpperCase();
    final busy = _switchingKey == a.key;
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 2),
      child: Material(
        color: Colors.transparent,
        borderRadius: BorderRadius.circular(11),
        child: InkWell(
          borderRadius: BorderRadius.circular(11),
          onTap: isCurrent || _switchingKey != null
              ? null
              : () => _switchAccount(a),
          child: Container(
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
            decoration: BoxDecoration(
              borderRadius: BorderRadius.circular(11),
              color: isCurrent
                  ? scheme.primary.withValues(alpha: 0.065)
                  : Colors.transparent,
              border: Border.all(
                color: isCurrent
                    ? scheme.primary.withValues(alpha: 0.16)
                    : Colors.transparent,
              ),
            ),
            child: Row(
              children: [
                _accountAvatar(initial, 17),
                const SizedBox(width: 11),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        a.username,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: const TextStyle(
                          fontSize: 14,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      const SizedBox(height: 1),
                      Text(
                        accountSubtitle(a, isCurrent: isCurrent),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          fontSize: NasTokens.fontCaption,
                          color: a.needsRelogin && !isCurrent
                              ? scheme.error.withValues(alpha: 0.85)
                              : context.nasTextSecondary,
                        ),
                      ),
                    ],
                  ),
                ),
                const SizedBox(width: 8),
                if (isCurrent)
                  Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Icon(Icons.check, size: 14, color: scheme.primary),
                      const SizedBox(width: 4),
                      Text(
                        tr('settings.accounts.current'),
                        style: TextStyle(
                          fontSize: NasTokens.fontCaption,
                          fontWeight: FontWeight.w600,
                          color: scheme.primary,
                        ),
                      ),
                    ],
                  )
                else ...[
                  if (busy)
                    const SizedBox(
                      width: 16,
                      height: 16,
                      child: CircularProgressIndicator(strokeWidth: 2),
                    )
                  else
                    OutlinedButton.icon(
                      onPressed: _switchingKey != null
                          ? null
                          : () => _switchAccount(a),
                      icon: const Icon(Icons.swap_horiz, size: 13),
                      label: Text(
                        tr('settings.accounts.switchAction'),
                        style: const TextStyle(fontSize: 12),
                      ),
                      style: OutlinedButton.styleFrom(
                        foregroundColor: scheme.primary,
                        side: BorderSide(
                          color: scheme.primary.withValues(alpha: 0.40),
                        ),
                        padding: const EdgeInsets.symmetric(horizontal: 9),
                        minimumSize: const Size(0, 30),
                        tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                        visualDensity: VisualDensity.compact,
                        shape: RoundedRectangleBorder(
                          borderRadius: BorderRadius.circular(8),
                        ),
                      ),
                    ),
                  const SizedBox(width: 2),
                  IconButton(
                    tooltip: tr('settings.accounts.remove'),
                    onPressed: _switchingKey != null
                        ? null
                        : () => _removeAccount(a),
                    icon: const Icon(Icons.delete_outline, size: 16),
                    color: scheme.onSurfaceVariant.withValues(alpha: 0.55),
                    visualDensity: VisualDensity.compact,
                    padding: EdgeInsets.zero,
                    constraints: const BoxConstraints.tightFor(
                      width: 28,
                      height: 28,
                    ),
                  ),
                ],
              ],
            ),
          ),
        ),
      ),
    );
  }

  Future<void> _switchAccount(SavedAccount account) async {
    if (_switchingKey != null) return;
    final ok = await confirmAccountSwitch(context, account);
    if (!ok || !mounted) return;
    final messenger = ScaffoldMessenger.of(context);
    setState(() => _switchingKey = account.key);
    final result = await ApiSession.instance.switchAccount(account.key);
    if (!mounted) return;
    setState(() => _switchingKey = null);
    switch (result) {
      case AccountSwitchResult.switched:
        _urlCtrl.text = ApiSession.instance.baseUrl;
        setState(() {});
        NasSnack.showOn(
          messenger,
          tr('settings.accounts.switched', {
            'name': account.username,
            'host': accountHost(account.server),
          }),
        );
      case AccountSwitchResult.needsLogin:
        // authState 已切到 false，根页面会自动进入登录页
        break;
      case AccountSwitchResult.current:
        break;
      case AccountSwitchResult.notFound:
      case AccountSwitchResult.failed:
        NasSnack.showOn(
          messenger,
          tr('settings.accounts.switchFailed', {'error': ''}),
        );
    }
  }

  Future<void> _removeAccount(SavedAccount account) async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text(tr('settings.accounts.removeTitle')),
        content: Text(
          tr('settings.accounts.removeBody', {
            'name': account.username,
            'host': accountHost(account.server),
          }),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: Text(tr('common.cancel')),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, true),
            child: Text(tr('settings.accounts.remove')),
          ),
        ],
      ),
    );
    if (ok != true || !mounted) return;
    await ApiSession.instance.removeSavedAccount(account.key);
    if (!mounted) return;
    setState(() {});
    NasSnack.show(
      context,
      tr('settings.accounts.removed', {'name': account.username}),
    );
  }

  Future<void> _addAccount() async {
    await ApiSession.instance.beginAddAccount();
  }

  Future<void> _logoutAccount() async {
    await ApiSession.instance.logout();
  }

  Future<void> _openAccountSwitcher() async {
    await showAccountSwitcher(context);
    if (mounted) setState(() {});
  }

  Future<void> _editServerAddress() async {
    _urlCtrl.text = ApiSession.instance.baseUrl;
    _urlCtrl.selection = TextSelection(
      baseOffset: 0,
      extentOffset: _urlCtrl.text.length,
    );
    final url = await showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text(tr('settings.accounts.enterAddress')),
        content: SizedBox(
          width: 420,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              TextField(
                controller: _urlCtrl,
                autofocus: true,
                decoration: InputDecoration(
                  labelText: tr('settings.accounts.addressLabel'),
                  hintText: 'https://home.gexuan.net:23788',
                ),
                onSubmitted: (v) => Navigator.pop(ctx, v.trim()),
              ),
              const SizedBox(height: 10),
              Text(
                tr('settings.accounts.connectHint'),
                style: TextStyle(
                  fontSize: NasTokens.fontCaption,
                  color: context.nasTextSecondary,
                  height: 1.5,
                ),
              ),
            ],
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx),
            child: Text(tr('common.cancel')),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, _urlCtrl.text.trim()),
            child: Text(tr('settings.accounts.connect')),
          ),
        ],
      ),
    );
    if (url == null || url.isEmpty || !mounted) return;
    await ApiSession.instance.beginLoginForServer(url);
  }

  /// 「帮助」入口：任何账号都能看（帮助页是纯客户端内容）。
  Widget _helpRow() {
    return InkWell(
      borderRadius: BorderRadius.circular(NasTokens.radiusSm),
      onTap: () => Navigator.of(
        context,
      ).push(MaterialPageRoute<void>(builder: (_) => const HelpPage())),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: NasTokens.spaceSm),
        child: Row(
          children: [
            const Icon(Icons.help_outline, size: 20),
            const SizedBox(width: NasTokens.spaceSm),
            Expanded(child: Text(tr('help.title'))),
            Icon(
              Icons.chevron_right,
              size: 18,
              color: context.nasTextSecondary,
            ),
          ],
        ),
      ),
    );
  }

  Widget _maintenance() {
    // 缓存清理 / 数据库整理 / 重启都要 `system:write`：没有权限的账号只留帮助，
    // 免得点一下弹一条 403。
    if (!_canSystemWrite) {
      return _section(tr('ui.settings.h59156f'), [
        _helpRow(),
      ]);
    }
    return _section(tr('ui.settings.h59156f'), [
      _helpRow(),
      const Divider(height: 1),
      Row(
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(tr('settings.cache')),
                Text(
                  _cacheLoading
                      ? tr('common.loading')
                      : tr('settings.cacheUsage', {
                          'size': formatBytes(_cache?.bytes ?? 0),
                          'files': '${_cache?.files ?? 0}',
                        }),
                  style: TextStyle(
                    fontSize: NasTokens.fontCaption,
                    color: context.nasTextSecondary,
                  ),
                ),
              ],
            ),
          ),
          OutlinedButton.icon(
            onPressed: _clearingCache ? null : _clearCache,
            icon: const Icon(Icons.cleaning_services_outlined, size: 18),
            label: Text(
              _clearingCache ? tr('common.loading') : tr('settings.cacheClear'),
            ),
          ),
        ],
      ),
      const SizedBox(height: NasTokens.spaceSm),
      Row(
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(tr('settings.dbCompact')),
                Text(
                  tr('settings.dbCompactHint'),
                  style: TextStyle(
                    fontSize: NasTokens.fontCaption,
                    color: context.nasTextSecondary,
                  ),
                ),
              ],
            ),
          ),
          const SizedBox(width: NasTokens.spaceSm),
          OutlinedButton.icon(
            onPressed: _compactingDb ? null : _compactDb,
            icon: const Icon(Icons.storage_outlined, size: 18),
            label: Text(
              _compactingDb ? tr('common.loading') : tr('settings.dbCompact'),
            ),
          ),
        ],
      ),
      const SizedBox(height: NasTokens.spaceSm),
      Row(
        children: [
          Expanded(
            child: Text(
              tr('settings.restart'),
              style: const TextStyle(fontWeight: FontWeight.w600),
            ),
          ),
          OutlinedButton.icon(
            onPressed: _restarting ? null : _restart,
            icon: const Icon(Icons.restart_alt, size: 18),
            label: Text(
              _restarting ? tr('settings.restarting') : tr('settings.restart'),
            ),
          ),
        ],
      ),
    ]);
  }

  String _formatLogTime(String iso) {
    final dt = DateTime.tryParse(iso)?.toLocal();
    if (dt == null) return '';
    String two(int v) => v.toString().padLeft(2, '0');
    return '${two(dt.hour)}:${two(dt.minute)}:${two(dt.second)}';
  }

  Widget _logRow(Map<String, dynamic> entry) {
    final level = '${entry['level'] ?? 'info'}';
    final time = _formatLogTime('${entry['time'] ?? ''}');
    final msg = '${entry['msg'] ?? ''}';
    final color = switch (level) {
      'error' || 'fatal' => context.nasDanger,
      'warn' => context.nasWarning,
      _ => context.nasTextSecondary,
    };
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 2),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (time.isNotEmpty)
            SizedBox(
              width: 64,
              child: Text(
                time,
                style: TextStyle(
                  fontSize: NasTokens.fontCaption,
                  color: context.nasTextSecondary,
                ),
              ),
            ),
          SizedBox(
            width: 46,
            child: Text(
              logLevelLabel(level),
              style: TextStyle(
                fontSize: NasTokens.fontMicro,
                fontWeight: FontWeight.w600,
                color: color,
              ),
            ),
          ),
          Expanded(
            child: Text(
              msg,
              style: const TextStyle(fontSize: NasTokens.fontCaption),
            ),
          ),
        ],
      ),
    );
  }

  Widget _logsSection() {
    // 服务端已经按级别过滤过，这里直接渲染本页，不再做二次筛选
    final entries = _logs?.lines ?? const <Map<String, dynamic>>[];
    return _section(tr('settings.nav.logs'), [
      Row(
        children: [
          Expanded(
            child: Text(
              _logs == null
                  ? ''
                  : '${_logs!.file} · ${formatBytes(_logs!.size)}',
              style: TextStyle(
                fontSize: NasTokens.fontCaption,
                color: context.nasTextSecondary,
              ),
            ),
          ),
          if (_logs?.truncated == true)
            Text(
              tr('settings.logsTruncated', {'lines': '${entries.length}'}),
              style: TextStyle(
                fontSize: NasTokens.fontCaption,
                color: context.nasTextSecondary,
              ),
            ),
        ],
      ),
      const SizedBox(height: NasTokens.spaceSm),
      SizedBox(
        width: 200,
        child: NasDropdown<String>(
          initialValue: _logsLevel,
          isDense: true,
          decoration: InputDecoration(
            labelText: tr('settings.logsFilter'),
            isDense: true,
          ),
          items: [
            DropdownMenuItem(
              value: 'errorWarn',
              child: Text(tr('settings.logsLevelErrorWarn')),
            ),
            DropdownMenuItem(
              value: 'error',
              child: Text(tr('settings.logsLevelError')),
            ),
            DropdownMenuItem(
              value: 'warn',
              child: Text(tr('settings.logsLevelWarn')),
            ),
            DropdownMenuItem(
              value: 'info',
              child: Text(tr('settings.logsLevelInfo')),
            ),
          ],
          onChanged: (v) {
            if (v == null) return;
            setState(() => _logsLevel = v);
            _loadLogs(resetPage: true);
          },
        ),
      ),
      SwitchListTile(
        contentPadding: EdgeInsets.zero,
        dense: true,
        secondary: const Icon(Icons.autorenew_outlined),
        title: Text(tr('settings.logsAutoRefresh')),
        value: _logsAuto,
        onChanged: _setLogsAuto,
      ),
      const SizedBox(height: NasTokens.spaceSm),
      Row(
        children: [
          SizedBox(
            width: 180,
            child: NasDropdown<int>(
              value: _logPageSize,
              isDense: true,
              decoration: InputDecoration(
                labelText: tr('photo.preview.pageSize'),
                isDense: true,
              ),
              items: [
                for (final n in const [20, 50, 100, 200])
                  DropdownMenuItem<int>(
                    value: n,
                    child: Text(tr('blog.episodes.perPage', {'count': '$n'})),
                  ),
              ],
              onChanged: (v) {
                if (v == null || v == _logPageSize) return;
                setState(() => _logPageSize = v);
                _loadLogs(resetPage: true);
              },
            ),
          ),
          const Spacer(),
          IconButton(
            tooltip: tr('accounts.fileLog.prev'),
            icon: const Icon(Icons.chevron_left),
            onPressed: _logPage > 0 && !_logsLoading
                ? () => _goLogPage(_logPage - 1)
                : null,
          ),
          Text('${_logPage + 1}'),
          IconButton(
            tooltip: tr('accounts.fileLog.next'),
            icon: const Icon(Icons.chevron_right),
            onPressed: (_logs?.hasMore ?? false) && !_logsLoading
                ? () => _goLogPage(_logPage + 1)
                : null,
          ),
        ],
      ),
      const Divider(height: 1),
      if (_logsLoading)
        const Padding(
          padding: EdgeInsets.only(top: NasTokens.spaceSm),
          child: LinearProgressIndicator(),
        ),
      if (_logsError != null) ...[
        const SizedBox(height: NasTokens.spaceSm),
        Text(_logsError!, style: TextStyle(color: context.nasDanger)),
        const SizedBox(height: NasTokens.spaceSm),
        OutlinedButton(onPressed: _loadLogs, child: Text(tr('common.retry'))),
      ] else if (entries.isEmpty)
        Padding(
          padding: const EdgeInsets.only(top: NasTokens.spaceSm),
          child: Text(
            _logsLoading ? tr('common.loading') : tr('settings.logsEmpty'),
            style: TextStyle(color: context.nasTextSecondary),
          ),
        )
      else
        Container(
          margin: const EdgeInsets.only(top: NasTokens.spaceSm),
          padding: const EdgeInsets.all(NasTokens.spaceSm),
          decoration: BoxDecoration(
            color: context.nasStyle.panelColor,
            borderRadius: BorderRadius.circular(NasTokens.radiusSm),
            border: Border.all(color: context.nasStyle.panelBorderColor),
          ),
          child: SelectionArea(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [for (final entry in entries) _logRow(entry)],
            ),
          ),
        ),
    ]);
  }

  /// 性能诊断 + 流畅模式。
  ///
  /// 默认全关：正常使用不采集任何明细。用户反馈卡顿时打开开关、在卡顿页面
  /// 操作 1~2 分钟、点「立即上报一次」，把本机或服务端诊断文件回传即可。
  Widget _perfSection() {
    final perf = PerfDiagnostics.instance;
    final hintStyle = TextStyle(
      fontSize: NasTokens.fontCaption,
      color: context.nasTextSecondary,
    );
    return _section(tr('settings.perf.title'), [
      ValueListenableBuilder<bool>(
        valueListenable: perf.enabled,
        builder: (context, on, _) => SwitchListTile(
          contentPadding: EdgeInsets.zero,
          secondary: const Icon(Icons.monitor_heart_outlined),
          title: Text(tr('settings.perf.enable')),
          subtitle: Text(tr('settings.perf.enableHint'), style: hintStyle),
          value: on,
          onChanged: (v) async {
            await perf.setEnabled(v);
            if (mounted) setState(() {});
          },
        ),
      ),
      ValueListenableBuilder<bool>(
        valueListenable: AppSettings.instance.reduceBlur,
        builder: (context, on, _) => SwitchListTile(
          contentPadding: EdgeInsets.zero,
          secondary: const Icon(Icons.speed_rounded),
          title: Text(tr('settings.perf.smooth')),
          subtitle: Text(tr('settings.perf.smoothHint'), style: hintStyle),
          value: on,
          onChanged: AppSettings.instance.setReduceBlur,
        ),
      ),
      const SizedBox(height: NasTokens.spaceSm),
      Text(tr('settings.perf.help'), style: hintStyle),
      const SizedBox(height: NasTokens.spaceSm),
      Wrap(
        spacing: NasTokens.spaceSm,
        runSpacing: NasTokens.spaceXs,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          ValueListenableBuilder<bool>(
            valueListenable: perf.enabled,
            builder: (context, on, _) => OutlinedButton.icon(
              // 结果由下面的「最近上报」一行展示，不再额外弹提示
              onPressed: on ? perf.reportNow : null,
              icon: const Icon(Icons.upload_file_outlined, size: 18),
              label: Text(tr('settings.perf.reportNow')),
            ),
          ),
          ValueListenableBuilder<String>(
            valueListenable: perf.lastReport,
            builder: (context, text, _) => Text(
              text.isEmpty
                  ? '${tr('settings.perf.last')}: —'
                  : '${tr('settings.perf.last')}: $text',
              style: hintStyle,
            ),
          ),
        ],
      ),
      const SizedBox(height: NasTokens.spaceXs),
      ValueListenableBuilder<String>(
        valueListenable: perf.localLogPath,
        builder: (context, path, _) => path.isEmpty
            ? const SizedBox.shrink()
            : SelectableText(
                '${tr('settings.perf.local')}: $path',
                style: hintStyle,
              ),
      ),
      ValueListenableBuilder<String>(
        valueListenable: perf.serverLogPath,
        builder: (context, path, _) => path.isEmpty
            ? const SizedBox.shrink()
            : SelectableText(
                '${tr('settings.perf.server')}: $path',
                style: hintStyle,
              ),
      ),
    ]);
  }

  /// 关于：项目主页、更新（客户端 / 服务端 / 更新日志）、用户协议三张卡片。
  ///
  /// 2026-11-17 用户要求「版本号要一眼能看到」：版本号放在最上面的「项目主页」卡片里，
  /// 导航项直接写「关于」。项目主页地址统一在 `core/app_version.dart#kProjectUrl`
  /// （TV「我的」页、相册关于页也用它）。
  Widget _about() {
    final scheme = Theme.of(context).colorScheme;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        // ---------------- 项目主页 ----------------
        _section(tr('settings.projectHome'), [
          Row(
            children: [
              Icon(Icons.movie_filter_outlined, color: scheme.primary, size: 32),
              const SizedBox(width: NasTokens.spaceSm),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      tr('app.clientName'),
                      style: const TextStyle(
                        fontSize: NasTokens.fontSubtitle,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                    const SizedBox(height: 2),
                    // 版本号单独一行、等宽字体 + 主题色：用户要的就是「一眼看到」
                    SelectableText(
                      'v$kAppVersion',
                      style: TextStyle(
                        fontSize: NasTokens.fontBody,
                        fontWeight: FontWeight.w600,
                        color: scheme.primary,
                        fontFeatures: const [FontFeature.tabularFigures()],
                      ),
                    ),
                    const SizedBox(height: NasTokens.spaceXs),
                    Text(
                      tr('ui.settings.h4b0e3b'),
                      style: TextStyle(
                        fontSize: NasTokens.fontCaption,
                        color: context.nasTextSecondary,
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
          const SizedBox(height: NasTokens.spaceMd),
          _aboutLinkRow(
            icon: Icons.language,
            title: tr('settings.about.site'),
            subtitle: kProjectUrl,
            onTap: () => _openUrl(kProjectUrl),
          ),
          Text(
            tr('settings.projectHomeHint'),
            style: TextStyle(
              fontSize: NasTokens.fontCaption,
              color: context.nasTextSecondary,
            ),
          ),
          const SizedBox(height: NasTokens.spaceSm),
          _aboutLinkRow(
            icon: Icons.code,
            title: tr('settings.about.repo'),
            subtitle: kRepoUrl,
            hint: tr('settings.about.repoHint'),
            onTap: () => _openUrl(kRepoUrl),
          ),
        ]),
        // ---------------- 更新 ----------------
        _section(tr('update.sectionTitle'), [
          const UpdateSection(),
          const Divider(height: NasTokens.spaceLg),
          const ChangelogSection(currentVersion: kAppVersion),
        ]),
        // ---------------- 用户协议 ----------------
        _section(tr('settings.legal'), [
          InkWell(
            onTap: () => showLegalDialog(context),
            borderRadius: BorderRadius.circular(NasTokens.radiusSm),
            child: Padding(
              padding: const EdgeInsets.symmetric(vertical: NasTokens.spaceXs),
              child: Row(
                children: [
                  Icon(Icons.privacy_tip_outlined, size: 18, color: context.nasTextSecondary),
                  const SizedBox(width: NasTokens.spaceXs),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          tr('settings.legal.view'),
                          style: const TextStyle(fontWeight: FontWeight.w600),
                        ),
                        const SizedBox(height: 2),
                        Text(
                          tr('settings.legalHint'),
                          style: TextStyle(
                            fontSize: NasTokens.fontCaption,
                            color: context.nasTextSecondary,
                          ),
                        ),
                      ],
                    ),
                  ),
                  Icon(Icons.chevron_right, size: 18, color: context.nasTextSecondary),
                ],
              ),
            ),
          ),
        ]),
      ],
    );
  }

  Widget _aboutLinkRow({
    required IconData icon,
    required String title,
    required String subtitle,
    required VoidCallback onTap,
    String hint = '',
  }) {
    final scheme = Theme.of(context).colorScheme;
    return InkWell(
      onTap: onTap,
      borderRadius: BorderRadius.circular(NasTokens.radiusSm),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: NasTokens.spaceXs),
        child: Row(
          children: [
            Icon(icon, size: 18, color: context.nasTextSecondary),
            const SizedBox(width: NasTokens.spaceXs),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(title, style: const TextStyle(fontWeight: FontWeight.w600)),
                  Text(
                    subtitle,
                    style: TextStyle(
                      fontSize: NasTokens.fontCaption,
                      color: scheme.primary,
                    ),
                  ),
                  if (hint.isNotEmpty)
                    Text(
                      hint,
                      style: TextStyle(
                        fontSize: NasTokens.fontCaption,
                        color: context.nasTextSecondary,
                      ),
                    ),
                ],
              ),
            ),
            Icon(Icons.open_in_new, size: 16, color: scheme.primary),
          ],
        ),
      ),
    );
  }

  /// 打开外链：Web 走 `window.open`（`openExternalLink`），其余端交给系统浏览器；
  /// 两边都打不开时把地址显示出来让人复制，不静默失败。
  Future<void> _openUrl(String url) async {
    var ok = false;
    if (canOpenExternalLinks) {
      ok = openExternalLink(url);
    } else {
      try {
        ok = await launchUrl(
          Uri.parse(url),
          mode: LaunchMode.externalApplication,
        );
      } catch (_) {
        // 部分精简系统没有 URL 处理器，交给下面的提示兜底
        ok = false;
      }
    }
    if (!ok && mounted) {
      final messenger = ScaffoldMessenger.maybeOf(context);
      if (messenger != null) NasSnack.showOn(messenger, url);
    }
  }

  void _refreshCurrent() {
    if (_tab == 'logs') {
      _loadLogs();
      return;
    }
    if (_tab == 'appearance') return;
    if (_tab == 'about') return;
    if (_tab == 'mcp') return;
    if (_tab == 'account') {
      // 账号分组读会话与登录记录快照；顺手刷新一次授权并重绘
      unawaited(
        ApiSession.instance.refreshAccess().then((_) {
          if (mounted) setState(() {});
        }),
      );
      return;
    }
    if (_tab == 'other') {
      if (_canSystem) _loadCache();
      return;
    }
    _loadServer();
  }

  /// 当前是否紧凑布局（手机端）：手机壳不读布局与视觉风格，画廊不必展示
  bool _isCompactShell() {
    final size = MediaQuery.sizeOf(context);
    return layoutForBox(size.width, size.height) == LayoutMode.compact;
  }

  /// 当前分组的内容（二级导航只换这里，不重建整页）
  List<Widget> _tabChildren() {
    switch (_tab) {
      case 'account':
        return [_accountTab()];
      case 'appearance':
        final compact = _isCompactShell();
        return [
          _prefPillsBar(),
          if (!compact) _layoutGallery(),
          if (!compact) _styleGallery(),
          const SizedBox(height: NasTokens.spaceLg),
        ];
      case 'logs':
        return [_logsSection(), const SizedBox(height: NasTokens.spaceLg)];
      case 'about':
        return [_about(), const SizedBox(height: NasTokens.spaceLg)];
      case 'other':
        return [
          _perfSection(),
          _maintenance(),
          _systemSection(),
          const SizedBox(height: NasTokens.spaceLg),
        ];
      default:
        // 「服务与账号」已经搬到账号分组；服务端分组只留服务器配置与 AI 服务
        return [
          _serverSection(),
          _llmSection(),
          const SizedBox(height: NasTokens.spaceLg),
        ];
    }
  }

  @override
  Widget build(BuildContext context) {
    final content = ListView(
      padding: const EdgeInsets.symmetric(vertical: NasTokens.spaceSm),
      children: _tabChildren(),
    );
    // 服务端 / 日志要 system:read；其余分组每个账号都有。
    // 「账号」永远排第一，放在「服务端」上面（所有权限的账号都可见）。
    final tabs = <NasTabItem>[
      NasTabItem(
        id: 'account',
        label: tr('settings.nav.account'),
        icon: Icons.person_outline,
      ),
      if (_canSystem)
        NasTabItem(
          id: 'server',
          label: tr('settings.nav.server'),
          icon: Icons.dns_outlined,
        ),
      NasTabItem(
        id: 'appearance',
        label: tr('settings.nav.appearance'),
        icon: Icons.palette_outlined,
      ),
      if (_canSystem)
        NasTabItem(
          id: 'logs',
          label: tr('settings.nav.logs'),
          icon: Icons.receipt_long_outlined,
        ),
      NasTabItem(
        id: 'other',
        label: tr('settings.nav.other'),
        icon: Icons.tune_outlined,
      ),
      NasTabItem(
        id: 'about',
        label: tr('settings.nav.about'),
        icon: Icons.info_outline,
      ),
    ];

    // 手机端：设置的 4 个分区从左侧栏搬到下方
    if (isCompactWidth(context)) {
      return NasAppScaffold(
        title: tr('ui.settings.017'),
        onHome: AppNavShell.onExitToHome,
        actions: [
          NasMobileAction(
            icon: Icons.refresh,
            tooltip: tr('common.refresh'),
            onPressed: _refreshCurrent,
          ),
        ],
        items: tabs,
        selectedId: _tab,
        onSelect: _selectTab,
        body: content,
      );
    }

    final settingsGroups = [
        NasNavGroup(
          entries: [
            for (final t in tabs)
              NasNavEntry(id: t.id, label: t.label, icon: t.icon),
          ],
        ),
      ];
    // 与各模块一致：按 theme.layout 切换设置页的二级导航形态（与 AppNavShell 的 5 种分支对齐）
    return ValueListenableBuilder<String>(
      valueListenable: AppSettings.instance.layoutId,
      builder: (context, layoutId, _) {
        final kind = NasLayoutRegistry.kindOf(layoutId);
        final Widget bodyWidget;
        switch (kind) {
          case NasLayoutKind.sideDouble:
            bodyWidget = ValueListenableBuilder<bool>(
              valueListenable: AppSettings.instance.firstLevelNames,
              builder: (context, showNames, _) => Row(
                children: [
                  NasSubNav(
                    groups: settingsGroups,
                    selectedId: _tab,
                    onSelect: _selectTab,
                    width: 112,
                    title: showNames ? tr('ui.settings.017') : null,
                    debugLabel: 'settings',
                  ),
                  Expanded(child: content),
                ],
              ),
            );
          case NasLayoutKind.singleSidebar:
            // 单列树形布局：二级标签已经进了 AppShell 的 TreeSidebar（「设置」下缩进展开），
            // 这里不再叠第二列，内容区直接占满。
            bodyWidget = content;
          case NasLayoutKind.topBar:
            bodyWidget = Column(
              children: [
                NasSubTabs(
                  groups: settingsGroups,
                  selectedId: _tab,
                  onSelect: _selectTab,
                  debugLabel: 'settings',
                ),
                Expanded(child: content),
              ],
            );
          case NasLayoutKind.dock:
            // 底部悬浮 Dock：设置二级标签也浮到底部、挂在一级 Dock 上方
            bodyWidget = Column(
              children: [
                Expanded(child: content),
                Padding(
                  padding: const EdgeInsets.only(top: 6, bottom: 2),
                  child: NasPanel(
                    radius: 22,
                    padding: const EdgeInsets.symmetric(
                      horizontal: 4,
                      vertical: 1,
                    ),
                    child: NasSubTabs(
                      groups: settingsGroups,
                      selectedId: _tab,
                      onSelect: _selectTab,
                      debugLabel: 'settings',
                      centered: true,
                      height: 36,
                    ),
                  ),
                ),
              ],
            );
          case NasLayoutKind.sideFlyout:
            // 悬浮二级：左上角「设置」胶囊按钮点开浮层菜单，选完自动收起，不占宽度
            bodyWidget = Column(
              children: [
                SizedBox(
                  height: 38,
                  child: Align(
                    alignment: Alignment.centerLeft,
                    child: Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 4),
                      child: Material(
                        color: context.nasStyle.navIndicator,
                        borderRadius: BorderRadius.circular(999),
                        clipBehavior: Clip.antiAlias,
                        child: InkWell(
                          onTap: () =>
                              setState(() => _flyoutOpen = !_flyoutOpen),
                          child: Padding(
                            padding: const EdgeInsets.symmetric(
                                horizontal: 12, vertical: 6),
                            child: Row(
                              mainAxisSize: MainAxisSize.min,
                              children: [
                                Icon(
                                  _flyoutOpen ? Icons.close : Icons.menu,
                                  size: 16,
                                  color: Theme.of(context).colorScheme.primary,
                                ),
                                const SizedBox(width: 6),
                                ValueListenableBuilder<bool>(
                                  valueListenable:
                                      AppSettings.instance.firstLevelNames,
                                  builder: (context, showNames, _) =>
                                      showNames
                                      ? Text(
                                          tr('ui.settings.017'),
                                          style: TextStyle(
                                            fontSize: 13,
                                            fontWeight: FontWeight.w600,
                                            color: Theme.of(
                                              context,
                                            ).colorScheme.primary,
                                          ),
                                        )
                                      : const SizedBox.shrink(),
                                ),
                              ],
                            ),
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
                Expanded(
                  child: Stack(
                    children: [
                      Positioned.fill(child: content),
                      if (_flyoutOpen)
                        Positioned(
                          left: 4,
                          top: 0,
                          child: FlyoutPanel(
                            groups: settingsGroups,
                            selectedId: _tab,
                            debugLabel: 'settings',
                            onSelect: _selectTab,
                          ),
                        ),
                    ],
                  ),
                ),
              ],
            );
        }
        return Scaffold(
          backgroundColor: Colors.transparent,
          appBar: nasPageAppBar(
            context,
            title: tr('ui.settings.017'),
            actions: [
              NasRefreshButton(
                tooltip: tr('common.refresh'),
                onPressed: _refreshCurrent,
              ),
            ],
          ),
          body: bodyWidget,
        );
      },
    );
  }
}

/// 外观页画廊通用卡片（布局画廊与风格画廊共用）：
/// 缩略图 = 指定布局骨架 × 指定风格配色材质 + 名称 + 一句话说明。
class _PreviewCard extends StatelessWidget {
  const _PreviewCard({
    required this.styleId,
    required this.layoutId,
    required this.title,
    required this.desc,
    required this.selected,
    required this.onTap,
  });

  final String styleId;
  final String layoutId;
  final String title;
  final String desc;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return NasCard(
      onTap: onTap,
      highlight: selected,
      padding: const EdgeInsets.all(8),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          AspectRatio(
            aspectRatio: 16 / 10,
            child: StyleThumb(styleId: styleId, layoutId: layoutId),
          ),
          const SizedBox(height: 6),
          Row(
            children: [
              Expanded(
                child: Text(
                  title,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: NasTokens.fontBody,
                    fontWeight: FontWeight.w600,
                    color: scheme.onSurface,
                  ),
                ),
              ),
              if (selected)
                Icon(
                  Icons.check_circle_rounded,
                  size: 15,
                  color: scheme.primary,
                ),
            ],
          ),
          const SizedBox(height: 1),
          Text(
            desc,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              fontSize: NasTokens.fontCaption,
              color: scheme.onSurfaceVariant,
            ),
          ),
        ],
      ),
    );
  }
}

/// 顶部偏好条的一个下拉选项：值 + 文案 + 可选图标 / 前置圆点。
class _PrefOption {
  const _PrefOption(this.value, this.label, {this.leading, this.icon});

  final String value;
  final String label;
  final Widget? leading;
  final IconData? icon;
}

/// 顶部偏好条的紧凑胶囊：`标签 当前值 ▾`，点开弹出选项菜单。
class _PrefPill extends StatelessWidget {
  const _PrefPill({
    required this.label,
    required this.value,
    required this.options,
    required this.onSelected,
    this.leading,
    this.icon,
  });

  final String label;
  final String value;
  final List<_PrefOption> options;
  final ValueChanged<String> onSelected;
  final Widget? leading;
  final IconData? icon;

  @override
  Widget build(BuildContext context) {
    final style = context.nasStyle;
    final scheme = Theme.of(context).colorScheme;
    final sec = context.nasTextSecondary;
    return PopupMenuButton<String>(
      tooltip: label,
      position: PopupMenuPosition.under,
      onSelected: onSelected,
      itemBuilder: (context) => [
        for (final o in options)
          PopupMenuItem<String>(
            value: o.value,
            height: 36,
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                if (o.leading != null) ...[
                  o.leading!,
                  const SizedBox(width: 8),
                ] else if (o.icon != null) ...[
                  Icon(o.icon, size: 16, color: sec),
                  const SizedBox(width: 8),
                ],
                Text(
                  o.label,
                  style: TextStyle(
                    fontSize: NasTokens.fontBody,
                    color: o.value == value ? scheme.primary : scheme.onSurface,
                    fontWeight:
                        o.value == value ? FontWeight.w600 : FontWeight.w400,
                  ),
                ),
                if (o.value == value) ...[
                  const SizedBox(width: 8),
                  Icon(Icons.check_rounded, size: 16, color: scheme.primary),
                ],
              ],
            ),
          ),
      ],
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
        decoration: BoxDecoration(
          color: style.panelColor,
          borderRadius: BorderRadius.circular(999),
          border: Border.all(color: style.panelBorderColor),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Text(
              label,
              style: TextStyle(
                fontSize: NasTokens.fontCaption + 1,
                color: sec,
                fontWeight: FontWeight.w500,
              ),
            ),
            const SizedBox(width: 5),
            if (leading != null) ...[
              leading!,
              const SizedBox(width: 4),
            ] else if (icon != null) ...[
              Icon(icon, size: 15, color: scheme.onSurface),
              const SizedBox(width: 4),
            ],
            Text(
              value,
              style: TextStyle(
                fontSize: NasTokens.fontCaption + 1,
                color: scheme.onSurface,
                fontWeight: FontWeight.w600,
              ),
            ),
            const SizedBox(width: 1),
            Icon(Icons.expand_more_rounded, size: 16, color: sec),
          ],
        ),
      ),
    );
  }
}

/// 顶部偏好条的布尔开关胶囊：`标签 ●—`，点一下切换，和下拉胶囊同一套外观。
class _PrefTogglePill extends StatelessWidget {
  const _PrefTogglePill({
    required this.label,
    required this.value,
    required this.onChanged,
  });

  final String label;
  final bool value;
  final ValueChanged<bool> onChanged;

  @override
  Widget build(BuildContext context) {
    final style = context.nasStyle;
    final scheme = Theme.of(context).colorScheme;
    final sec = context.nasTextSecondary;
    return InkWell(
      borderRadius: BorderRadius.circular(999),
      onTap: () => onChanged(!value),
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
        decoration: BoxDecoration(
          color: style.panelColor,
          borderRadius: BorderRadius.circular(999),
          border: Border.all(
            color: value
                ? scheme.primary.withValues(alpha: 0.45)
                : style.panelBorderColor,
          ),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Text(
              label,
              style: TextStyle(
                fontSize: NasTokens.fontCaption + 1,
                color: sec,
                fontWeight: FontWeight.w500,
              ),
            ),
            const SizedBox(width: 6),
            AnimatedContainer(
              duration: const Duration(milliseconds: 150),
              width: 30,
              height: 18,
              padding: const EdgeInsets.all(2),
              decoration: BoxDecoration(
                color: value
                    ? scheme.primary
                    : scheme.onSurface.withValues(alpha: 0.18),
                borderRadius: BorderRadius.circular(999),
              ),
              child: Align(
                alignment: value ? Alignment.centerRight : Alignment.centerLeft,
                child: Container(
                  width: 14,
                  height: 14,
                  decoration: const BoxDecoration(
                    color: Colors.white,
                    shape: BoxShape.circle,
                  ),
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}
