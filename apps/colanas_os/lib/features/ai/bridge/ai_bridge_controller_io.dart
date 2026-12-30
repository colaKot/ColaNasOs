import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';
import 'dart:typed_data';

import 'package:crypto/crypto.dart' show md5;
import 'package:flutter/foundation.dart';
import 'package:http/http.dart' as http;
import 'package:path/path.dart' as p;

import '../../../core/session.dart';
import '../../../core/settings_store.dart';
import 'ai_bridge_model.dart';

/// PC 客户端「AI 记忆桥」：本机 / 可选局域网监听 → 内核 `/api/v1/ai-memory/proxy/*`。
///
/// - 本机工具用 `cbl_` 令牌（仅 loopback 连接可用）；远程工具用 `cbr_` 令牌（需显式开启远程监听）。
/// - 转发只带 `ApiSession` 的登录 JWT，不持有 sidecar root token。
/// - 同时负责检测本机 AI 工具并调用随包的 `ai-memory.exe` 写入 MCP / hooks 配置。
class AiBridgeController {
  AiBridgeController._();

  static final AiBridgeController instance = AiBridgeController._();

  static const int _defaultPort = 47811;
  static const String _kEnabled = 'aiBridge.enabled';
  static const String _kRemote = 'aiBridge.remoteEnabled';
  static const String _kPort = 'aiBridge.port';

  final ValueNotifier<AiBridgeState> state = ValueNotifier<AiBridgeState>(
    AiBridgeState.initial,
  );
  final ValueNotifier<List<AiLocalTool>> tools =
      ValueNotifier<List<AiLocalTool>>(const <AiLocalTool>[]);
  final ValueNotifier<bool> busy = ValueNotifier<bool>(false);

  final http.Client _client = http.Client();
  final List<AiBridgeLogEntry> _logs = <AiBridgeLogEntry>[];
  final Map<String, List<DateTime>> _rate = <String, List<DateTime>>{};

  HttpServer? _server;
  int _serverPort = 0;
  bool? _boundRemote;
  bool _enabled = true;
  bool _remoteEnabled = false;
  String _localToken = '';
  String _remoteToken = '';
  bool _initialized = false;
  bool _reconciling = false;
  bool _reconcileAgain = false;

  bool get _isDesktop =>
      !kIsWeb && (Platform.isWindows || Platform.isLinux || Platform.isMacOS);

  String get _home =>
      Platform.environment['USERPROFILE'] ?? Platform.environment['HOME'] ?? '';

  String get _localAppData =>
      Platform.environment['LOCALAPPDATA'] ?? p.join(_home, '.local', 'share');

  String get _bridgeDir =>
      p.join(_localAppData, 'ColaNasOs', 'ai-memory-bridge');

  String get _clientDataDir =>
      p.join(_localAppData, 'ColaNasOs', 'ai-memory-client');

  // ------------------------------------------------------------------ 初始化

  Future<void> init() async {
    if (_initialized) return;
    _initialized = true;
    if (!_isDesktop) return;
    _enabled = SettingsStore.instance.getBool(_kEnabled) ?? true;
    _remoteEnabled = SettingsStore.instance.getBool(_kRemote) ?? false;
    await _loadTokens();
    state.value = state.value.copyWith(
      supported: true,
      enabled: _enabled,
      remoteEnabled: _remoteEnabled,
      localToken: _localToken,
      remoteToken: _remoteToken,
    );
    ApiSession.instance.authState.addListener(_onAuthChanged);
    await _reconcile();
  }

  void _onAuthChanged() {
    unawaited(_reconcile());
  }

  Future<void> _loadTokens() async {
    final f = File(p.join(_bridgeDir, 'bridge.json'));
    try {
      if (await f.exists()) {
        final j = jsonDecode(await f.readAsString());
        if (j is Map) {
          _localToken = '${j['localToken'] ?? ''}';
          _remoteToken = '${j['remoteToken'] ?? ''}';
        }
      }
    } catch (_) {
      // 坏文件按缺省处理，下面会重新生成
    }
    var changed = false;
    if (_localToken.isEmpty) {
      _localToken = 'cbl_${_randomHex(16)}';
      changed = true;
    }
    if (_remoteToken.isEmpty) {
      _remoteToken = 'cbr_${_randomHex(16)}';
      changed = true;
    }
    if (changed) await _saveTokens();
  }

  Future<void> _saveTokens() async {
    try {
      final dir = Directory(_bridgeDir);
      await dir.create(recursive: true);
      final f = File(p.join(_bridgeDir, 'bridge.json'));
      await f.writeAsString(
        const JsonEncoder.withIndent('  ').convert(<String, String>{
          'localToken': _localToken,
          'remoteToken': _remoteToken,
        }),
      );
    } catch (_) {
      // 令牌无法落盘时仍可用（仅本次进程有效）
    }
  }

  String _randomHex(int bytes) {
    final rnd = Random.secure();
    final sb = StringBuffer();
    for (var i = 0; i < bytes; i++) {
      sb.write(rnd.nextInt(256).toRadixString(16).padLeft(2, '0'));
    }
    return sb.toString();
  }

  // ------------------------------------------------------------------ 开关 / 令牌

  Future<void> setEnabled(bool value) async {
    if (!_isDesktop) return;
    _enabled = value;
    await SettingsStore.instance.setBool(_kEnabled, value);
    state.value = state.value.copyWith(enabled: value);
    await _reconcile();
  }

  Future<void> setRemoteEnabled(bool value) async {
    if (!_isDesktop) return;
    _remoteEnabled = value;
    await SettingsStore.instance.setBool(_kRemote, value);
    state.value = state.value.copyWith(remoteEnabled: value);
    await _reconcile();
  }

  Future<void> resetLocalToken() async {
    if (!_isDesktop) return;
    _localToken = 'cbl_${_randomHex(16)}';
    await _saveTokens();
    state.value = state.value.copyWith(localToken: _localToken);
    await refreshTools();
  }

  Future<void> resetRemoteToken() async {
    if (!_isDesktop) return;
    _remoteToken = 'cbr_${_randomHex(16)}';
    await _saveTokens();
    state.value = state.value.copyWith(remoteToken: _remoteToken);
  }

  Future<void> _reconcile() async {
    if (!_isDesktop) return;
    if (_reconciling) {
      _reconcileAgain = true;
      return;
    }
    _reconciling = true;
    try {
      do {
        _reconcileAgain = false;
        await _reconcileOnce();
      } while (_reconcileAgain);
    } finally {
      _reconciling = false;
    }
  }

  Future<void> _reconcileOnce() async {
    final loggedIn = ApiSession.instance.authState.value;
    if (!_enabled || !loggedIn) {
      await _stopServer();
      state.value = state.value.copyWith(
        enabled: _enabled,
        remoteEnabled: _remoteEnabled,
        running: false,
        port: 0,
        lanIps: const <String>[],
        localToken: _localToken,
        remoteToken: _remoteToken,
        clearError: true,
      );
      return;
    }
    if (_server != null && _serverPort != 0 && _boundRemote == _remoteEnabled) {
      // 监听配置未变化：复用现有 socket，只同步状态
      state.value = state.value.copyWith(
        running: true,
        port: _serverPort,
        localToken: _localToken,
        remoteToken: _remoteToken,
        clearError: true,
      );
      await refreshTools();
      return;
    }
    await _startServer();
  }

  Future<void> _startServer() async {
    await _stopServer();
    final preferred = int.tryParse(SettingsStore.instance.getString(_kPort) ?? '') ?? _defaultPort;
    final bindAddr = _remoteEnabled ? InternetAddress.anyIPv4 : InternetAddress.loopbackIPv4;
    HttpServer? server;
    var port = 0;
    for (var i = 0; i < 10; i++) {
      final candidate = preferred + i;
      try {
        server = await HttpServer.bind(bindAddr, candidate);
        port = candidate;
        break;
      } on SocketException {
        continue;
      }
    }
    if (server == null) {
      state.value = state.value.copyWith(
        running: false,
        port: 0,
        lanIps: const <String>[],
        error: '端口 $preferred–${preferred + 9} 均被占用',
      );
      return;
    }
    server.autoCompress = false;
    _server = server;
    _serverPort = port;
    _boundRemote = _remoteEnabled;
    if (preferred != port) {
      await SettingsStore.instance.setString(_kPort, '$port');
    }
    server.listen((req) {
      unawaited(_handle(req));
    });
    final ips = _remoteEnabled ? await _lanIps() : const <String>[];
    state.value = state.value.copyWith(
      running: true,
      port: port,
      remoteEnabled: _remoteEnabled,
      enabled: _enabled,
      localToken: _localToken,
      remoteToken: _remoteToken,
      lanIps: ips,
      clearError: true,
    );
    await refreshTools();
  }

  Future<void> _stopServer() async {
    final s = _server;
    _server = null;
    _serverPort = 0;
    _boundRemote = null;
    if (s != null) {
      try {
        await s.close(force: true);
      } catch (_) {}
    }
  }

  Future<List<String>> _lanIps() async {
    try {
      final ifs = await NetworkInterface.list(
        type: InternetAddressType.IPv4,
        includeLoopback: false,
      );
      final out = <String>[];
      for (final ni in ifs) {
        for (final a in ni.addresses) {
          if (a.address.startsWith('169.254.')) continue;
          if (!out.contains(a.address)) out.add(a.address);
        }
      }
      return out;
    } catch (_) {
      return const <String>[];
    }
  }

  // ------------------------------------------------------------------ 请求处理

  Future<void> _handle(HttpRequest req) async {
    final sw = Stopwatch()..start();
    final method = req.method.toUpperCase();
    final path = req.uri.path;
    var status = 500;
    try {
      final loop = req.connectionInfo?.remoteAddress.isLoopback ?? false;
      if (method == 'GET' && path == '/health') {
        if (!loop) {
          status = 403;
          await _sendJson(req, 403, const <String, Object?>{'error': 'loopback_only'});
          return;
        }
        status = 200;
        await _sendJson(req, 200, <String, Object?>{
          'ok': true,
          'bridge': '1',
          'port': _serverPort,
        });
        return;
      }

      // 鉴权：cbl_ 仅 loopback；cbr_ 仅开启远程监听时可用
      final auth = req.headers.value(HttpHeaders.authorizationHeader) ?? '';
      final token = auth.startsWith('Bearer ') ? auth.substring(7).trim() : '';
      final isLocal = token.isNotEmpty && token == _localToken && loop;
      final isRemote = token.isNotEmpty && token == _remoteToken && _remoteEnabled;
      if (!isLocal && !isRemote) {
        status = 401;
        await _sendJson(req, 401, const <String, Object?>{'error': 'unauthorized'});
        return;
      }
      if (!_allow(token)) {
        status = 429;
        await _sendJson(req, 429, const <String, Object?>{'error': 'rate_limited'});
        return;
      }

      List<int> body;
      try {
        body = await _readBody(req, 8 * 1024 * 1024);
      } on _BodyTooLarge {
        status = 413;
        await _sendJson(req, 413, const <String, Object?>{'error': 'body_too_large'});
        return;
      }

      String? upstream;
      String? upMethod;
      if (path == '/mcp') {
        if (method == 'POST' || method == 'GET') {
          upstream = 'mcp';
          upMethod = method;
        }
      } else if (path == '/hook' || path.startsWith('/hook/')) {
        if (method == 'POST') {
          upstream = path.substring(1);
          upMethod = 'POST';
        }
      } else if (path == '/recap') {
        if (method == 'GET') {
          upstream = 'recap';
          upMethod = 'GET';
        }
      } else if (path.startsWith('/api/v1/')) {
        if (method == 'GET') {
          upstream = path.substring(1);
          upMethod = 'GET';
        }
      } else if (path == '/web' || path.startsWith('/web/')) {
        if (method == 'GET') {
          upstream = path.substring(1);
          upMethod = 'GET';
        }
      }
      if (upstream == null || upMethod == null) {
        status = 403;
        await _sendJson(req, 403, const <String, Object?>{'error': 'path_not_allowed'});
        return;
      }

      final up = await _forward(
        upMethod,
        upstream,
        req.uri.query,
        req.headers.value(HttpHeaders.acceptHeader),
        req.headers.value(HttpHeaders.contentTypeHeader),
        body,
      );
      status = up.status;
      final ct = up.contentType.trim().isEmpty ? 'application/json' : up.contentType;
      await _send(req, up.status, ct, up.bytes);
    } catch (e) {
      status = 502;
      try {
        await _sendJson(req, 502, <String, Object?>{'error': 'bridge_error', 'message': '$e'});
      } catch (_) {}
    } finally {
      _logs.add(
        AiBridgeLogEntry(
          at: DateTime.now(),
          method: method,
          path: path,
          status: status,
          ms: sw.elapsedMilliseconds,
        ),
      );
      if (_logs.length > 200) _logs.removeRange(0, _logs.length - 200);
    }
  }

  bool _allow(String token) {
    final now = DateTime.now();
    final list = _rate.putIfAbsent(token, () => <DateTime>[]);
    list.removeWhere((t) => now.difference(t).inSeconds >= 60);
    if (list.length >= 60) return false;
    list.add(now);
    return true;
  }

  Future<List<int>> _readBody(HttpRequest req, int limit) async {
    final b = BytesBuilder(copy: false);
    await for (final chunk in req) {
      b.add(chunk);
      if (b.length > limit) throw _BodyTooLarge();
    }
    return b.takeBytes();
  }

  Future<void> _sendJson(HttpRequest req, int status, Map<String, Object?> body) {
    return _send(req, status, 'application/json; charset=utf-8', utf8.encode(jsonEncode(body)));
  }

  Future<void> _send(HttpRequest req, int status, String contentType, List<int> bytes) async {
    req.response.statusCode = status;
    try {
      req.response.headers.set(HttpHeaders.contentTypeHeader, contentType);
    } catch (_) {
      req.response.headers.set(HttpHeaders.contentTypeHeader, 'application/json');
    }
    req.response.add(bytes);
    await req.response.close();
  }

  Future<_Upstream> _forward(
    String method,
    String upstreamPath,
    String? query,
    String? accept,
    String? contentType,
    List<int> body,
  ) async {
    final token = ApiSession.instance.token;
    final base = ApiSession.instance.baseUrl;
    if (token == null || token.isEmpty || base.isEmpty) {
      return _Upstream(
        503,
        'application/json',
        utf8.encode(jsonEncode(<String, String>{'error': 'client_logged_out'})),
      );
    }
    var url = '${base.replaceFirst(RegExp(r'/+$'), '')}/api/v1/ai-memory/proxy/$upstreamPath';
    if (query != null && query.isNotEmpty) url += '?$query';
    try {
      final req = http.Request(method, Uri.parse(url));
      req.headers['authorization'] = 'Bearer $token';
      // ai-memory 的 /mcp 要求同时声明 JSON 与 SSE 两种响应类型
      req.headers['accept'] = (upstreamPath == 'mcp' && method == 'POST')
          ? 'application/json, text/event-stream'
          : (accept ?? 'application/json, text/event-stream');
      if (method == 'POST') {
        req.headers['content-type'] = contentType ?? 'application/json';
        req.bodyBytes = body;
      }
      final streamed = await _client.send(req).timeout(const Duration(seconds: 65));
      final res = await http.Response.fromStream(streamed);
      return _Upstream(
        res.statusCode,
        res.headers['content-type'] ?? 'application/json',
        res.bodyBytes,
      );
    } catch (e) {
      return _Upstream(
        502,
        'application/json',
        utf8.encode(jsonEncode(<String, String>{
          'error': 'upstream_unavailable',
          'message': '$e',
        })),
      );
    }
  }

  List<AiBridgeLogEntry> recentLogs() => List<AiBridgeLogEntry>.unmodifiable(_logs);

  // ------------------------------------------------------------------ 本机工具检测 / 接线

  static const List<(String, String, String, String)> _toolDefs = <(String, String, String, String)>[
    ('claude-code', 'Claude Code', '.claude', 'claude'),
    ('codex', 'Codex', '.codex', 'codex'),
    ('cursor', 'Cursor', '.cursor', 'cursor'),
    ('gemini-cli', 'Gemini CLI', '.gemini', 'gemini'),
  ];

  bool _installed((String, String, String, String) t) {
    final dir = Directory(p.join(_home, t.$3));
    if (dir.existsSync()) return true;
    final appData = Platform.environment['APPDATA'];
    if (t.$1 == 'cursor' && appData != null && appData.isNotEmpty) {
      if (Directory(p.join(appData, 'Cursor')).existsSync()) return true;
    }
    return false;
  }

  String get _tokenSig => md5.convert(utf8.encode(_localToken)).toString();

  Map<String, dynamic> _readWired() {
    final f = File(p.join(_bridgeDir, 'wired.json'));
    try {
      if (!f.existsSync()) return <String, dynamic>{};
      final j = jsonDecode(f.readAsStringSync());
      return j is Map ? Map<String, dynamic>.from(j) : <String, dynamic>{};
    } catch (_) {
      return <String, dynamic>{};
    }
  }

  void _writeWired(Map<String, dynamic> map) {
    try {
      Directory(_bridgeDir).createSync(recursive: true);
      File(p.join(_bridgeDir, 'wired.json')).writeAsStringSync(
        const JsonEncoder.withIndent('  ').convert(map),
      );
    } catch (_) {}
  }

  bool _isWired(Map<String, dynamic> wired, String id) {
    final e = wired[id];
    return e is Map && e['port'] == _serverPort && e['sig'] == _tokenSig;
  }

  String? _aiMemoryExe() {
    final name = Platform.isWindows ? 'ai-memory.exe' : 'ai-memory';
    final exeDir = File(Platform.resolvedExecutable).parent.path;
    final cwd = Directory.current.path;
    final candidates = <String>[
      p.join(exeDir, 'ai-memory', name),
      p.join(exeDir, 'resources', 'ai-memory', name),
      p.join(cwd, 'vendor', 'ai-memory-win', name),
      p.join(cwd, '..', '..', 'vendor', 'ai-memory-win', name),
      p.join(cwd, '..', 'vendor', 'ai-memory-win', name),
    ];
    for (final c in candidates) {
      if (File(c).existsSync()) return c;
    }
    return null;
  }

  Future<void> refreshTools() async {
    if (!_isDesktop) return;
    final wired = _readWired();
    tools.value = <AiLocalTool>[
      for (final t in _toolDefs)
        AiLocalTool(
          id: t.$1,
          name: t.$2,
          installed: _installed(t),
          wired: _isWired(wired, t.$1),
        ),
    ];
  }

  Future<bool> wireTool(String id) async {
    if (!_isDesktop || !state.value.running || state.value.port == 0) return false;
    final exe = _aiMemoryExe();
    if (exe == null) return false;
    final port = state.value.port;
    final base = 'http://127.0.0.1:$port';
    final env = <String, String>{
      ...Platform.environment,
      'AI_MEMORY_SERVER_URL': '$base/mcp',
      'AI_MEMORY_AUTH_TOKEN': _localToken,
      'AI_MEMORY_DATA_DIR': _clientDataDir,
    };
    busy.value = true;
    try {
      final mcp = await _run(exe, <String>[
        'install-mcp',
        '--client',
        id,
        '--apply',
        '--server-url',
        '$base/mcp',
        '--auth-token',
        _localToken,
        '--data-dir',
        _clientDataDir,
      ], env);
      if (mcp != 0) return false;
      final hooks = await _run(exe, <String>[
        'install-hooks',
        '--agent',
        id,
        '--apply',
        '--server-url',
        base,
        '--auth-token',
        _localToken,
        '--data-dir',
        _clientDataDir,
      ], env);
      if (hooks != 0) return false;
      // 技能/路由提示：失败不影响 MCP 与 hooks
      await _run(exe, <String>[
        'install-skills',
        '--scope',
        'global',
        '--agent',
        id,
        '--data-dir',
        _clientDataDir,
      ], env);
      final wired = _readWired();
      wired[id] = <String, Object>{
        'port': port,
        'sig': _tokenSig,
        'at': DateTime.now().toIso8601String(),
      };
      _writeWired(wired);
      await refreshTools();
      return true;
    } catch (_) {
      return false;
    } finally {
      busy.value = false;
    }
  }

  Future<void> wireAll() async {
    await refreshTools();
    for (final t in tools.value) {
      if (t.installed && !t.wired) {
        await wireTool(t.id);
      }
    }
  }

  Future<void> unwireAll() async {
    if (!_isDesktop || state.value.port == 0) return;
    final exe = _aiMemoryExe();
    if (exe == null) return;
    busy.value = true;
    try {
      final env = <String, String>{
        ...Platform.environment,
        'AI_MEMORY_SERVER_URL': 'http://127.0.0.1:${state.value.port}/mcp',
        'AI_MEMORY_AUTH_TOKEN': _localToken,
        'AI_MEMORY_DATA_DIR': _clientDataDir,
      };
      await _run(exe, <String>[
        'uninstall',
        '--apply',
        '--yes',
        '--mcp-url',
        'http://127.0.0.1:${state.value.port}/mcp',
        '--data-dir',
        _clientDataDir,
      ], env);
      _writeWired(<String, dynamic>{});
      await refreshTools();
    } finally {
      busy.value = false;
    }
  }

  Future<int> _run(String exe, List<String> args, Map<String, String> env) async {
    try {
      final r = await Process.run(
        exe,
        args,
        environment: env,
        stdoutEncoding: utf8,
        stderrEncoding: utf8,
      ).timeout(const Duration(seconds: 45));
      return r.exitCode;
    } catch (_) {
      return -1;
    }
  }
}

class _BodyTooLarge implements Exception {}

class _Upstream {
  const _Upstream(this.status, this.contentType, this.bytes);
  final int status;
  final String contentType;
  final List<int> bytes;
}