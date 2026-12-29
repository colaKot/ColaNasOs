import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import 'account_data_reset.dart';
import 'http_transport.dart';
import 'settings_store.dart';

/// Flutter dev server 的端口：`dev.bat` 用 5173，`TV.bat` 用 5175。
///
/// 这类页面只是静态壳（`/health`、`/api/**` 都会回落到 index.html 200），
/// API 必须另打内核端口，不能照抄页面端口 —— 否则登录会把 POST 发到静态服务器，
/// 表现为「已连接 http://localhost:5175」+ `ApiError(404 UNKNOWN)`。
const Set<int> _flutterDevPorts = <int>{5173, 5175};

/// 从页面地址推算 dev 壳的 API 地址。
///
/// - 页面就在本机（localhost / 127.x）：直接信任 `COLANAS_API_BASE`，
///   兼容「页面在本机、内核在另一台 NAS」的开发方式；
/// - 页面是 TV / 其它设备用内网 IP 打开的：主机跟随页面地址，端口用内核端口，
///   否则 TV 上的 `127.0.0.1` 会指向电视自己。
String _apiBaseForDevShell(Uri page) {
  const configured = String.fromEnvironment('COLANAS_API_BASE');
  final configuredUri = configured.isEmpty ? null : Uri.tryParse(configured);
  final host = page.host;
  final loopback =
      host == 'localhost' ||
      host == '127.0.0.1' ||
      host == '::1' ||
      host == '[::1]';
  if (loopback && configuredUri != null && configuredUri.host.isNotEmpty) {
    return configured;
  }
  final port = configuredUri?.port ?? 7788;
  return '${page.scheme}://$host:$port';
}

/// 切换账号的结果。
enum AccountSwitchResult {
  /// 已切换并建立新会话
  switched,

  /// 点的就是当前账号，无需切换
  current,

  /// 会话已失效，已跳到登录页（地址与账号已预填）
  needsLogin,

  /// 列表里没有这条记录
  notFound,

  /// 其他失败
  failed,
}

/// 一条「服务器地址 + 账号」的登录记录。
///
/// 只有**登录成功过**的账号才会被写入；按 [lastLoginAt] 倒序排列，
/// 刚刚登录的排第一，上一次登录的排第二。token / 密码属于本机凭据，
/// 不写进任何日志；退出登录只清当前账号的凭据，记录仍留在列表里。
class SavedAccount {
  SavedAccount({
    required this.server,
    required this.username,
    this.token,
    this.password,
    this.expiresAt,
    this.lastLoginAt = 0,
    this.isAdmin = false,
    this.scopes = const <String>{},
    this.allowedApps,
  });

  final String server;
  final String username;
  String? token;
  String? password;
  int? expiresAt;
  int lastLoginAt;
  bool isAdmin;
  Set<String> scopes;
  Set<String>? allowedApps;

  String get key => '$server|$username';

  bool get hasUsableToken {
    final t = token;
    if (t == null || t.isEmpty) return false;
    final exp = expiresAt;
    return exp == null || DateTime.now().millisecondsSinceEpoch < exp;
  }

  /// 没有可用 token 也没有记住密码：点了只能去登录页。
  bool get needsRelogin => !hasUsableToken && (password ?? '').isEmpty;

  Map<String, dynamic> toJson() => <String, dynamic>{
    'server': server,
    'username': username,
    if (token != null && token!.isNotEmpty) 'token': token,
    if (password != null && password!.isNotEmpty) 'password': password,
    if (expiresAt != null) 'expiresAt': expiresAt,
    'lastLoginAt': lastLoginAt,
    'isAdmin': isAdmin,
    if (scopes.isNotEmpty) 'scopes': scopes.toList(),
    if (allowedApps != null) 'allowedApps': allowedApps!.toList(),
  };

  factory SavedAccount.fromJson(Map<String, dynamic> json) {
    Set<String>? stringSet(Object? raw) {
      if (raw is! List) return null;
      return raw.map((e) => '$e').toSet();
    }

    final rawServer = '${json['server'] ?? ''}'.trim();
    return SavedAccount(
      server: rawServer.endsWith('/')
          ? rawServer.substring(0, rawServer.length - 1)
          : rawServer,
      username: '${json['username'] ?? ''}'.trim(),
      token: json['token'] is String ? json['token'] as String : null,
      password: json['password'] is String ? json['password'] as String : null,
      expiresAt: json['expiresAt'] is num
          ? (json['expiresAt'] as num).toInt()
          : null,
      lastLoginAt: json['lastLoginAt'] is num
          ? (json['lastLoginAt'] as num).toInt()
          : 0,
      isAdmin: json['isAdmin'] == true,
      scopes: stringSet(json['scopes']) ?? const <String>{},
      allowedApps: stringSet(json['allowedApps']),
    );
  }
}

/// 全局会话：baseUrl + token + 预构建的 ApiClient。
///
/// 自动登录：登录成功后把 **服务端 / 账号 / token** 落盘；启动时 `restore()` 直接恢复，
/// token 过期则静默回到登录页。用户主动登出会置 `auth.autoLoginDisabled = true`
/// （不再自动登录），在登录页勾选「下次自动登录」可重新开启。
class ApiSession {
  ApiSession._();

  static final ApiSession instance = ApiSession._();

  final ValueNotifier<bool> authState = ValueNotifier<bool>(false);

  /// 启动期「正在尝试自动登录」：让首帧显示转圈，而不是先闪一下登录表单
  final ValueNotifier<bool> autoLoginChecking = ValueNotifier<bool>(false);

  /// 页面所在来源优先：内核换端口 / 用内网 IP 打开时，前端不会再去打 7788。
  /// `dev.bat`（Flutter 5173）和 `TV.bat`（Flutter 5175）都用
  /// `--dart-define=COLANAS_API_BASE` 显式指定内核地址。
  static String defaultBaseUrl() {
    const configured = String.fromEnvironment('COLANAS_API_BASE');
    if (kIsWeb) {
      final base = Uri.base;
      if (base.hasScheme &&
          base.host.isNotEmpty &&
          base.scheme.startsWith('http')) {
        // 只有 Flutter dev 的页面是「纯静态壳」，API 得另打到内核端口。
        // 其它情况页面本身就是内核提供的（直连 7788，或经 lucky 反代到 23788/443），
        // **端口必须照抄页面自己的** —— API 与页面同源才连得上。
        //
        // dev 端口写死成 5173 会漏掉，TV.bat 的 5175 漏了：
        // 页面被当成服务端，登录 POST 打到静态服务器 → 404。
        if (!_flutterDevPorts.contains(base.port) && base.port != 0) {
          return base.origin;
        }
        return _apiBaseForDevShell(base);
      }
    }
    if (configured.isNotEmpty) return configured;
    // 手机上 127.0.0.1 指向手机自己，填了必然连不上，还会让人以为「服务没起」。
    // 留空让用户点登录页的「扫描局域网」（见 server_discovery.dart），选一下就填好。
    if (defaultTargetPlatform == TargetPlatform.android ||
        defaultTargetPlatform == TargetPlatform.iOS) {
      return '';
    }
    return 'http://127.0.0.1:7788';
  }

  String baseUrl = defaultBaseUrl();
  String? token;
  String? username;

  /// 当前账号的授权快照（服务端 `/api/v1/auth/me`，故意不进契约）。
  /// `null` = 没配应用白名单，按 scopes 兜底；空集 = 一个应用都不给。
  /// 登录 / 恢复会话时都会刷新，管理员改了授权后子账号重开客户端即生效。
  Set<String>? allowedApps;

  /// 服务端 `/auth/me` 返回的**实时** scopes。
  ///
  /// JWT 里的 scopes 是签发时的快照，管理员改权限后旧 token 不会变。这里存服务端
  /// 库里的最新值，[scopes] 优先用它 —— 配合 [refreshAccess] 与前台恢复刷新，
  /// 改完权限不用重新登录就能看到新入口。
  Set<String>? serverScopes;

  /// 权限快照版本号：每次 [refreshAccess] 成功 +1。导航 / 工作台监听它重建，
  /// 否则 `allowedApps` / `scopes` 变了界面不会跟着变。
  final ValueNotifier<int> accessRevision = ValueNotifier<int>(0);

  /// 账号 / 服务器代际：每次真正切换账号递增，根页面据此换 Key 强制整棵
  /// 外壳树重新挂载，让各模块重新拉取属于新账号的数据。
  final ValueNotifier<int> accountEpoch = ValueNotifier<int>(0);

  bool isAdminFromServer = false;
  final HttpTransport _accessHttp = HttpTransport(
    timeout: const Duration(seconds: 8),
  );

  /// 图片/封面这类**不走 ApiClient** 的请求要自己带 token
  /// （`Image.network` / `NasCoverImage` 的 `headers` 参数）。
  ///
  /// 以前 14 个页面各写一份同样的 getter，token 规则要改就得改 14 处。
  Map<String, String> get authHeaders =>
      token == null ? const {} : {'Authorization': 'Bearer $token'};

  /// 模块封面地址（`GET /api/v1/<module>/cover?id=<id>`）。
  ///
  /// 之前 book / music 各自拼一份（大小写、编码方式还不完全一样），
  /// 统一到这里：改动路由只改一处。
  String coverUrl(String module, String id) =>
      '$baseUrl/api/v1/$module/cover?id=${Uri.encodeComponent(id)}';

  /// 服务端公开展示信息（`/health`）：欢迎语 / 自定义主机名
  String welcome = '';
  String hostName = '';

  late ApiClient client = _build();

  /// 扫描/索引事件增量拉取：页面据此局部刷新（蓝图 §56）
  late EventPoller events;

  bool _eventsReady = false;

  ApiClient _build() {
    // 外链图片（TMDB / 豆瓣等）不能带 Authorization：浏览器会因 CORS 预检被拦
    NasCoverImage.apiBaseUrl = baseUrl;
    // 换服务器 / 重新登录会重建 client：旧轮询器必须先停，否则它会继续用旧 baseUrl 打请求
    if (_eventsReady) events.stop();
    // 统一的 401 处理放在 Transport 层：生成文件（client.dart）不能手改，
    // 每次 `npm run gen:client` 都会覆盖。
    final transport = CallbackTransport(
      HttpTransport(),
      onResponse: (res) {
        if (res.statusCode != 401 || token == null) return;
        // token 失效（过期 / 被吊销）：清凭证让 authState 回登录页，
        // 避免每个页面都显示一条「ApiError(401 …)」。
        final lostKey = _currentAccountKey;
        token = null;
        username = null;
        allowedApps = null;
        serverScopes = null;
        isAdminFromServer = false;
        authState.value = false;
        AccountDataReset.resetForAccountSwitch();
        accountEpoch.value++;
        events.stop();
        _clearToken();
        // 记录保留在列表里，只清掉失效的 token（记住的密码留着，方便回落登录）
        unawaited(
          _updateAccountByKey(lostKey, (a) {
            a.token = null;
            a.expiresAt = null;
          }),
        );
      },
    );
    final built = ApiClient(
      baseUrl: baseUrl,
      transport: transport,
      tokenProvider: () async => token,
    );
    events = EventPoller(built);
    _eventsReady = true;
    return built;
  }

  bool get authed => token != null;

  bool get autoLoginDisabled =>
      SettingsStore.instance.getBool('auth.autoLoginDisabled') ?? false;

  Future<bool> setAutoLoginEnabled(bool enabled) async {
    await SettingsStore.instance.setBool('auth.autoLoginDisabled', !enabled);
    if (!enabled) await _clearSavedToken();
    return enabled;
  }

  /// 启动时恢复会话；返回是否已登录。
  ///
  /// 两级兜底（**所有客户端统一**，Web / 桌面 / Android / iOS）：
  /// 1. 存档里的 token 还在有效期内且服务端认 → 直接进桌面；
  /// 2. token 过期，或被服务端作废（内核换过密钥、账号改过密码、token 被吊销）
  ///    → 用记住的密码**自动登录一次**再进桌面。
  ///
  /// 勾了自动登录就不该再让人手输密码。只做第 1 步的话，token 一失效
  /// 就停在登录页，用户每次开客户端都要重新输一遍。
  Future<bool> restore() async {
    if (autoLoginDisabled) return false;
    final url = currentServerUrl();
    if (url.isEmpty) return false;

    final saved = SettingsStore.instance.getString('auth.token');
    if (saved != null && saved.isNotEmpty) {
      final exp = expiryOf(saved);
      final expired =
          exp != null && DateTime.now().millisecondsSinceEpoch >= exp;
      if (!expired) {
        autoLoginChecking.value = true;
        try {
          configure(url);
          token = saved;
          username = SettingsStore.instance.getString('auth.username');
          authState.value = true;
          // 探一次：token 可能还在有效期内但已被服务端作废。
          // 401 会被 Transport 清掉，这里据此决定要不要走密码兜底。
          //
          // 启动首帧不等权限/版本拉取：`healthCheck` 最多等 800ms（服务端刚重启时
          // 以前会把首帧拖到 5s+，见 2026-12-18 `perf.boot` 5168ms），
          // 权限快照与服务器信息并行在后台补齐，完成后 accessRevision 通知界面重建。
          if (await _probeSession()) {
            final savedPwd = SettingsStore.instance.getString('auth.password');
            unawaited(() async {
              try {
                // 老版本升级上来的账号：补一条登录记录，但不改动它原来的排序时间
                await _rememberCurrentAccount(
                  password: savedPwd,
                  touch: false,
                );
                await Future.wait([refreshAccess(), loadServerInfo()]);
              } catch (_) {
                // 权限 / 服务器信息刷新失败不阻断恢复会话
              }
            }());
            events.start();
            return true;
          }
          token = null;
          authState.value = false;
        } finally {
          autoLoginChecking.value = false;
        }
      } else {
        // token 过期只清 token：记住的账号与密码要留着，用户不必重输
        await _clearToken();
      }
    }
    return _autoLoginWithPassword(url);
  }

  /// 当前应该连的服务器地址。
  ///
  /// Web 端以**地址栏**为准：页面本身就是服务（可能经 lucky 反代换过端口），
  /// API 必须与页面同源，否则登录框会填一个连不上的地址。
  /// 原生端没有地址栏可用，读存档；没有存档才退回默认地址。
  static String currentServerUrl() {
    if (kIsWeb) {
      final base = Uri.base;
      if (base.hasScheme &&
          base.host.isNotEmpty &&
          base.scheme.startsWith('http')) {
        if (!_flutterDevPorts.contains(base.port) && base.port != 0) {
          return base.origin;
        }
        return _apiBaseForDevShell(base);
      }
    }
    final saved = SettingsStore.instance.getString('auth.server');
    if (saved != null && saved.isNotEmpty) return saved;
    return defaultBaseUrl();
  }

  /// 用当前 token 探一次服务端。
  ///
  /// 返回 true = token 有效。**要区分 401 与网络不通**：
  /// 401 说明 token 作废，该走密码兜底；网络不通说明服务端没起来，
  /// 这时反复登录只会报错，应当停在登录页让用户看到真实原因。
  Future<bool> _probeSession() async {
    try {
      await client.healthCheck().timeout(const Duration(milliseconds: 800));
      return true;
    } on TimeoutException {
      // 服务端繁忙/刚重启：先按「本地 token 未过期」放行进桌面，
      // 后台 refreshAccess 失败会保留旧快照，服务端 403 仍是最终兜底。
      return true;
    } on ApiError catch (e) {
      return e.statusCode != 401;
    } catch (_) {
      return false;
    }
  }

  /// 用记住的密码自动登录一次。
  /// 没有密码（用户关掉了自动登录 / 从没保存过）时返回 false，交回登录页。
  Future<bool> _autoLoginWithPassword(String url) async {
    final user = SettingsStore.instance.getString('auth.username');
    final pass = SettingsStore.instance.getString('auth.password');
    if (user == null || user.isEmpty || pass == null || pass.isEmpty) {
      return false;
    }
    autoLoginChecking.value = true;
    try {
      configure(url);
      await login(user, pass);
      return token != null;
    } catch (_) {
      // 密码变了 / 账号被锁 / 服务端拒绝：回登录页，页面会显示真实错误
      return false;
    } finally {
      autoLoginChecking.value = false;
    }
  }

  void configure(String url) {
    baseUrl = url.endsWith('/') ? url.substring(0, url.length - 1) : url;
    NasCoverImage.apiBaseUrl = baseUrl;
    client = _build();
  }

  Future<void> login(String user, String password, {String? totp}) async {
    final res = await client.authLogin(
      body: {
        'username': user,
        'password': password,
        if (totp != null && totp.isNotEmpty) 'totp': totp,
      },
    );
    token = res['token'] as String?;
    username = user;
    authState.value = token != null;

    if (token != null) {
      // 账号无条件保存（登录页预填），密码与 token 只在开启自动登录时保存
      await SettingsStore.instance.setString('auth.server', baseUrl);
      await SettingsStore.instance.setString('auth.username', user);
      await SettingsStore.instance.setInt('auth.expiresAt', expiryOf(token!));
      if (!autoLoginDisabled) {
        await SettingsStore.instance.setString('auth.token', token);
        await SettingsStore.instance.setString('auth.password', password);
      }
    }
    if (token != null) {
      await refreshAccess();
      await loadServerInfo();
      events.start();
      await _rememberCurrentAccount(
        password: autoLoginDisabled ? null : password,
        clearPassword: autoLoginDisabled,
      );
    }
  }

  /// 扫码授权成功后，用服务端下发的 token 直接建立会话（与密码登录等价）。
  ///
  /// 不保存密码：token 过期后需要重新扫码或手输密码；token 本身照旧记忆，
  /// 下次启动 `restore()` 仍能自动恢复。
  Future<void> adoptToken({
    required String tokenValue,
    required String userName,
  }) async {
    token = tokenValue;
    username = userName;
    authState.value = true;
    await SettingsStore.instance.setString('auth.server', baseUrl);
    await SettingsStore.instance.setString('auth.username', userName);
    await SettingsStore.instance.setInt('auth.expiresAt', expiryOf(tokenValue));
    if (!autoLoginDisabled) {
      await SettingsStore.instance.setString('auth.token', tokenValue);
      await SettingsStore.instance.setString('auth.password', null);
    }
    await refreshAccess();
    await loadServerInfo();
    events.start();
    await _rememberCurrentAccount(password: null);
  }

  /// 读取服务端公开展示信息（欢迎语 / 主机名）；失败不阻断登录
  Future<void> loadServerInfo() async {
    try {
      final res = await client.healthCheck();
      welcome = '${res['welcome'] ?? ''}';
      hostName = '${res['hostname'] ?? ''}';
    } catch (_) {
      // 老服务端没有这些字段 / 暂时不可达：保持默认
    }
  }

  /// 当前 token 的 scopes：优先用服务端 `/auth/me` 的实时值，没有才解析 JWT。
  ///
  /// JWT payload 只是登录时的快照；服务端鉴权已按库里的账号权限判定，这里跟着
  /// 用同一份，界面入口才和「实际能调用的接口」一致。
  Set<String> get scopes {
    final live = serverScopes;
    if (live != null) return live;
    final raw = token;
    if (raw == null) return const {};
    try {
      final parts = raw.split('.');
      if (parts.length != 3) return const {};
      final payload = jsonDecode(
        utf8.decode(base64Url.decode(base64Url.normalize(parts[1]))),
      );
      final list = (payload as Map)['scopes'];
      return list is List ? list.map((e) => '$e').toSet() : const {};
    } catch (_) {
      return const {};
    }
  }

  /// 管理员 = scopes 含 `*`（与内核 `hasScope` 同一口径）；
  /// 访问令牌还要看签发账号是否全权，这一项由 `/me` 的 `isAdmin` 补上。
  bool get isAdmin => scopes.contains('*') || isAdminFromServer;

  /// 这个账号能不能用同步。
  ///
  /// 权限是按账号发的（`auth_users.scopes`），没给就是没有 —— 界面入口早就按
  /// [appVisibleToCurrentUser] 藏起来了，但后台调度器以前只看「平台支不支持
  /// 同步」，于是这种账号照样每分钟 claim 一次、被服务端 403 打回来。
  /// 这里的口径与内核 `secured('sync:read')` 对齐：管理员等同于全有。
  bool get canSync =>
      isAdmin || scopes.contains('sync:read') || scopes.contains('sync:write');

  /// 拉取当前账号的授权快照。失败不阻断登录：退回 scopes 推导。
  Future<void> refreshAccess() async {
    try {
      final res = await _accessHttp.send(
        'GET',
        Uri.parse('$baseUrl/api/v1/auth/me'),
        headers: authHeaders,
      );
      if (!res.isOk) return;
      _applyAccessData(res.json);
      await _syncCurrentAccountMeta();
    } catch (_) {
      // 老服务端没有这个接口 / 暂时不可达：保持按 scopes 推导
    }
  }

  void _applyAccessData(Object? data) {
    if (data is! Map) return;
    final apps = data['allowedApps'];
    allowedApps = apps is List ? apps.map((e) => '$e').toSet() : null;
    final liveScopes = data['scopes'];
    serverScopes = liveScopes is List
        ? liveScopes.map((e) => '$e').toSet()
        : null;
    isAdminFromServer = data['isAdmin'] == true;
    // 快照变了要通知导航 / 工作台重建，否则新授权的应用入口要等重开客户端才出现。
    accessRevision.value++;
  }

  // ---------------------------------------------------------------------------
  // 登录过的账号列表（多地址 / 多账号切换）
  // ---------------------------------------------------------------------------

  static const String _accountsKey = 'auth.accounts';

  List<SavedAccount> _readSavedAccounts() {
    final raw = SettingsStore.instance.getString(_accountsKey);
    if (raw == null || raw.isEmpty) return <SavedAccount>[];
    try {
      final decoded = jsonDecode(raw);
      if (decoded is! List) return <SavedAccount>[];
      final list = <SavedAccount>[];
      for (final item in decoded) {
        if (item is! Map) continue;
        final entry = SavedAccount.fromJson(Map<String, dynamic>.from(item));
        if (entry.server.isEmpty || entry.username.isEmpty) continue;
        list.add(entry);
      }
      list.sort((a, b) => b.lastLoginAt.compareTo(a.lastLoginAt));
      return list;
    } catch (_) {
      return <SavedAccount>[];
    }
  }

  Future<void> _writeSavedAccounts(List<SavedAccount> list) async {
    list.sort((a, b) => b.lastLoginAt.compareTo(a.lastLoginAt));
    await SettingsStore.instance.setString(
      _accountsKey,
      jsonEncode(list.map((e) => e.toJson()).toList()),
    );
  }

  /// 登录成功过的账号列表：按最近一次登录时间倒序（刚刚登录的排第一）。
  List<SavedAccount> get savedAccounts => _readSavedAccounts();

  String get _currentAccountKey => '$baseUrl|${(username ?? '').trim()}';

  bool isCurrentSavedAccount(SavedAccount a) =>
      a.key == _currentAccountKey && token != null && token!.isNotEmpty;

  /// 登录成功 / 会话恢复时写入列表。
  ///
  /// [touch] = false 用于启动恢复：不改变排序，只补记录和权限元数据。
  Future<void> _rememberCurrentAccount({
    String? password,
    bool clearPassword = false,
    bool touch = true,
  }) async {
    final user = (username ?? '').trim();
    final t = token;
    if (user.isEmpty || t == null || t.isEmpty) return;
    final list = _readSavedAccounts();
    final idx = list.indexWhere((e) => e.key == _currentAccountKey);
    final existing = idx >= 0 ? list[idx] : null;
    final now = DateTime.now().millisecondsSinceEpoch;
    final entry = SavedAccount(
      server: baseUrl,
      username: user,
      token: t,
      password: clearPassword ? null : (password ?? existing?.password),
      expiresAt: expiryOf(t) ?? SettingsStore.instance.getInt('auth.expiresAt'),
      lastLoginAt: touch ? now : (existing?.lastLoginAt ?? now),
      isAdmin: isAdmin,
      scopes: scopes,
      allowedApps: allowedApps,
    );
    if (idx >= 0) {
      list[idx] = entry;
    } else {
      list.add(entry);
    }
    await _writeSavedAccounts(list);
  }

  /// 权限快照刷新后，把当前账号的 isAdmin / scopes / allowedApps 回写列表。
  Future<void> _syncCurrentAccountMeta() async {
    final list = _readSavedAccounts();
    final idx = list.indexWhere((e) => e.key == _currentAccountKey);
    if (idx < 0) return;
    final e = list[idx];
    if (e.isAdmin == isAdmin &&
        setEquals(e.scopes, scopes) &&
        setEquals(e.allowedApps, allowedApps)) {
      return;
    }
    e.isAdmin = isAdmin;
    e.scopes = scopes;
    e.allowedApps = allowedApps;
    await _writeSavedAccounts(list);
  }

  Future<void> _updateAccountByKey(
    String key,
    void Function(SavedAccount account) update,
  ) async {
    final list = _readSavedAccounts();
    final idx = list.indexWhere((e) => e.key == key);
    if (idx < 0) return;
    update(list[idx]);
    await _writeSavedAccounts(list);
  }

  Future<bool> _probeSavedToken() async {
    try {
      final res = await _accessHttp.send(
        'GET',
        Uri.parse('$baseUrl/api/v1/auth/me'),
        headers: authHeaders,
      );
      if (res.statusCode == 401) return false;
      if (res.isOk) _applyAccessData(res.json);
      return true;
    } catch (_) {
      // 网络暂时不可达：保留 token 交给正常请求去报错，不误判成过期
      return true;
    }
  }

  Future<void> _persistLegacyCredentials(SavedAccount a) async {
    await SettingsStore.instance.setString('auth.server', a.server);
    await SettingsStore.instance.setString('auth.username', a.username);
    await SettingsStore.instance.setString('auth.token', a.token);
    await SettingsStore.instance.setInt('auth.expiresAt', a.expiresAt);
    await SettingsStore.instance.setString('auth.password', a.password);
  }

  /// 切换到列表里的某个账号。
  ///
  /// 1. token 仍有效 → 直接换会话，不要求重新输入密码，并把该账号置顶；
  /// 2. token 失效但有记住的密码 → 静默重新登录，成功后同样置顶；
  /// 3. 都不行 → 带上地址和账号跳登录页，登录成功后才会更新记录并置顶。
  Future<AccountSwitchResult> switchAccount(String key) async {
    final list = _readSavedAccounts();
    final idx = list.indexWhere((e) => e.key == key);
    if (idx < 0) return AccountSwitchResult.notFound;
    final target = list[idx];
    if (isCurrentSavedAccount(target)) return AccountSwitchResult.current;

    if (_eventsReady) events.stop();
    if (target.hasUsableToken) {
      configure(target.server);
      token = target.token;
      username = target.username;
      allowedApps = null;
      serverScopes = null;
      isAdminFromServer = target.isAdmin;
      if (await _probeSavedToken()) {
        authState.value = true;
        await _persistLegacyCredentials(target);
        await _rememberCurrentAccount(touch: true, password: target.password);
        await loadServerInfo();
        events.start();
        accessRevision.value++;
        await _reenterAfterSwitch();
        return AccountSwitchResult.switched;
      }
      // token 已被服务端作废：清掉这个 token，再尝试记住的密码 / 登录页。
      // 先不把 authState 置 false，免得有记住密码时闪一下登录页。
      token = null;
      username = null;
      allowedApps = null;
      serverScopes = null;
      isAdminFromServer = false;
    }

    final pwd = target.password ?? '';
    var loggedIn = false;
    if (pwd.isNotEmpty) {
      try {
        configure(target.server);
        await login(target.username, pwd);
        loggedIn = token != null;
      } catch (_) {
        // 密码也失效（改密码 / 账号被锁）：回落到登录页
      }
    }
    if (loggedIn) {
      await _reenterAfterSwitch();
      return AccountSwitchResult.switched;
    }

    await _prepareLoginForAccount(target);
    return AccountSwitchResult.needsLogin;
  }

  /// 切换账号后让整棵界面树重新挂载：各页面 / 列表 / 播放状态不能残留上一个
  /// 账号或另一台服务器的数据。
  ///
  /// 1. 先清掉跨页面共享的进程内缓存 / 单例（[AccountDataReset]）；
  /// 2. 再递增 [accountEpoch]，根页面用 `ValueKey(epoch)` 换掉整个 AppShell，
  ///    这样不需要靠 `authState` 先 false 再 true 的时序技巧，新外壳一定会重建，
  ///    各模块的 State 与请求随之重新初始化。
  Future<void> _reenterAfterSwitch() async {
    if (!authState.value) return;
    AccountDataReset.resetForAccountSwitch();
    accountEpoch.value++;
    AccountDataReset.resumeAfterAccountSwitch();
  }

  Future<void> _prepareLoginForAccount(SavedAccount a) async {
    configure(a.server);
    if (_eventsReady) events.stop();
    token = null;
    username = null;
    allowedApps = null;
    serverScopes = null;
    isAdminFromServer = false;
    await SettingsStore.instance.setString('auth.server', a.server);
    await SettingsStore.instance.setString('auth.username', a.username);
    await SettingsStore.instance.setString('auth.password', a.password);
    await _clearToken();
    AccountDataReset.resetForAccountSwitch();
    accountEpoch.value++;
    authState.value = false;
  }

  /// 登录其他账号：当前账号的记录和 token 留在列表里，带着当前地址预填去登录页。
  Future<void> beginAddAccount() async {
    if (_eventsReady) events.stop();
    token = null;
    username = null;
    allowedApps = null;
    serverScopes = null;
    isAdminFromServer = false;
    await SettingsStore.instance.setString('auth.password', null);
    await _clearToken();
    AccountDataReset.resetForAccountSwitch();
    accountEpoch.value++;
    authState.value = false;
  }

  /// 连接新地址：清掉当前会话并带着新地址去登录页；登录成功后才会进列表。
  Future<void> beginLoginForServer(String url) async {
    final normalized = url.trim().replaceFirst(RegExp(r'/$'), '');
    if (normalized.isEmpty) return;
    if (_eventsReady) events.stop();
    configure(normalized);
    token = null;
    username = null;
    allowedApps = null;
    serverScopes = null;
    isAdminFromServer = false;
    await SettingsStore.instance.setString('auth.server', normalized);
    await SettingsStore.instance.setString('auth.username', null);
    await SettingsStore.instance.setString('auth.password', null);
    await _clearToken();
    AccountDataReset.resetForAccountSwitch();
    accountEpoch.value++;
    authState.value = false;
  }

  /// 从列表移除一条「地址 + 账号」记录。
  Future<void> removeSavedAccount(String key) async {
    final list = _readSavedAccounts();
    final idx = list.indexWhere((e) => e.key == key);
    if (idx < 0) return;
    final isCurrent = list[idx].key == _currentAccountKey && token != null;
    if (isCurrent) await logout();
    final next = _readSavedAccounts()..removeWhere((e) => e.key == key);
    await _writeSavedAccounts(next);
  }

  /// 主动登出：只清当前账号的凭证（记录仍留在列表里，下次点它走登录）。
  Future<void> logout() async {
    final key = _currentAccountKey;
    if (_eventsReady) events.stop();
    token = null;
    username = null;
    allowedApps = null;
    serverScopes = null;
    isAdminFromServer = false;
    authState.value = false;
    await _updateAccountByKey(key, (a) {
      a.token = null;
      a.password = null;
      a.expiresAt = null;
    });
    // 登出只清凭证，不改「自动登录」偏好：下次打开仍应预填账号，用户勾过就继续记住
    await _clearSavedToken();
    AccountDataReset.resetForAccountSwitch();
    accountEpoch.value++;
  }

  Future<void> _clearToken() async {
    await SettingsStore.instance.setString('auth.token', null);
    await SettingsStore.instance.setInt('auth.expiresAt', null);
  }

  Future<void> _clearSavedToken() async {
    await _clearToken();
    await SettingsStore.instance.setString('auth.password', null);
  }

  /// 从 JWT 里读 `exp`（毫秒）；解析失败返回 null（不阻断登录）
  static int? expiryOf(String token) {
    try {
      final parts = token.split('.');
      if (parts.length != 3) return null;
      final payload = jsonDecode(
        utf8.decode(base64Url.decode(base64Url.normalize(parts[1]))),
      );
      final exp = payload is Map ? payload['exp'] : null;
      return exp is int ? exp * 1000 : null;
    } catch (_) {
      return null;
    }
  }
}
