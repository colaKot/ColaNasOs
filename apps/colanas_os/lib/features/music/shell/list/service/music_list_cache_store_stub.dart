/// Web 端的歌单列表缓存后端：只留在内存里。
///
/// Web 每次刷新页面都会重开，落 localStorage 也能省一次往返，但本地服务端就在
/// 同一台机器上（1~2ms 往返），省下来的收益远不如多一套存储的生命周期管理，
/// 这里就不做持久化了。
class MusicListCacheStore {
  MusicListCacheStore._();

  static final MusicListCacheStore instance = MusicListCacheStore._();

  final Map<String, Map<String, dynamic>> _mem = <String, Map<String, dynamic>>{};

  Future<Map<String, dynamic>?> load(String key) async => _mem[key];

  Future<void> save(String key, Map<String, dynamic> json) async {
    _mem[key] = json;
  }

  Future<void> remove(String key) async {
    _mem.remove(key);
  }

  Future<void> clear() async => _mem.clear();

  Future<void> prune() async {}
}

final MusicListCacheStore musicListCacheStore = MusicListCacheStore.instance;
