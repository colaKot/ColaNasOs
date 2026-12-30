import 'package:flutter/foundation.dart';

import 'ai_bridge_model.dart';

/// Web / 移动端：AI 记忆桥不运行，只给页面一个「仅 PC 客户端可用」的空实现。
class AiBridgeController {
  AiBridgeController._();

  static final AiBridgeController instance = AiBridgeController._();

  final ValueNotifier<AiBridgeState> state = ValueNotifier<AiBridgeState>(
    AiBridgeState.initial,
  );
  final ValueNotifier<List<AiLocalTool>> tools =
      ValueNotifier<List<AiLocalTool>>(const <AiLocalTool>[]);
  final ValueNotifier<bool> busy = ValueNotifier<bool>(false);

  Future<void> init() async {}
  Future<void> setEnabled(bool value) async {}
  Future<void> setRemoteEnabled(bool value) async {}
  Future<void> resetLocalToken() async {}
  Future<void> resetRemoteToken() async {}
  Future<void> refreshTools() async {}
  Future<bool> wireTool(String id) async => false;
  Future<void> wireAll() async {}
  Future<void> unwireAll() async {}
  List<AiBridgeLogEntry> recentLogs() => const <AiBridgeLogEntry>[];
}