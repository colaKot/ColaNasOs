import 'package:colanas_os/core/lan_detect.dart';
import 'package:flutter_test/flutter_test.dart';

/// 「手机该不该原码直推」的判定口径（2026-12-04 用户定）：
///   - 连着 WiFi（有非蜂窝网卡）；
///   - 到 NAS 的实测速度 ≥ 10 MiB/s；
///   - 两个都满足才直推，否则按用户设的编码与分辨率转码。
///
/// 网段只作参考：mesh 副路由 / AP 隔离 / 域名访问都会让「同 /24」判不出来，
/// 吞吐才是唯一可信的依据。
void main() {
  test('私有网段判定', () {
    expect(isPrivateIPv4('192.168.2.10'), isTrue);
    expect(isPrivateIPv4('10.0.0.5'), isTrue);
    expect(isPrivateIPv4('172.16.3.4'), isTrue);
    expect(isPrivateIPv4('172.31.255.254'), isTrue);
    // 172.32 已经出私有段；公网 / 非法串都不算
    expect(isPrivateIPv4('172.32.0.1'), isFalse);
    expect(isPrivateIPv4('8.8.8.8'), isFalse);
    expect(isPrivateIPv4('nas.example.com'), isFalse);
    expect(isPrivateIPv4(''), isFalse);
  });

  test('/24 同网段', () {
    expect(sameSlash24('192.168.2.10', '192.168.2.199'), isTrue);
    expect(sameSlash24('192.168.2.10', '192.168.3.199'), isFalse);
    expect(sameSlash24('10.1.2.3', '10.1.2.4'), isTrue);
  });

  test('任一地址命中即同网：手机同时挂 VPN 也认 WiFi', () {
    final mine = <String>['10.8.0.6', '192.168.2.37'];
    expect(anySameLan(mine, <String>['192.168.2.199']), isTrue);
    // 服务端只回了公网地址（DDNS 解析出来的）：不当作局域网
    expect(anySameLan(mine, <String>['36.110.1.2']), isFalse);
    // 不同网段
    expect(anySameLan(mine, <String>['192.168.1.199']), isFalse);
    // 一个都没拿到
    expect(anySameLan(const <String>[], <String>['192.168.2.199']), isFalse);
  });

  test('WiFi + 速度达标才直推（进影视时探一次的结果）', () {
    LanDetect.resetForTest(); // 还没探过
    expect(LanDetect.known, isFalse);
    expect(LanDetect.fastLink, isFalse);

    LanDetect.resetForTest(fast: true, mbps: 23);
    expect(LanDetect.fastLink, isTrue);
    expect(LanDetect.mbps, 23);
    expect(LanDetect.onWifi, isTrue);

    // 阈值边界：正好 10 也算达标
    LanDetect.resetForTest(fast: true, mbps: kDirectPlayMBps);
    expect(LanDetect.fastLink, isTrue);

    // 速度不够：老老实实按用户设置转码
    LanDetect.resetForTest(fast: false, mbps: 6.5);
    expect(LanDetect.fastLink, isFalse);

    // 蜂窝上没有 WiFi 网卡：速度再快也不直推
    LanDetect.resetForTest(fast: false, mbps: 30, wifi: false);
    expect(LanDetect.fastLink, isFalse);
    expect(LanDetect.onWifi, isFalse);

    // 测不到速度（老服务端没有测速接口）+ 同一网段：退回网段判定，照样直推
    LanDetect.resetForTest(fast: true, mbps: 0, sameSubnet: true);
    expect(LanDetect.fastLink, isTrue);

    // 既测不到速度、又不在同一网段：不直推
    LanDetect.resetForTest(fast: false, mbps: 0);
    expect(LanDetect.fastLink, isFalse);
  });
}
