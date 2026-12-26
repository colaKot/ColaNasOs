/// 歌单列表预取：把「等一次往返」提前到用户点击之前。
///
/// - 桌面 / Web：鼠标停在歌单卡片上 300ms 就去拉第一页；
/// - 移动端：网格里可见的前几张卡片，页面画完就串行预取。
///
/// 预取只是往 [MusicListCache] 里塞第一页，失败静默 —— 点进去照样能正常走网络，
/// 不会因为预取失败而少内容。并发上限 2，避免和正在看的页面抢带宽。
library;

import 'dart:async';

import 'cola_list_api_service.dart';
import 'music_list_cache.dart';

class MusicPlaylistPrefetch {
  const MusicPlaylistPrefetch._();

  static final Set<int> _running = <int>{};
  static final Map<int, DateTime> _recent = <int, DateTime>{};
  static final Map<int, Timer> _hoverTimers = <int, Timer>{};

  /// 「用户正在打开列表」的计数。
  ///
  /// 慢链路上（比如手机走公网域名回家里）一次往返就要几秒，这时候后台预取
  /// 还在占着连接拉 15 KB，用户点进去的那一条就得排在它后面 —— 表现就是
  /// 「明明做了缓存，点进去还是十几秒」。所以用户一旦发起打开/刷新，
  /// 预取立刻让位：不再开新请求，排队中的循环也停下。
  static int _userRequests = 0;

  static bool get isPaused => _userRequests > 0;

  static void enterUserRequest() => _userRequests += 1;

  static void exitUserRequest() {
    if (_userRequests > 0) _userRequests -= 1;
  }

  static String _keyOf(int listId) => MusicListCache.keyFor(
    listId: listId,
    sortBy: 'filename',
    sortOrder: 'asc',
    pageSize: MusicListPageSize.current,
  );

  /// 卡片 hover：去抖 300ms，避免划过去一路狂拉。
  static void scheduleHover(int listId) {
    if (listId <= 0) return;
    _hoverTimers[listId]?.cancel();
    _hoverTimers[listId] = Timer(const Duration(milliseconds: 300), () {
      _hoverTimers.remove(listId);
      unawaited(warm(listId));
    });
  }

  /// 切换账号时清掉预取状态，避免继续用旧账号的歌单 id 预取并写入缓存。
  static void reset() {
    for (final t in _hoverTimers.values) {
      t.cancel();
    }
    _hoverTimers.clear();
    _running.clear();
    _recent.clear();
    _userRequests = 0;
    _lastSig = '';
    _lastSigAt = null;
  }

  static Future<void> warm(int listId) async {
    if (listId <= 0) return;
    // 用户正在打开/刷新列表：让位，别抢这条本来就慢的链路
    if (isPaused) return;
    final key = _keyOf(listId);
    final cached = MusicListCache.instance.readSync(key);
    if (cached != null && cached.isFresh) return;
    if (_running.contains(listId)) return;
    final last = _recent[listId];
    if (last != null && DateTime.now().difference(last) < const Duration(seconds: 5)) {
      return;
    }
    if (_running.length >= 2) return;
    _recent[listId] = DateTime.now();
    _running.add(listId);
    try {
      await MusicListApiService.instance.listPaged(
        page: 1,
        pageSize: MusicListPageSize.current,
        listType: 'playlist',
        listId: listId,
        sortBy: 'filename',
        sortOrder: 'asc',
      );
    } catch (_) {
      /* 预取失败不影响正常打开 */
    } finally {
      _running.remove(listId);
    }
  }

  /// 移动端：列表数据到位后，空闲时预取前 [count] 个歌单。
  ///
  /// 会在 build 里被调用，所以自己做去重：同一批 id、30 秒内只跑一次。
  /// 移动端默认只预热 2 个、且先等 1.2 秒 —— 用户点开第一张卡片的概率很高，
  /// 预取不该在这一刻占住链路。
  static String _lastSig = '';
  static DateTime? _lastSigAt;

  static void warmFirstVisible(List<int> listIds, {int count = 2}) {
    final targets = listIds.where((id) => id > 0).take(count).toList();
    if (targets.isEmpty) return;
    final sig = targets.join(',');
    final now = DateTime.now();
    final lastAt = _lastSigAt;
    if (sig == _lastSig &&
        lastAt != null &&
        now.difference(lastAt) < const Duration(seconds: 30)) {
      return;
    }
    _lastSig = sig;
    _lastSigAt = now;
    unawaited(() async {
      await Future<void>.delayed(const Duration(milliseconds: 1200));
      for (final id in targets) {
        if (isPaused) return; // 用户已经在点了，这一批就不做了
        await warm(id);
      }
    }());
  }
}
