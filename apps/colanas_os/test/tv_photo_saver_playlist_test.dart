import 'dart:math';

import 'package:colanas_os/features/tv/photo/tv_photo_saver_playlist.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:nas_core/nas_core.dart';

PhotoItem _item(String id, {String kind = 'image'}) => PhotoItem(
  id: id,
  libraryId: 'lib',
  path: '/photos/$id.jpg',
  takenAt: 1700000000,
  size: 1024,
  width: 1600,
  height: 1200,
  mime: 'image/jpeg',
  favorite: false,
  mediaKind: kind,
  durationMs: null,
  liveKind: '',
);

void main() {
  test('reset 过滤视频与重复 id 并洗牌', () {
    final input = <PhotoItem>[
      _item('a'), _item('b'), _item('c'), _item('d'),
      _item('e'), _item('f'), _item('g'), _item('a'),
      _item('v', kind: 'video'),
    ];
    final list = TvSaverPlaylist(random: Random(7))..reset(input);
    expect(list.items.length, 7);
    expect(list.items.any((e) => e.mediaKind == 'video'), isFalse);
    expect(list.items.map((e) => e.id).toSet().length, 7);
    expect(list.items.map((e) => e.id).toList(), isNot(['a', 'b', 'c', 'd', 'e', 'f', 'g']));
    expect(list.current?.id, list.items.first.id);
  });

  test('moveNext 遍历不重复，末尾返回 false 且不移动', () {
    final list = TvSaverPlaylist(random: Random(7))
      ..reset([for (var i = 0; i < 7; i += 1) _item('p$i')]);
    final visited = <String>{list.current!.id};
    while (list.hasNext) {
      expect(list.moveNext(), isTrue);
      expect(visited.add(list.current!.id), isTrue);
    }
    expect(visited.length, 7);
    final lastIndex = list.index;
    expect(list.moveNext(), isFalse);
    expect(list.index, lastIndex);
  });

  test('moveBy 首尾循环', () {
    final list = TvSaverPlaylist(random: Random(7))
      ..reset([_item('a'), _item('b'), _item('c')]);
    final last = list.items.last.id;
    list.moveBy(-1);
    expect(list.current?.id, last);
    list.moveBy(1);
    expect(list.current?.id, list.items.first.id);
    list.moveBy(1);
    expect(list.index, 1);
  });

  test('appendPage 跳过已有 id 和视频并追加新项', () {
    final list = TvSaverPlaylist(random: Random(7))
      ..reset([_item('a'), _item('b')]);
    final added = list.appendPage([
      _item('a'),
      _item('n1'),
      _item('blog', kind: 'video'),
    ]);
    expect(added, 1);
    expect(list.items.map((e) => e.id), contains('n1'));
    expect(list.items.length, 3);
  });

  test('reshuffle 首张不等于上一张且 id 集合不变', () {
    final list = TvSaverPlaylist(random: Random(7))
      ..reset([for (var i = 0; i < 8; i += 1) _item('p$i')]);
    final beforeIds = list.items.map((e) => e.id).toSet();
    while (list.moveNext()) {}
    final last = list.current!.id;
    list.reshuffle();
    expect(list.current?.id, isNot(last));
    expect(list.items.map((e) => e.id).toSet(), beforeIds);
  });
}