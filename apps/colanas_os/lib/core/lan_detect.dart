import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:http/http.dart' as http;

import 'lan_detect_io.dart'
    if (dart.library.js_interop) 'lan_detect_web.dart' as impl;
import 'session.dart';

/// IPv4 是不是私有网段（10/8、192.168/16、172.16/12）。
///
/// 私有地址之间才谈得上「同一个局域网」：公网地址（DDNS、公司反代）
/// 说明流量要绕出去，就算物理上在同一栋楼也不该按局域网对待。
bool isPrivateIPv4(String ip) {
  final m = RegExp(r'^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$').firstMatch(ip);
  if (m == null) return false;
  final a = int.parse(m.group(1)!);
  final b = int.parse(m.group(2)!);
  if (a == 10) return true;
  if (a == 192 && b == 168) return true;
  if (a == 172 && b >= 16 && b <= 31) return true;
  return false;
}

/// 两个 IPv4 是否在同一个 /24（家庭 / 小办公室最常用的掩码）。
bool sameSlash24(String a, String b) {
  final x = a.split('.');
  final y = b.split('.');
  if (x.length != 4 || y.length != 4) return false;
  return x[0] == y[0] && x[1] == y[1] && x[2] == y[2];
}

/// 本机地址里有没有和任一目标地址同 /24 的（目标只认私有地址）。
bool anySameLan(Iterable<String> mine, Iterable<String> targets) {
  for (final t in targets) {
    if (!isPrivateIPv4(t)) continue;
    for (final m in mine) {
      if (isPrivateIPv4(m) && sameSlash24(m, t)) return true;
    }
  }
  return false;
}

/// 直连播放的门槛：到服务端 **10 MiB/s**（约 84 Mbps）以上才算高速链路。
///
/// 用户口径（2026-12-04）：「wifi 下、速度大于 10MB 就默认原码直连」。
/// 普通 4K 原盘码率 60~100 Mbps，低于这条线的直连大概率要缓冲，不如老实转码。
const double kDirectPlayMBps = 10;

/// 该不该「原码直推」：移动端 + 连着 WiFi + 到 NAS 的**实测速度**达标。
///
/// 为什么用实测速度而不是只看网段：同网段也可能判不出来 —— mesh 副路由不在
/// 同一个 /24、AP 隔离、服务端地址填的是域名。量到 NAS 的吞吐才是
/// 「这条链路扛不扛得住原片」的真凭据。
///
/// 结果缓存，播放器 `initState` 同步读；探测只在点「影视」一级菜单时做一次。
class LanDetect {
  LanDetect._();

  static bool _known = false;
  static bool _wifi = false;
  static bool _sameSubnet = false;
  static double _mbps = 0;
  static DateTime? _at;
  static Future<bool>? _inflight;
  static int _generation = 0;

  /// 切换账号 / 服务器：探测结果是按旧服务器地址测的，不能带到新服务器；
  /// 还在飞行的旧探测也按代际丢弃。
  static void reset() {
    _generation += 1;
    _known = false;
    _wifi = false;
    _sameSubnet = false;
    _mbps = 0;
    _at = null;
    _inflight = null;
  }

  /// 缓存有效期：手动 [probe] 不带 force 时才用它（[start] 每次都是新探一次）
  static const Duration _ttl = Duration(minutes: 5);

  /// 测速读到这么多字节或超时就停（慢链路不白等、不白烧流量）
  static const int _speedBudgetBytes = 12 * 1024 * 1024;
  static const Duration _speedBudget = Duration(milliseconds: 2500);

  static bool get known => _known;

  /// 是否连着 WiFi / 有线（有非蜂窝网卡）
  static bool get onWifi => _known && _wifi;

  /// 和服务端是否同一 /24（只作参考，不作直连依据）
  static bool get sameSubnet => _known && _sameSubnet;

  /// 到服务端的实测吞吐（MiB/s）
  static double get mbps => _known ? _mbps : 0;

  /// 播放器读这个：移动端 + WiFi + 速度达标 → 原码直推
  ///
  /// 测不到速度（服务端还是老版本、没有 `/system/speed`）时**退回网段判定**：
  /// 同一 /24 说明就在一张网里，先按局域网对待；等内核升上来自然走速度口径。
  static bool get fastLink {
    if (!_known || !_wifi) return false;
    if (_mbps >= kDirectPlayMBps) return true;
    return _mbps <= 0 && _sameSubnet;
  }

  /// 预热：进影视时调用（不等待结果）
  static void start() {
    if (kIsWeb || !_isMobile) return;
    unawaited(probe(force: true));
  }

  static bool get _isMobile =>
      defaultTargetPlatform == TargetPlatform.android ||
      defaultTargetPlatform == TargetPlatform.iOS;

  static Future<bool> probe({bool force = false}) {
    if (kIsWeb || !_isMobile) return Future<bool>.value(false);
    final at = _at;
    if (!force &&
        _known &&
        at != null &&
        DateTime.now().difference(at) < _ttl) {
      return Future<bool>.value(fastLink);
    }
    return _inflight ??= _run().whenComplete(() => _inflight = null);
  }

  static Future<bool> _run() async {
    final generation = _generation;
    try {
      final mine = await impl.localIPv4();
      if (generation != _generation) return false;
      // 没有非蜂窝网卡 = 在蜂窝上：直接否掉，不算速（省流量）
      if (mine.isEmpty) {
        _wifi = false;
        _sameSubnet = false;
        _mbps = 0;
        return _set(false);
      }
      _wifi = true;

      final host = Uri.tryParse(ApiSession.instance.baseUrl)?.host ?? '';
      var targets = const <String>[];
      if (isPrivateIPv4(host)) {
        targets = <String>[host];
      } else if (host.isNotEmpty) {
        targets = await _serverLanIps();
        if (generation != _generation) return false;
      }
      _sameSubnet = anySameLan(mine, targets);

      final mbps = await _measureMBps();
      if (generation != _generation) return false;
      _mbps = mbps;
      return _set(fastLink);
    } catch (_) {
      if (generation != _generation) return false;
      return _set(false);
    }
  }

  static bool _set(bool value) {
    _known = true;
    _at = DateTime.now();
    return value;
  }

  /// 到服务端实测吞吐（MiB/s）。
  ///
  /// 用 `package:http` 的流式响应，读够预算就断开；不走 generated client
  /// （那个必须把整个响应体读完才返回，慢链路上会一直等）。
  static Future<double> _measureMBps() async {
    final base = ApiSession.instance.baseUrl.trim().replaceAll(RegExp(r'/+$'), '');
    if (base.isEmpty) return 0;
    final token = ApiSession.instance.token;
    final client = http.Client();
    final watch = Stopwatch()..start();
    var received = 0;
    try {
      final req = http.Request(
        'GET',
        Uri.parse('$base/api/v1/system/speed?bytes=$_speedBudgetBytes'),
      );
      if (token != null && token.isNotEmpty) {
        req.headers['authorization'] = 'Bearer $token';
      }
      final res = await client.send(req).timeout(const Duration(seconds: 6));
      if (res.statusCode != 200) return 0;
      await for (final chunk in res.stream) {
        received += chunk.length;
        if (received >= _speedBudgetBytes || watch.elapsed >= _speedBudget) {
          break;
        }
      }
    } catch (_) {
      // 超时 / 断流：按已收到的字节算（弱网就是这个结果）
    } finally {
      watch.stop();
      client.close();
    }
    if (received < 256 * 1024 || watch.elapsedMilliseconds <= 0) return 0;
    return received / 1024 / 1024 / (watch.elapsedMilliseconds / 1000);
  }

  /// 用**正在播放的那个直链**量一次实际速度（Range 请求，读够就断）。
  ///
  /// 比 `/system/speed` 更可信：走的是真实的取流路径（鉴权、转发、SMB 回源都在里面），
  /// 也不要求服务端是新版本。判完把结果写进缓存，后续播放不用再量。
  static Future<double> measureUrl(String url, {int bytes = 4 * 1024 * 1024}) async {
    if (kIsWeb || !_isMobile || url.isEmpty) return 0;
    final generation = _generation;
    final client = http.Client();
    final watch = Stopwatch()..start();
    var received = 0;
    try {
      final req = http.Request('GET', Uri.parse(url));
      req.headers['range'] = 'bytes=0-${bytes - 1}';
      final res = await client.send(req).timeout(const Duration(seconds: 5));
      if (res.statusCode != 200 && res.statusCode != 206) return 0;
      await for (final chunk in res.stream) {
        received += chunk.length;
        if (received >= bytes || watch.elapsed >= _speedBudget) break;
      }
    } catch (_) {
      // 断流按已收到的算
    } finally {
      watch.stop();
      client.close();
    }
    if (received < 512 * 1024 || watch.elapsedMilliseconds <= 0) return 0;
    final mbps = received / 1024 / 1024 / (watch.elapsedMilliseconds / 1000);
    // 切号后才量完的旧链接结果不能覆盖新账号的探测缓存。
    if (generation != _generation) return 0;
    // 量到了就覆盖缓存：这条链路比之前的判断更权威
    _wifi = true;
    _mbps = mbps;
    _known = true;
    _at = DateTime.now();
    return mbps;
  }

  /// 服务端自己的局域网地址（老服务端没有这个接口时静默返回空）
  static Future<List<String>> _serverLanIps() async {
    try {
      final client = ApiSession.instance.client;
      final token = ApiSession.instance.token;
      final res = await client.transport.send(
        'GET',
        Uri.parse('${client.baseUrl}/api/v1/system/lan'),
        headers: <String, String>{
          if (token != null && token.isNotEmpty) 'authorization': 'Bearer $token',
        },
      );
      final data = res.json;
      if (data is Map && data['ips'] is List) {
        return (data['ips'] as List).map((e) => '$e').toList();
      }
    } catch (_) {
      // 老版本服务端 / 权限不足：退回「按 baseUrl 判断」那条路
    }
    return const <String>[];
  }

  /// 测试用：直接摆好状态（`fast = null` 表示「还没探过」）
  @visibleForTesting
  static void resetForTest({
    bool? fast,
    double mbps = 0,
    bool wifi = true,
    bool sameSubnet = false,
  }) {
    _known = fast != null;
    _wifi = fast != null && wifi;
    _sameSubnet = fast != null && sameSubnet;
    _mbps = fast == null ? 0 : mbps;
    _at = fast == null ? null : DateTime.now();
    _inflight = null;
  }
}
