import 'dart:io';

/// 本机所有非回环 IPv4（排除蜂窝、虚拟网卡）。
///
/// 蜂窝网卡（`rmnet*` / `ccmni*` / `wwan*`）通常也拿着 10.x 的运营商内网地址，
/// 拿来和家里的 10.x 比 /24 会偶发误判 —— 直接剔除。
Future<List<String>> localIPv4() async {
  final out = <String>[];
  try {
    final list = await NetworkInterface.list(
      type: InternetAddressType.IPv4,
      includeLoopback: false,
    );
    for (final iface in list) {
      if (_isCellular(iface.name)) continue;
      for (final a in iface.addresses) {
        if (a.type == InternetAddressType.IPv4 && !a.isLoopback) {
          out.add(a.address);
        }
      }
    }
  } catch (_) {
    // 拿不到网卡（权限 / 平台限制）：当作「不在局域网」
  }
  return out;
}

bool _isCellular(String name) => RegExp(
  r'^(rmnet|ccmni|pdp|wwan|clat|dummy)',
  caseSensitive: false,
).hasMatch(name);
