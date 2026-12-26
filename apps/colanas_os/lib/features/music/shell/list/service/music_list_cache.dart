/// 歌单第一页的本地缓存（内存 LRU + 磁盘一个键一个文件）。
///
/// 为什么要它：歌单详情以前每次打开都要「新建连接 → 拉 300 条 → 解析 → 首帧」，
/// 退出再进、切走再切回全都从零重来。服务端 SQL 只要 0.1ms、接口 2ms 就返回，
/// 用户等的那几秒全花在这条链路上。这里把第一页的**原始响应 JSON** 留在本地，
/// 点进去先用它画出来（顶部只留一条细进度条），网络回来再静默替换。
///
/// 只缓存：
///   - 歌单（`listId > 0`）的**第一页**；
///   - **没有搜索词**的请求（搜索走 FTS，结果不能拿来当缓存）。
library;

import 'dart:async';

import '../../compat/cola_device_utils.dart';
import 'music_list_cache_store.dart';

/// 列表每页条数：列表只显示名字/歌手/时长，120 条足够铺满任何屏幕。
/// 以前一页 300 条，首帧白白多建 2/3 的 widget、多解析一倍 JSON。
///
/// 放在这里是因为「缓存键」和「预取」必须和详情页用同一个值，否则预取写进去的
/// 键和页面读的键对不上，等于白拉。
class MusicListPageSize {
  const MusicListPageSize._();

  static const int desktop = 120;
  static const int mobile = 80;

  static int get current => DeviceUtils.isMobile ? mobile : desktop;
}

/// 一份缓存下来的列表页。
class CachedListPage {
  const CachedListPage({required this.json, required this.savedAt});

  final Map<String, dynamic> json;
  final DateTime savedAt;

  /// 10 分钟内算新鲜：够撑住"点进点出"，又不会让歌单增删后长时间显示旧数据。
  bool get isFresh =>
      DateTime.now().difference(savedAt) < const Duration(minutes: 10);
}

class MusicListCache {
  MusicListCache._();

  static final MusicListCache instance = MusicListCache._();

  final Map<String, CachedListPage> _mem = <String, CachedListPage>{};
  final Set<String> _loading = <String>{};

  /// 账号代际：切换账号清空缓存时 +1；旧账号还在飞行的请求回来时按它丢弃。
  int _generation = 0;
  int get generation => _generation;

  /// 缓存键：歌单 + 排序 + 每页条数。同一歌单换排序是另一份数据，必须分开。
  static String keyFor({
    required int listId,
    required String sortBy,
    required String sortOrder,
    required int pageSize,
  }) => 'pl-$listId-$sortBy-$sortOrder-$pageSize';

  /// 同步命中（内存）：`onInit` 想「第一帧就画」时用这个。
  CachedListPage? readSync(String key) => _mem[key];

  /// 异步命中：内存没有就读盘（首次打开某歌单时走这里，通常 1~3ms）。
  Future<CachedListPage?> read(String key) async {
    final hit = _mem[key];
    if (hit != null) return hit;
    if (_loading.contains(key)) return null;
    final generation = _generation;
    _loading.add(key);
    try {
      final raw = await musicListCacheStore.load(key);
      if (generation != _generation) return null;
      if (raw == null) return null;
      final page = CachedListPage(json: raw, savedAt: DateTime.now());
      _mem[key] = page;
      return page;
    } catch (_) {
      return null;
    } finally {
      if (generation == _generation) _loading.remove(key);
    }
  }

  /// [generation] 由请求发起方在发请求前捕获；切号清空后迟到的旧响应直接丢弃。
  Future<void> write(
    String key,
    Map<String, dynamic> json, {
    int? generation,
  }) async {
    final startedAt = generation ?? _generation;
    if (startedAt != _generation) return;
    _mem[key] = CachedListPage(json: json, savedAt: DateTime.now());
    try {
      await musicListCacheStore.save(key, json);
      if (startedAt != _generation) {
        // 写盘途中切了账号：把这份迟到的旧数据从磁盘上摘掉。
        unawaited(musicListCacheStore.remove(key));
      }
    } catch (_) {
      /* 写盘失败不影响内存缓存与本次展示 */
    }
  }

  /// 单个键失效（歌单增删改、扫描完成后调用）。
  void invalidate(String key) {
    _mem.remove(key);
    unawaited(musicListCacheStore.remove(key));
  }

  /// 整个歌单的所有键失效（不管当前用的是哪种排序）。
  void invalidateList(int listId) {
    final prefix = 'pl-$listId-';
    final keys = _mem.keys.where((k) => k.startsWith(prefix)).toList();
    for (final key in keys) {
      invalidate(key);
    }
  }

  /// 序列化前的兜底：只接受 Map，防止服务端返回异常形状把磁盘写坏。
  static Map<String, dynamic>? asPageJson(Object? raw) {
    if (raw is Map<String, dynamic>) return raw;
    if (raw is Map) return Map<String, dynamic>.from(raw);
    return null;
  }

  /// 切换账号 / 服务器时清空：不同账号的音乐库内容不能串着用。
  Future<void> clearAll() async {
    _generation += 1;
    _mem.clear();
    _loading.clear();
    try {
      await musicListCacheStore.clear();
    } catch (_) {
      /* 清盘失败不影响内存已清空 */
    }
  }

  /// 调试用：把当前内存里的键数量暴露出来（设置页/日志可读）。
  int get memoryCount => _mem.length;
}
