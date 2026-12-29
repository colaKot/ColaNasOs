import 'package:flutter/foundation.dart';

/// 歌单曲目变更广播：在任意入口完成「加入歌单 / 移出歌单」后通知仍在内存里的
/// 歌单列表与歌单详情刷新，避免它们继续展示变更前的旧曲目/旧封面。
///
/// 服务层只在请求真正成功且服务端返回 `ok != false` 时触发；监听方自行按
/// [lastChangedListId] 过滤需要刷新的是哪一个歌单。
class MusicPlaylistChangeBus {
  MusicPlaylistChangeBus._();

  static final MusicPlaylistChangeBus instance = MusicPlaylistChangeBus._();

  /// 每次变更递增；ValueNotifier 让普通 widget/controller 无需 GetX 也能监听。
  final ValueNotifier<int> revision = ValueNotifier<int>(0);

  int? _lastChangedListId;
  int? get lastChangedListId => _lastChangedListId;

  void notifyChanged(int listId) {
    _lastChangedListId = listId;
    revision.value = revision.value + 1;
  }
}