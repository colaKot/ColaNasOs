import 'dart:collection';
import 'dart:math';

import 'package:nas_core/nas_core.dart';

/// 屏保播放列表（纯 Dart，可单测）：随机洗牌、同轮去重、分页追加、整轮重洗。
///
/// - [reset] 用第一页初始化并洗牌，首张避开上一轮最后一张（>1 张时）；
/// - [moveNext] 到末尾返回 false（不自动重洗，由页面决定续拉还是重洗）；
/// - [appendPage] 跳过已有 id（同轮）与视频，洗牌后追加到尾部；
/// - [reshuffle] 保留全部已加载照片，重新打乱并回到第一张。
class TvSaverPlaylist {
  TvSaverPlaylist({Random? random}) : _rng = random ?? Random();

  final Random _rng;
  final List<PhotoItem> _items = <PhotoItem>[];
  final Set<String> _cycleSeen = <String>{};
  String? _lastPlayedId;
  int _index = -1;

  List<PhotoItem> get items => UnmodifiableListView<PhotoItem>(_items);
  int get index => _index;
  bool get isEmpty => _items.isEmpty;
  bool get hasNext => _index >= 0 && _index + 1 < _items.length;

  PhotoItem? get current {
    if (_index < 0 || _index >= _items.length) return null;
    return _items[_index];
  }

  static bool _usable(PhotoItem item) => item.mediaKind != 'video';

  static void _avoidFirstRepeat(List<PhotoItem> list, String? avoidId) {
    if (list.length <= 1 || avoidId == null || list.first.id != avoidId) return;
    final tmp = list[0];
    list[0] = list[1];
    list[1] = tmp;
  }

  void reset(List<PhotoItem> firstPage) {
    _items.clear();
    _cycleSeen.clear();
    final seen = <String>{};
    final fresh = <PhotoItem>[];
    for (final item in firstPage) {
      if (!_usable(item)) continue;
      if (!seen.add(item.id)) continue;
      fresh.add(item);
    }
    fresh.shuffle(_rng);
    _avoidFirstRepeat(fresh, _lastPlayedId);
    _items.addAll(fresh);
    _cycleSeen.addAll(_items.map((e) => e.id));
    _index = _items.isEmpty ? -1 : 0;
    _lastPlayedId = current?.id;
  }

  int appendPage(List<PhotoItem> page) {
    final fresh = <PhotoItem>[];
    final seen = <String>{..._cycleSeen};
    for (final item in page) {
      if (!_usable(item)) continue;
      if (!seen.add(item.id)) continue;
      fresh.add(item);
    }
    if (fresh.isEmpty) return 0;
    fresh.shuffle(_rng);
    if (_items.isEmpty) {
      _avoidFirstRepeat(fresh, _lastPlayedId);
    }
    _items.addAll(fresh);
    _cycleSeen.addAll(fresh.map((e) => e.id));
    if (_index < 0) {
      _index = 0;
      _lastPlayedId = current?.id;
    }
    return fresh.length;
  }

  /// 前进一张；已在末尾返回 false 且不改 index。
  bool moveNext() {
    if (!hasNext) return false;
    _index += 1;
    _lastPlayedId = current?.id;
    return true;
  }

  /// 上一张；在第一张时回尾。空列表无操作。
  void movePrev() {
    if (_items.isEmpty) return;
    _index = _index <= 0 ? _items.length - 1 : _index - 1;
    _lastPlayedId = current?.id;
  }

  /// 按 ±1 移动并在首尾循环（手动键使用）。
  void moveBy(int delta) {
    if (_items.isEmpty) return;
    var next = _index + delta;
    while (next < 0) {
      next += _items.length;
    }
    _index = next % _items.length;
    _lastPlayedId = current?.id;
  }

  /// 保留全部照片重新洗牌，回到第一张，避免和上一张连着重复。
  void reshuffle() {
    if (_items.isEmpty) return;
    _lastPlayedId = current?.id;
    _items.shuffle(_rng);
    _avoidFirstRepeat(_items, _lastPlayedId);
    _index = 0;
    _cycleSeen
      ..clear()
      ..addAll(_items.map((e) => e.id));
    _lastPlayedId = current?.id;
  }
}