import 'dart:async';

import 'session.dart';

/// 订阅「某个域的扫描完成」事件（蓝图 §56：监控/轮询入库后页面自动刷新）。
///
/// 事件由服务端 `scan.done` 广播，`payload.domain` 区分 photo / video / music / book；
/// 同一轮大量目录扫描会产生多条事件，这里做 400 ms 合并，避免页面连续重载。
///
/// [match] 用来按事件内容过滤：事件流是**全局**的（所有登录账号都会收到），
/// 相册这种按 owner 隔离的域必须只对「自己可见的库」作出反应，
/// 否则别人的库在导入几万张照片时，自己的相册也会跟着一遍遍重载。
///
/// 返回的函数用于取消订阅（页面 `dispose` 时调用）。
void Function() listenScanDone(
  String domain,
  void Function() onDone, {
  Duration throttle = const Duration(milliseconds: 400),
  bool Function(Map<String, dynamic> data)? match,
}) {
  final events = ApiSession.instance.events;
  Timer? timer;

  void handler(String topic, Map<String, dynamic> data) {
    if (topic != 'scan.done') return;
    if ((data['domain'] ?? '') != domain) return;
    if (match != null && !match(data)) return;
    timer?.cancel();
    timer = Timer(throttle, () {
      timer = null;
      onDone();
    });
  }

  events.addListener(handler);
  return () {
    timer?.cancel();
    timer = null;
    events.removeListener(handler);
  };
}

/// 订阅「观看进度被其它端更新」（服务端 `video.progress.updated`，按进度百分比变化节流广播）。
/// 同一账号另一台设备看完/同步离线进度后，首页「继续观看」据此刷新；1.2s 合并多集连播的连续事件。
void Function() listenVideoProgress(
  void Function() onChanged, {
  Duration throttle = const Duration(milliseconds: 1200),
}) {
  final events = ApiSession.instance.events;
  Timer? timer;

  void handler(String topic, Map<String, dynamic> data) {
    if (topic != 'video.progress.updated') return;
    timer?.cancel();
    timer = Timer(throttle, () {
      timer = null;
      onChanged();
    });
  }

  events.addListener(handler);
  return () {
    timer?.cancel();
    timer = null;
    events.removeListener(handler);
  };
}

/// 订阅「SMB 来源上线 / 掉线」（服务端 `video.smb.online`，只在状态**翻转**时发）。
///
/// 离线 SMB 库的内容被服务端过滤掉（列表 / 搜索 / 海报都看不到），探到在线后
/// 由这里触发一次刷新，用户不用手动点「探测」；掉线时同样刷一次，把内容收起来。
/// 做 300 ms 合并：一次心跳可能同时翻转多个来源（一个库连多台机器）。
void Function() listenSmbOnline(
  void Function() onChanged, {
  Duration throttle = const Duration(milliseconds: 300),
}) {
  final events = ApiSession.instance.events;
  Timer? timer;

  void handler(String topic, Map<String, dynamic> data) {
    if (topic != 'video.smb.online') return;
    timer?.cancel();
    timer = Timer(throttle, () {
      timer = null;
      onChanged();
    });
  }

  events.addListener(handler);
  return () {
    timer?.cancel();
    timer = null;
    events.removeListener(handler);
  };
}
