import 'dart:async';

import 'package:flutter/foundation.dart';

import 'lan_detect_io.dart'
    if (dart.library.js_interop) 'lan_detect_web.dart' as impl;
import 'session.dart';

/// IPv4 是不是私有网段（10/8、192.168/16、172.16/12）。
///
/// 只有私有地址之间才谈得上「同一个局域网」：公网地址（DDNS、公司反代）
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
///
/// 拿不到服务端的真实掩码（`NetworkInterface` 不给），所以用 /24 这个最大公约数：
/// 判错的代价只是「该直连的走了转码」或反过来，不会造成播放失败。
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

/// 「现在是不是和 NAS 在同一个局域网」。
///
/// 用途只有一个：**手机在自家 WiFi 上播片时直接原码**，不转码、不降分辨率；
/// 一旦出门（蜂窝 / 别人的 WiFi）就回到用户自己设的编码与分辨率。
///
/// 判定口径：
///   1. 只看移动端（桌面 / Web 不参与，免得把 PC 的既有行为改掉）；
///   2. 本机网卡里的 IPv4（排除蜂窝虚拟网卡）要和服务端地址同 /24；
///   3. 服务端地址是域名（DDNS / `*.local`）时，问一次
///      `/system/lan` 拿它自己的局域网地址来比 —— 家里用公网域名回环访问
///      也能认出「其实就在同一张网里」。
///
/// 结果是**缓存值**：播放器在 `initState` 里同步读，不能等异步探测。
/// 探测只在「点击影视一级菜单」时触发一次（`AppShell._open` → [start]），
/// 播放器不做任何探测 —— 每次开片都探一次既慢又没必要。
class LanDetect {
  LanDetect._();

  static bool _known = false;
  static bool _same = false;
  static DateTime? _at;
  static Future<bool>? _inflight;

  /// 缓存有效期：手动 [probe] 不带 force 时才用它（[start] 每次都是新探一次）
  static const Duration _ttl = Duration(minutes: 5);

  /// 是否已探测过（false 时 [sameLan] 一定是 false，调用方走原设置即可）
  static bool get known => _known;

  /// 是否「移动端 + 同一局域网」。未探测 / 非移动端一律 false。
  static bool get sameLan => _known && _same;

  /// 预热：启动、回到前台、改服务器地址后调用（不等待结果）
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
      return Future<bool>.value(_same);
    }
    return _inflight ??= _run().whenComplete(() => _inflight = null);
  }

  static Future<bool> _run() async {
    try {
      final mine = await impl.localIPv4();
      if (mine.isEmpty) return _set(false);
      final targets = <String>{};
      final host = Uri.tryParse(ApiSession.instance.baseUrl)?.host ?? '';
      // 直连 IP 访问：不用问服务端，本机比一下就够了
      if (isPrivateIPv4(host)) {
        targets.add(host);
      } else if (host.isNotEmpty) {
        targets.addAll(await _serverLanIps());
      }
      return _set(anySameLan(mine, targets));
    } catch (_) {
      return _set(false);
    }
  }

  static bool _set(bool value) {
    _known = true;
    _same = value;
    _at = DateTime.now();
    return value;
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

  @visibleForTesting
  static void resetForTest({bool? same}) {
    _known = same != null;
    _same = same ?? false;
    _at = same == null ? null : DateTime.now();
    _inflight = null;
  }
}
