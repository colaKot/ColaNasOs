// 桌面端实现：本地环形日志 + UI 卡死看门狗。
//
// 目录：Windows 走 `%LOCALAPPDATA%\com.colanas\ColaNasOs\logs\`（日志属于本机
// 缓存，不该跟着漫游配置走）；其它平台走 `path_provider` 的应用目录。

import 'dart:async';
import 'dart:io';
import 'dart:isolate';

import 'package:path/path.dart' as p;
import 'package:path_provider/path_provider.dart';

Future<Directory> _logDir() async {
  if (Platform.isWindows) {
    final base = Platform.environment['LOCALAPPDATA'];
    if (base != null && base.isNotEmpty) {
      return Directory(p.join(base, 'com.colanas', 'ColaNasOs', 'logs'));
    }
  }
  final support = await getApplicationSupportDirectory();
  return Directory(p.join(support.path, 'logs'));
}

String _stamp(DateTime now) {
  String two(int v) => v.toString().padLeft(2, '0');
  return '${now.year}-${two(now.month)}-${two(now.day)} '
      '${two(now.hour)}:${two(now.minute)}:${two(now.second)}.'
      '${now.millisecond.toString().padLeft(3, '0')}';
}

/// 本地环形日志。
///
/// 写入用**同步** `writeStringSync`：日志量已被 `ClientLogger` 的去重 + 限流
/// 压到每分钟几十条，单行几百字节，实测微秒级；换来的是「进程被杀 / 界面卡死」
/// 时最后几行已经在文件里，而不是躺在没来得及 flush 的缓冲区。
class LocalLog {
  LocalLog._();

  static final LocalLog instance = LocalLog._();

  /// 单个文件上限；超过就改名为 `.1`（旧的 `.1` 直接删掉，只留一代）
  static const int _maxBytes = 1024 * 1024;

  /// 每写这么多行查一次体积，避免每条都 stat
  static const int _checkEvery = 200;

  /// 单条日志 body 上限：`detail` 里的栈可能很长
  static const int _maxBody = 1800;

  RandomAccessFile? _file;
  String _path = '';
  bool _failed = false;
  int _writes = 0;
  String _lastLine = '';

  String get path => _path;

  /// 最后一条日志（看门狗打点会带上它）
  String get lastLine => _lastLine;

  bool get isOpen => _file != null;

  Future<void> install({String app = 'full'}) async {
    if (_file != null || _failed) return;
    try {
      final dir = await _logDir();
      if (!dir.existsSync()) dir.createSync(recursive: true);
      _path = p.join(dir.path, 'client.log');
      _rotateIfOversize(_path);
      _file = File(_path).openSync(mode: FileMode.append);
      write(
        'info',
        '启动 app=$app platform=${Platform.operatingSystem} pid=$pid',
        route: 'local',
      );
    } catch (_) {
      // 日志本身失败绝不能影响客户端启动
      _failed = true;
      _file = null;
    }
  }

  void write(String level, String message, {String? route, String? detail}) {
    final text = _format(level, message, route: route, detail: detail);
    _lastLine = text;
    final file = _file;
    if (file == null) return;
    try {
      file.writeStringSync('$text\n');
      _writes += 1;
      if (_writes % _checkEvery == 0) _maybeRotate();
    } catch (_) {
      // 盘满 / 文件被占用：关掉句柄，本次运行不再写
      _failed = true;
      _file = null;
      try {
        file.closeSync();
      } catch (_) {}
    }
  }

  String _format(
    String level,
    String message, {
    String? route,
    String? detail,
  }) {
    var body = _flatten(message);
    if (detail != null && detail.isNotEmpty) {
      body = '$body | ${_flatten(detail)}';
    }
    if (body.length > _maxBody) body = '${body.substring(0, _maxBody)}…';
    final tag = (route == null || route.isEmpty) ? '' : ' [$route]';
    return '${_stamp(DateTime.now())} '
        '${level.toUpperCase().padRight(5)}$tag $body';
  }

  /// 一条日志一行：栈 / JSON 里的换行压平，grep 时不会断成十几行
  String _flatten(String text) =>
      text.replaceAll('\r', '').replaceAll('\n', ' ⏎ ').trim();

  void _maybeRotate() {
    final file = _file;
    if (file == null) return;
    try {
      if (file.lengthSync() < _maxBytes) return;
      _file = null;
      file.closeSync();
      _rotateIfOversize(_path);
      _file = File(_path).openSync(mode: FileMode.append);
    } catch (_) {
      _failed = true;
      _file = null;
    }
  }

  void _rotateIfOversize(String path) {
    try {
      final current = File(path);
      if (!current.existsSync() || current.lengthSync() < _maxBytes) return;
      final previous = File('$path.1');
      if (previous.existsSync()) previous.deleteSync();
      current.renameSync(previous.path);
    } catch (_) {
      // 改名失败就继续往原文件追加：宁可超一点，也不能丢日志
    }
  }
}

/// UI 卡死看门狗。
///
/// 主 isolate 用 `Timer` 每 1 s 打一次点（带最后一条日志），看门狗跑在
/// **独立 isolate** 的 event loop 上：主 isolate 被同步代码堵住 → 打点停 →
/// 5 s 后判定卡死，写 `hang.log`；主 isolate 恢复后再写一行「恢复（卡死 Ns）」。
///
/// 注意：`Timer` 停表这个判据只覆盖「主线程被同步阻塞」，GPU / 光栅线程卡住
/// 但主线程还在跑的情况抓不到（那种表现为帧率掉到个位数，靠 `perf.frame` 报表看）。
class HangWatchdog {
  HangWatchdog._();

  static final HangWatchdog instance = HangWatchdog._();

  static const Duration _beatEvery = Duration(seconds: 1);
  static const Duration _sampleEvery = Duration(seconds: 1);
  static const Duration _stallAfter = Duration(seconds: 5);

  Isolate? _watcher;
  SendPort? _port;
  Timer? _timer;
  bool _started = false;

  Future<void> install({String app = 'full'}) async {
    if (_started) return;
    if (!(Platform.isWindows || Platform.isMacOS || Platform.isLinux)) return;
    _started = true;
    try {
      final dir = await _logDir();
      if (!dir.existsSync()) dir.createSync(recursive: true);
      final hangPath = p.join(dir.path, 'hang.log');
      final ready = ReceivePort();
      _watcher = await Isolate.spawn(
        _watchLoop,
        <Object?>[
          ready.sendPort,
          hangPath,
          _stallAfter.inMilliseconds,
          _sampleEvery.inMilliseconds,
        ],
        debugName: 'colanas-hang-watchdog',
      );
      final port = await ready.first;
      ready.close();
      if (port is! SendPort) throw StateError('watchdog handshake failed');
      _port = port;
      void beat() => _port?.send(<Object?>[
            LocalLog.instance.lastLine,
          ]);
      beat();
      _timer = Timer.periodic(_beatEvery, (_) => beat());
      LocalLog.instance.write(
        'info',
        '看门狗已就绪 app=$app 阈值=${_stallAfter.inSeconds}s',
        route: 'local',
      );
    } catch (e) {
      // 看门狗起不来不影响客户端；只留一条痕迹
      LocalLog.instance.write('warn', '看门狗启动失败：$e', route: 'local');
      _timer?.cancel();
      _timer = null;
      _watcher?.kill(priority: Isolate.immediate);
      _watcher = null;
      _port = null;
    }
  }
}

/// 看门狗 isolate 主体（顶层函数，不能捕获闭包）。
Future<void> _watchLoop(List<Object?> args) async {
  final reply = args[0] as SendPort;
  final path = args[1] as String;
  final stallMs = args[2] as int;
  final sampleMs = args[3] as int;

  final inbox = ReceivePort();
  reply.send(inbox.sendPort);

  var lastBeat = DateTime.now();
  var lastLog = '';
  var stalled = false;
  var stalledSince = lastBeat;
  var lastReport = lastBeat;

  inbox.listen((message) {
    lastBeat = DateTime.now();
    if (message is List && message.isNotEmpty) {
      lastLog = '${message.first ?? ''}';
    }
    if (stalled) {
      final secs = DateTime.now().difference(stalledSince).inMilliseconds / 1000;
      _appendHang(path, '恢复（卡死 ${secs.toStringAsFixed(1)}s）');
      stalled = false;
    }
  });

  Timer.periodic(Duration(milliseconds: sampleMs), (_) {
    final now = DateTime.now();
    final idle = now.difference(lastBeat);
    if (idle.inMilliseconds < stallMs) return;
    if (!stalled) {
      stalled = true;
      stalledSince = lastBeat;
      lastReport = now;
      _appendHang(
        path,
        'UI 卡死 ≥${stallMs ~/ 1000}s（无心跳 ${idle.inMilliseconds ~/ 1000}s）'
        '，最后一条日志：${lastLog.isEmpty ? '(无)' : lastLog}',
      );
      return;
    }
    // 已经卡了很久：每 30 s 补一行，方便判断是「一直卡」还是「反复卡」
    if (now.difference(lastReport).inSeconds >= 30) {
      lastReport = now;
      _appendHang(
        path,
        '仍卡死 ${idle.inMilliseconds ~/ 1000}s'
        '，最后一条日志：${lastLog.isEmpty ? '(无)' : lastLog}',
      );
    }
  });
}

void _appendHang(String path, String message) {
  try {
    File(path).writeAsStringSync(
      '${_stamp(DateTime.now())} $message\n',
      mode: FileMode.append,
      flush: true,
    );
  } catch (_) {
    // 写不进去就算了，绝不能在看门狗里再抛
  }
}
