// Web / 没文件系统的平台：本地日志与看门狗都是空实现。
//
// 条件导入保证这个文件**不会**和 `local_log_io.dart` 一起被编译（Web 上没有
// `dart:io`），所以两边定义同名类不会冲突。

/// 本地日志（Web 端不落盘）
class LocalLog {
  LocalLog._();

  static final LocalLog instance = LocalLog._();

  /// 日志文件路径（Web 上恒为空）
  String get path => '';

  /// 最后一条日志（看门狗打点用；Web 上恒为空）
  String get lastLine => '';

  bool get isOpen => false;

  Future<void> install({String app = 'full'}) async {}

  void write(String level, String message, {String? route, String? detail}) {}
}

/// UI 卡死看门狗（Web 端没有独立 isolate，空实现）
class HangWatchdog {
  HangWatchdog._();

  static final HangWatchdog instance = HangWatchdog._();

  Future<void> install({String app = 'full'}) async {}
}
