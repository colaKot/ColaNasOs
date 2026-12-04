import 'package:colanas_os/core/lan_detect.dart';
import 'package:flutter_test/flutter_test.dart';

/// 「手机是否和 NAS 在同一局域网」的判定：这一条判错的代价是「该直连的走了转码」
/// 或者反过来（局域网被降成 1080P），所以口径要能说清楚：
///   - 私有地址才算；公网 / DDNS 一律不算
///   - 只比 /24（拿不到服务端真实掩码，家庭网段就是这个粒度）
///   - 本机地址里只要有一个命中就算（手机同时挂着 VPN 也认 WiFi 那条）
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

  test('未探测时 sameLan 恒 false（调用方回落用户设置）', () {
    LanDetect.resetForTest();
    expect(LanDetect.known, isFalse);
    expect(LanDetect.sameLan, isFalse);
    LanDetect.resetForTest(same: true);
    expect(LanDetect.sameLan, isTrue);
  });
}
