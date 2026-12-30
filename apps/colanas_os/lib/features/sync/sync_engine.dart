import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/foundation.dart';
import 'package:nas_core/nas_core.dart';

import '../../core/session.dart';
import 'sync_fs.dart';

/// NAS 端历史版本配置（与服务端 `sync_json.versioning` 同结构）
///
/// 默认关闭：版本是完整拷贝，误开在几 T 的目录上会吃盘。
/// 三道上限谁先到按谁清：份数、天数（0 = 不限）、总量（0 = 不限）。
class SyncVersioningConfig {
  const SyncVersioningConfig({
    this.enabled = false,
    this.keepCount = 10,
    this.keepDays = 30,
    this.maxTotalMB = 5120,
  });

  final bool enabled;
  final int keepCount;
  final int keepDays;
  final int maxTotalMB;

  SyncVersioningConfig copyWith({
    bool? enabled,
    int? keepCount,
    int? keepDays,
    int? maxTotalMB,
  }) => SyncVersioningConfig(
    enabled: enabled ?? this.enabled,
    keepCount: keepCount ?? this.keepCount,
    keepDays: keepDays ?? this.keepDays,
    maxTotalMB: maxTotalMB ?? this.maxTotalMB,
  );

  factory SyncVersioningConfig.fromJson(Map<String, dynamic>? json) {
    final j = json ?? const <String, dynamic>{};
    int intOf(Object? v, int fallback, int min, int max) {
      final n = v is num ? v.toInt() : int.tryParse('$v');
      if (n == null) return fallback;
      return n.clamp(min, max);
    }

    return SyncVersioningConfig(
      enabled: j['enabled'] == true,
      keepCount: intOf(j['keepCount'], 10, 1, 100),
      keepDays: intOf(j['keepDays'], 30, 0, 3650),
      maxTotalMB: intOf(j['maxTotalMB'], 5120, 0, 102400),
    );
  }

  Map<String, dynamic> toJson() => <String, dynamic>{
    'enabled': enabled,
    'keepCount': keepCount,
    'keepDays': keepDays,
    'maxTotalMB': maxTotalMB,
  };
}

/// 任务级策略（与服务端 `sync_json` 同结构）
class SyncTaskConfig {
  const SyncTaskConfig({
    this.realtime = false,
    this.intervalMinutes = 10,
    this.conflictStrategy = 'manual',
    this.deleteExtra = true,
    this.versioning = const SyncVersioningConfig(),
  });

  final bool realtime;
  final int intervalMinutes;

  /// manual（不猜，默认）/ prefer_newer / prefer_local / prefer_remote
  final String conflictStrategy;
  final bool deleteExtra;

  /// NAS 端历史版本
  final SyncVersioningConfig versioning;

  SyncTaskConfig copyWith({
    bool? realtime,
    int? intervalMinutes,
    String? conflictStrategy,
    bool? deleteExtra,
    SyncVersioningConfig? versioning,
  }) => SyncTaskConfig(
    realtime: realtime ?? this.realtime,
    intervalMinutes: intervalMinutes ?? this.intervalMinutes,
    conflictStrategy: conflictStrategy ?? this.conflictStrategy,
    deleteExtra: deleteExtra ?? this.deleteExtra,
    versioning: versioning ?? this.versioning,
  );

  factory SyncTaskConfig.fromJson(Map<String, dynamic>? json) {
    final j = json ?? const <String, dynamic>{};
    final strategy = '${j['conflictStrategy'] ?? 'manual'}';
    final rawInterval = j['intervalMinutes'];
    return SyncTaskConfig(
      realtime: j['realtime'] == true,
      intervalMinutes: rawInterval == null
          ? 10
          : (rawInterval as num).toInt().clamp(0, 1440),
      conflictStrategy:
          const [
            'prefer_newer',
            'prefer_local',
            'prefer_remote',
          ].contains(strategy)
          ? strategy
          : 'manual',
      deleteExtra: j['deleteExtra'] != false,
      versioning: SyncVersioningConfig.fromJson(
        j['versioning'] is Map
            ? Map<String, dynamic>.from(j['versioning'] as Map)
            : null,
      ),
    );
  }

  Map<String, dynamic> toJson() => <String, dynamic>{
    'realtime': realtime,
    'intervalMinutes': intervalMinutes,
    'conflictStrategy': conflictStrategy,
    'deleteExtra': deleteExtra,
    'versioning': versioning.toJson(),
  };
}

/// 同步任务（服务端 `sync_tasks`）
class SyncTask {
  const SyncTask({
    required this.id,
    required this.deviceId,
    required this.deviceName,
    required this.mode,
    required this.status,
    required this.localDir,
    required this.remoteDir,
    required this.include,
    required this.exclude,
    this.includeRemote = const <String>[],
    this.excludeRemote = const <String>[],
    this.filterConfig = const SyncFilterConfig(),
    this.syncConfig = const SyncTaskConfig(),
    required this.createdAt,
    required this.updatedAt,
    this.name = '',
    this.lastRunAt,
    this.lastError,
  });

  final String id;
  final String deviceId;
  final String deviceName;

  /// 任务名；服务端尚未落库时为空，卡片回退显示设备名
  final String name;
  final String mode;
  final String status;
  final String localDir;
  final String remoteDir;

  /// 上传侧（扫本地）规则
  final List<String> include;
  final List<String> exclude;

  /// 下载侧（扫远端）规则；空表示沿用上传侧那份
  final List<String> includeRemote;
  final List<String> excludeRemote;
  final SyncFilterConfig filterConfig;
  final SyncTaskConfig syncConfig;
  final int createdAt;
  final int updatedAt;
  final int? lastRunAt;
  final String? lastError;

  /// 远端扫描实际生效的规则：任务里写了远端规则就用远端那份
  List<String> get effectiveRemoteExclude =>
      excludeRemote.isEmpty && includeRemote.isEmpty ? exclude : excludeRemote;
  List<String> get effectiveRemoteInclude =>
      excludeRemote.isEmpty && includeRemote.isEmpty ? include : includeRemote;

  factory SyncTask.fromJson(Map<String, dynamic> json) => SyncTask(
    id: '${json['id']}',
    deviceId: '${json['deviceId'] ?? ''}',
    deviceName: '${json['deviceName'] ?? ''}',
    name: '${json['name'] ?? ''}',
    mode: '${json['mode'] ?? 'bidirectional'}',
    status: '${json['status'] ?? 'idle'}',
    localDir: '${json['localDir'] ?? ''}',
    remoteDir: '${json['remoteDir'] ?? ''}',
    include: ((json['include'] as List?) ?? const []).map((e) => '$e').toList(),
    exclude: ((json['exclude'] as List?) ?? const []).map((e) => '$e').toList(),
    includeRemote: ((json['includeRemote'] as List?) ?? const [])
        .map((e) => '$e')
        .toList(),
    excludeRemote: ((json['excludeRemote'] as List?) ?? const [])
        .map((e) => '$e')
        .toList(),
    filterConfig: SyncFilterConfig.fromJson(
      (json['filterConfig'] as Map?)?.cast<String, dynamic>(),
    ),
    syncConfig: SyncTaskConfig.fromJson(
      (json['syncConfig'] as Map?)?.cast<String, dynamic>(),
    ),
    createdAt: (json['createdAt'] as num?)?.toInt() ?? 0,
    updatedAt: (json['updatedAt'] as num?)?.toInt() ?? 0,
    lastRunAt: (json['lastRunAt'] as num?)?.toInt(),
    lastError: json['lastError'] == null ? null : '${json['lastError']}',
  );

  Map<String, dynamic> toUpsertBody() => <String, dynamic>{
    'id': id,
    'name': name,
    'deviceId': deviceId,
    'deviceName': deviceName,
    'mode': mode,
    'localDir': localDir,
    'remoteDir': remoteDir,
    'include': include,
    'exclude': exclude,
    'includeRemote': includeRemote,
    'excludeRemote': excludeRemote,
    'filterConfig': filterConfig.toJson(),
    'syncConfig': syncConfig.toJson(),
  };
}

/// 三向比对返回的单个动作
class SyncPlanAction {
  const SyncPlanAction({
    required this.kind,
    required this.path,
    required this.reason,
    this.size = 0,
    this.mtimeMs = 0,
    this.remoteSize = 0,
    this.remoteMtimeMs = 0,
  });

  final String kind;
  final String path;
  final String reason;
  final int size;
  final int mtimeMs;
  final int remoteSize;
  final int remoteMtimeMs;

  factory SyncPlanAction.fromJson(Map<String, dynamic> json) => SyncPlanAction(
    kind: '${json['kind']}',
    path: '${json['path']}',
    reason: '${json['reason'] ?? ''}',
    size: (json['size'] as num?)?.toInt() ?? 0,
    mtimeMs: (json['mtimeMs'] as num?)?.toInt() ?? 0,
    remoteSize: (json['remoteSize'] as num?)?.toInt() ?? 0,
    remoteMtimeMs: (json['remoteMtimeMs'] as num?)?.toInt() ?? 0,
  );
}

/// 同步阶段（scanning → planning → transferring → cleaning → reporting）
class SyncPhase {
  static const scanning = 'scanning';
  static const planning = 'planning';
  static const transferring = 'transferring';
  static const cleaning = 'cleaning';
  static const reporting = 'reporting';
  static const done = 'done';
  static const failed = 'failed';
}

class SyncProgress {
  const SyncProgress({
    this.phase = SyncPhase.scanning,
    this.totalActions = 0,
    this.doneActions = 0,
    this.bytesTotal = 0,
    this.bytesDone = 0,
    this.currentPath = '',
    this.error,
  });

  final String phase;
  final int totalActions;
  final int doneActions;
  final int bytesTotal;
  final int bytesDone;
  final String currentPath;
  final String? error;

  bool get finished => phase == SyncPhase.done || phase == SyncPhase.failed;

  double get percent {
    if (bytesTotal > 0) {
      return (bytesDone / bytesTotal).clamp(0.0, 1.0);
    }
    if (totalActions > 0) {
      return (doneActions / totalActions).clamp(0.0, 1.0);
    }
    return 0;
  }

  SyncProgress copyWith({
    String? phase,
    int? totalActions,
    int? doneActions,
    int? bytesTotal,
    int? bytesDone,
    String? currentPath,
    String? error,
  }) => SyncProgress(
    phase: phase ?? this.phase,
    totalActions: totalActions ?? this.totalActions,
    doneActions: doneActions ?? this.doneActions,
    bytesTotal: bytesTotal ?? this.bytesTotal,
    bytesDone: bytesDone ?? this.bytesDone,
    currentPath: currentPath ?? this.currentPath,
    error: error ?? this.error,
  );
}

class SyncRunResult {
  const SyncRunResult({
    required this.ok,
    this.error,
    this.uploaded = 0,
    this.downloaded = 0,
    this.deleted = 0,
    this.skipped = 0,
    this.conflicts = 0,
    this.failed = 0,
    this.bytes = 0,
    this.errors = const [],
  });

  final bool ok;
  final String? error;
  final int uploaded;
  final int downloaded;
  final int deleted;
  final int skipped;
  final int conflicts;
  final int failed;
  final int bytes;
  final List<String> errors;
}

class _SyncCancelled implements Exception {
  const _SyncCancelled();
}

/// 同步执行引擎（客户端侧）。
///
/// 服务端负责扫远端 + 三向比对 + 记录基线；客户端负责扫描本地、执行上传/下载/删除。
/// 关键约定：上下行都回写 mtime（下载后 `setLastModified`、上传时 `merge.mtimeMs`），
/// 否则下一轮会把「时间戳不同」当成「内容被修改」而重复传输。
class SyncEngine {
  SyncEngine._();

  static final SyncEngine instance = SyncEngine._();

  final SyncFs fs = createSyncFs();

  final Map<String, SyncProgress> _progress = <String, SyncProgress>{};
  final Set<String> _running = <String>{};
  final Set<String> _cancel = <String>{};

  /// 进度变化计数（UI 监听它重建）
  final ValueNotifier<int> revision = ValueNotifier<int>(0);

  bool isRunning(String id) => _running.contains(id);

  /// 切换账号 / 服务器：让还在跑的任务在下一个检查点取消，并清掉旧账号的进度。
  void resetForAccountSwitch() {
    for (final id in _running.toList()) {
      _cancel.add(id);
    }
    _progress.clear();
    revision.value += 1;
  }

  SyncProgress? progressOf(String id) => _progress[id];

  void cancel(String id) {
    if (_running.contains(id)) _cancel.add(id);
  }

  void clearProgress(String id) {
    _progress.remove(id);
    revision.value += 1;
  }

  void _set(String id, SyncProgress value) {
    _progress[id] = value;
    revision.value += 1;
  }

  /// 上报给服务端的错误摘要：契约上限 2000（`ReportBody.error`），
  /// 这里按 1800 截断留余量 —— 20 条失败拼起来很容易超长，
  /// 一旦超了服务端直接 400，整轮结果就丢了（2026-11-04）。
  String _errorText(List<String> errors) {
    if (errors.isEmpty) return '';
    final text = errors.join('; ');
    return text.length <= 1800 ? text : '${text.substring(0, 1800)}…';
  }

  void _throwIfCancelled(String id) {
    if (_cancel.contains(id)) throw const _SyncCancelled();
  }

  Future<SyncRunResult> run(SyncTask task) async {
    if (!fs.canSync) {
      return const SyncRunResult(ok: false, error: 'sync_requires_desktop');
    }
    if (!_running.add(task.id)) {
      return const SyncRunResult(ok: false, error: 'sync_already_running');
    }
    _cancel.remove(task.id);

    var uploaded = 0;
    var downloaded = 0;
    var deleted = 0;
    var skipped = 0;
    var planSkipped = 0;
    var conflicts = 0;
    var failed = 0;
    var bytes = 0;
    final errors = <String>[];
    final applied = <Map<String, dynamic>>[];

    try {
      _set(task.id, const SyncProgress(phase: SyncPhase.scanning));
      final local = await fs.scan(
        task.localDir,
        include: task.include,
        exclude: task.exclude,
        filter: task.filterConfig,
      );
      _throwIfCancelled(task.id);

      _set(
        task.id,
        SyncProgress(phase: SyncPhase.planning, totalActions: local.length),
      );
      final plan = await ApiSession.instance.client.syncPlan(
        body: <String, dynamic>{
          'taskId': task.id,
          'local': [for (final e in local) e.toJson()],
          // 只要「需要执行的动作」：skip 仅由 stats.skip 计数。95k 文件的任务
          // 响应从 13.78MB 降到 <1KB，服务端也不用为 95k 条 skip 造 JSON。
          'omitSkips': true,
        },
      );
      planSkipped = ((plan['stats'] is Map
              ? (plan['stats'] as Map)['skip'] as num?
              : null) ??
              0)
          .toInt();
      final actions = ((plan['actions'] as List?) ?? const [])
          .whereType<Map>()
          .map((e) => SyncPlanAction.fromJson(Map<String, dynamic>.from(e)))
          .toList();

      final bytesTotal =
          (plan['stats'] is Map
              ? ((plan['stats'] as Map)['bytes'] as num?)?.toInt()
              : null) ??
          0;
      final totalActions = actions.length;
      var doneActions = 0;
      var bytesDone = 0;

      void bump(String phase, String currentPath) {
        _set(
          task.id,
          SyncProgress(
            phase: phase,
            totalActions: totalActions,
            doneActions: doneActions,
            bytesTotal: bytesTotal,
            bytesDone: bytesDone,
            currentPath: currentPath,
          ),
        );
      }

      final deleteRemote = <String>[];

      for (final action in actions) {
        _throwIfCancelled(task.id);
        switch (action.kind) {
          case 'upload':
            bump(SyncPhase.transferring, action.path);
            try {
              // 整个上传在「后台搬运」标记下跑：服务端据此把这条传输会话
              // 记成 background，不往传输中心里堆（一次同步上千个文件）。
              final ok = await ColanasTransferScope.runBackground(
                () => _upload(task, action, (delta) {
                  bytesDone += delta;
                  bump(SyncPhase.transferring, action.path);
                }),
              );
              if (ok) {
                uploaded += 1;
                bytes += action.size;
                applied.add({
                  'path': action.path,
                  'kind': 'upload',
                  'ok': true,
                });
              } else {
                skipped += 1;
              }
            } catch (e) {
              failed += 1;
              errors.add('${action.path}: $e');
              applied.add({'path': action.path, 'kind': 'upload', 'ok': false});
            }
            break;
          case 'download':
            bump(SyncPhase.transferring, action.path);
            try {
              await _download(task, action, (received) {
                bytesDone += received;
                bump(SyncPhase.transferring, action.path);
              });
              downloaded += 1;
              bytes += action.remoteSize;
              applied.add({
                'path': action.path,
                'kind': 'download',
                'ok': true,
              });
            } catch (e) {
              if (_isCancel(e)) rethrow;
              failed += 1;
              errors.add('${action.path}: $e');
              applied.add({
                'path': action.path,
                'kind': 'download',
                'ok': false,
              });
            }
            break;
          case 'deleteLocal':
            bump(SyncPhase.cleaning, action.path);
            try {
              await fs.deleteLocal(_localPath(task, action.path));
              deleted += 1;
              applied.add({
                'path': action.path,
                'kind': 'deleteLocal',
                'ok': true,
              });
            } catch (e) {
              failed += 1;
              errors.add('${action.path}: $e');
            }
            break;
          case 'deleteRemote':
            deleteRemote.add(action.path);
            break;
          case 'conflict':
            conflicts += 1;
            applied.add({'path': action.path, 'kind': 'conflict', 'ok': false});
            break;
          case 'skip':
            // skip 数量走 stats.skip → 上报的 skipped 字段，不再逐条塞 applied
            break;
          default:
            break;
        }
        doneActions += 1;
      }

      if (deleteRemote.isNotEmpty) {
        bump(SyncPhase.cleaning, '');
        // 分批发：一次把上万条路径塞进一个请求，body 会撞上限被服务端直接断连
        // （客户端只看到 Write failed 10053）。分批还能让单批失败不连累其余。
        const chunkSize = 500;
        for (var i = 0; i < deleteRemote.length; i += chunkSize) {
          final end = i + chunkSize > deleteRemote.length
              ? deleteRemote.length
              : i + chunkSize;
          final part = deleteRemote.sublist(i, end);
          // 删除是幂等的：服务端可能已经删完，只是响应写回时连接被断
          // （客户端只看到 Write failed 10053），重试一次就能确认，避免
          // 「文件其实删掉了，任务卡片却一直挂着出错」。
          var batchOk = false;
          Object? lastErr;
          for (var attempt = 0; attempt < 2 && !batchOk; attempt += 1) {
            try {
              final res = await ApiSession.instance.client.syncDeleteRemote(
                body: <String, dynamic>{'taskId': task.id, 'paths': part},
              );
              final removed = (res['removed'] as num?)?.toInt() ?? 0;
              deleted += removed;
              for (final rel in part) {
                applied.add({'path': rel, 'kind': 'deleteRemote', 'ok': true});
              }
              batchOk = true;
            } catch (e) {
              lastErr = e;
            }
          }
          if (!batchOk) {
            failed += part.length;
            errors.add('deleteRemote: $lastErr');
          }
          doneActions += part.length;
        }
      }

      _set(
        task.id,
        SyncProgress(
          phase: SyncPhase.reporting,
          totalActions: doneActions,
          doneActions: doneActions,
          bytesTotal: bytesTotal,
          bytesDone: bytesDone,
        ),
      );
      final status = failed > 0
          ? 'failed'
          : conflicts > 0
          ? 'partial'
          : 'done';
      try {
        await ApiSession.instance.client.syncReport(
          body: <String, dynamic>{
            'taskId': task.id,
            'applied': applied,
            'skipped': skipped + planSkipped,
            'bytes': bytes,
            'status': status,
            if (errors.isNotEmpty) 'error': _errorText(errors),
          },
        );
      } catch (e) {
        // 回写失败不改变本轮结果：文件已经同步完了，下一轮还能重算
        errors.add('report: $e');
      }

      _set(
        task.id,
        SyncProgress(
          phase: SyncPhase.done,
          totalActions: doneActions,
          doneActions: doneActions,
          bytesTotal: bytesTotal,
          bytesDone: bytesDone,
        ),
      );

      return SyncRunResult(
        ok: failed == 0,
        uploaded: uploaded,
        downloaded: downloaded,
        deleted: deleted,
        skipped: skipped + planSkipped,
        conflicts: conflicts,
        failed: failed,
        bytes: bytes,
        errors: errors,
      );
    } catch (e) {
      final cancelled = _isCancel(e);
      final message = cancelled ? 'sync_cancelled' : '$e';
      _set(task.id, SyncProgress(phase: SyncPhase.failed, error: message));
      try {
        await ApiSession.instance.client.syncReport(
          body: <String, dynamic>{
            'taskId': task.id,
            'applied': applied,
            'skipped': skipped + planSkipped,
            'bytes': bytes,
            'status': 'failed',
            'error': _errorText([message]),
          },
        );
      } catch (e) {
        // 上报失败必须留痕：以前这里是 catch (_) {}，服务端 400（error 超长）
        // 被吞掉，结果「同步失败了但记录里什么都没有、任务卡在 running」。
        debugPrint('[sync] report failed: $e');
        errors.add('report: $e');
      }
      return SyncRunResult(
        ok: false,
        error: message,
        uploaded: uploaded,
        downloaded: downloaded,
        deleted: deleted,
        skipped: skipped + planSkipped,
        conflicts: conflicts,
        failed: failed + 1,
        bytes: bytes,
        errors: errors,
      );
    } finally {
      _running.remove(task.id);
      _cancel.remove(task.id);
      revision.value += 1;
    }
  }

  /// 上传一个文件：秒传预检 → 分片 → 合并（带 mtime 对齐）。
  /// 返回 false 表示服务端已有同尺寸文件（本轮跳过，不算失败）。
  Future<bool> _upload(
    SyncTask task,
    SyncPlanAction action,
    void Function(int delta) onProgress,
  ) async {
    final client = ApiSession.instance.client;
    final remoteRel = joinPosix([task.remoteDir, action.path]);
    final localPath = _localPath(task, action.path);

    // plan 里的 size 可能已经过期：构建产物 / 素材在扫描之后被重写，
    // 按旧尺寸分片会让服务端 merge 时对不上（422 size mismatch，实测
    // `sheet-1.png` 计划 1473909 实际 1434599）。传之前重新取一次真实大小。
    var size = action.size;
    try {
      final actual = await fs.sizeOf(localPath);
      if (actual != size) size = actual;
    } catch (_) {
      // 拿不到就按 plan 的值传，失败由下一轮重试
    }

    final check = await client.filesCheck(
      body: FilesCheckBody(path: remoteRel, size: size),
    );
    if (check.exists) return false;

    // 断点续传：服务端会返回已落盘的分片下标，别再重传一遍
    // （以前每次都从第 0 片开始，一个 1.4 MB 的图传一半断了也要从头来）
    final already = check.uploaded.toSet();
    final chunkSize = math.max(1, check.chunkSize);
    final total = size == 0
        ? 0
        : math.max(1, (size + chunkSize - 1) ~/ chunkSize);
    for (var i = 0; i < total; i += 1) {
      _throwIfCancelled(task.id);
      final start = i * chunkSize;
      final end = math.min(size, start + chunkSize);
      final len = end - start;
      if (len <= 0) continue;
      if (already.contains(i)) {
        // 这一片上次已经传完（服务端 merge 前会校验齐全）
        onProgress(len);
        continue;
      }
      final bytes = await fs.readChunk(localPath, start, end);
      await client.filesChunk(
        path: remoteRel,
        index: i,
        total: total,
        body: bytes,
      );
      onProgress(bytes.length);
    }

    await client.filesMerge(
      body: FilesMergeBody(
        path: remoteRel,
        total: total,
        size: size,
        mtimeMs: action.mtimeMs.toDouble(),
      ),
    );
    return true;
  }

  Future<void> _download(
    SyncTask task,
    SyncPlanAction action,
    void Function(int received) onProgress,
  ) async {
    final remoteRel = joinPosix([task.remoteDir, action.path]);
    final token = ApiSession.instance.token ?? '';
    final uri = Uri.parse(
      '${ApiSession.instance.baseUrl}/api/v1/files/download',
    ).replace(queryParameters: {'path': remoteRel});
    // 公网反代/隧道在大量小文件连续下载时偶发 502 或 TLS 握手中断；
    // 每个文件重试 3 次，避免整轮同步因为个别瞬时错误收尾成 failed。
    const maxAttempts = 3;
    for (var attempt = 1; ; attempt += 1) {
      try {
        await fs.download(
          uri: uri,
          // 标成后台搬运：同步一次上千个文件，不能把「传输记录」里用户自己的下载淹掉
          // （2026-12-18 实测这里缺 header，72k 条同步下载失败记录全落到 user 桶里）
          headers: {
            'authorization': 'Bearer $token',
            'accept': '*/*',
            'x-colanas-transfer-scope': 'background',
          },
          localPath: _localPath(task, action.path),
          mtimeMs: action.remoteMtimeMs,
          onProgress: onProgress,
          cancelled: () => _cancel.contains(task.id),
        );
        return;
      } catch (e) {
        if (_isCancel(e) ||
            attempt >= maxAttempts ||
            !_isTransientDownloadError(e)) {
          rethrow;
        }
        await Future<void>.delayed(Duration(milliseconds: 300 * attempt));
      }
    }
  }

  bool _isTransientDownloadError(Object e) {
    final s = '$e';
    if (s.contains('HTTP 4')) {
      return s.contains('HTTP 408') || s.contains('HTTP 429');
    }
    return s.contains('HandshakeException') ||
        s.contains('Connection terminated') ||
        s.contains('Connection closed') ||
        s.contains('Connection reset') ||
        s.contains('HTTP 502') ||
        s.contains('HTTP 503') ||
        s.contains('HTTP 504') ||
        s.contains('SocketException') ||
        s.contains('TimeoutException') ||
        s.contains('Failed host lookup');
  }

  String _localPath(SyncTask task, String rel) =>
      '${task.localDir.replaceAll(RegExp(r'[/\\\\]+$'), '')}/$rel';

  bool _isCancel(Object e) =>
      e is _SyncCancelled || e.toString().toLowerCase().contains('cancel');
}
