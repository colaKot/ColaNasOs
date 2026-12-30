/// AI 记忆桥（PC 客户端侧，纯数据模型；不依赖 dart:io，Web/移动端也能引用）。
library;

class AiBridgeState {
  const AiBridgeState({
    required this.supported,
    required this.enabled,
    required this.running,
    required this.remoteEnabled,
    required this.port,
    required this.localToken,
    required this.remoteToken,
    required this.lanIps,
    this.error,
  });

  /// 只有桌面端（dart:io）才支持桥
  final bool supported;
  final bool enabled;
  final bool running;
  final bool remoteEnabled;
  final int port;
  final String localToken;
  final String remoteToken;
  final List<String> lanIps;
  final String? error;

  static const AiBridgeState initial = AiBridgeState(
    supported: false,
    enabled: true,
    running: false,
    remoteEnabled: false,
    port: 0,
    localToken: '',
    remoteToken: '',
    lanIps: <String>[],
  );

  String get localUrl => port == 0 ? '' : 'http://127.0.0.1:$port/mcp';

  List<String> get remoteUrls =>
      port == 0 ? const <String>[] : lanIps.map((ip) => 'http://$ip:$port/mcp').toList(growable: false);

  AiBridgeState copyWith({
    bool? supported,
    bool? enabled,
    bool? running,
    bool? remoteEnabled,
    int? port,
    String? localToken,
    String? remoteToken,
    List<String>? lanIps,
    String? error,
    bool clearError = false,
  }) {
    return AiBridgeState(
      supported: supported ?? this.supported,
      enabled: enabled ?? this.enabled,
      running: running ?? this.running,
      remoteEnabled: remoteEnabled ?? this.remoteEnabled,
      port: port ?? this.port,
      localToken: localToken ?? this.localToken,
      remoteToken: remoteToken ?? this.remoteToken,
      lanIps: lanIps ?? this.lanIps,
      error: clearError ? null : (error ?? this.error),
    );
  }
}

class AiLocalTool {
  const AiLocalTool({
    required this.id,
    required this.name,
    required this.installed,
    required this.wired,
  });

  final String id;
  final String name;
  final bool installed;
  final bool wired;
}

class AiBridgeLogEntry {
  const AiBridgeLogEntry({
    required this.at,
    required this.method,
    required this.path,
    required this.status,
    required this.ms,
  });

  final DateTime at;
  final String method;
  final String path;
  final int status;
  final int ms;
}