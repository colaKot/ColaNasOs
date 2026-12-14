import 'package:colanas_os/features/photo/journey_player.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:nas_core/nas_core.dart';

/// 回放控制器：只测「不崩 + 边界对 + 帧轴口径」，动画节奏不进单测。
///
/// 两条必须盯住的：
/// 1. `journeySpanSeconds`：原来写 `clamp(1, 1 << 40)`，**Web 上 `1 << 40` 是 0**
///    （DDC / dart2js 位移 ≥ 32 直接给 0），`clamp(1, 0)` 抛 `ArgumentError`，
///    点进回放页整页崩；VM 上又是对的，所以只有真机 Web 才暴露。
/// 2. 帧轴：进度 = 第几帧，不再等于「行程时间」。用户反馈的「有的停很久、有的来不及看」
///    就是按时间取帧造成的，这里把口径钉死。
PhotoJourneyTripDetail detailOf({required int startAt, required int endAt}) {
  return PhotoJourneyTripDetail(
    trip: PhotoJourneyTripSummary(
      id: 't1',
      title: 'T',
      startAt: startAt,
      endAt: endAt,
      days: 1,
      nights: 0,
      km: 10,
      photoCount: 2,
      stopCount: 1,
      origin: const PhotoJourneyPlace(name: 'A', city: 'A', province: 'A', latitude: 24, longitude: 111),
      destination: const PhotoJourneyPlace(name: 'B', city: 'B', province: 'B', latitude: 25, longitude: 110),
      placeChain: const <String>['A', 'B'],
      coverPath: '',
      mode: 'car',
      inferredCount: 0,
      crossCity: true,
      oneDay: true,
      folded: false,
      hidden: false,
      libraryIds: const <String>['lib_a'],
    ),
    stops: const <PhotoJourneyStop>[],
    legs: const <PhotoJourneyLeg>[],
    frameCount: 2,
  );
}

PhotoJourneyFrame frameOf(String id, int at, {String stopId = ''}) => PhotoJourneyFrame(
      id: id,
      at: at,
      path: '$id.jpg',
      stopId: stopId,
      legSeq: 1,
      placeName: '',
      inferred: false,
      mediaKind: 'image',
    );

JourneyPlayer playerOf(List<PhotoJourneyFrame> frames) =>
    JourneyPlayer(detail: detailOf(startAt: 0, endAt: 1000), frames: frames);

void main() {
  group('journeySpanSeconds：至少 1', () {
    test('正常跨度原样返回', () {
      expect(journeySpanSeconds(detailOf(startAt: 100, endAt: 500)), 400);
    });

    test('起点等于终点时给 1（不能是 0，否则进度除以 0）', () {
      expect(journeySpanSeconds(detailOf(startAt: 100, endAt: 100)), 1);
    });

    test('终点早于起点（脏数据）也给 1', () {
      expect(journeySpanSeconds(detailOf(startAt: 500, endAt: 100)), 1);
    });
  });

  group('JourneyPlayer 边界', () {
    test('没有帧：frameIndex=0、frame=null、play/step 不抛', () {
      final player = playerOf(const []);
      expect(player.frameIndex, 0);
      expect(player.frame, isNull);
      expect(player.totalFrames, 0);
      expect(player.totalSeconds, 0);
      expect(player.stopRanges, isEmpty);
      expect(() => player.play(), returnsNormally);
      expect(() => player.step(1), returnsNormally);
      expect(() => player.seekToFrame(3), returnsNormally);
      player.dispose();
    });

    test('跨度为 0 也不抛（原先 clamp(1, 0) 就在这儿崩）', () {
      final player = JourneyPlayer(
        detail: detailOf(startAt: 100, endAt: 100),
        frames: [frameOf('a', 100), frameOf('b', 100)],
      );
      expect(() => player.frameIndex, returnsNormally);
      expect(() => player.step(1), returnsNormally);
      expect(player.frameIndex, inInclusiveRange(0, 1));
      player.dispose();
    });
  });

  group('帧轴口径', () {
    test('帧数均匀铺在 0..1 上：seek(0.5) 落在中间那帧', () {
      final player = playerOf([for (var i = 0; i < 10; i += 1) frameOf('f$i', i * 100)]);
      expect(player.frameIndex, 0);
      player.seek(0.5);
      expect(player.frameIndex, 5);
      player.seek(1);
      expect(player.frameIndex, 9);
      player.dispose();
    });

    test('seekToFrame 后 frame 就是那一张（点照片条的核心契约）', () {
      final player = playerOf([for (var i = 0; i < 6; i += 1) frameOf('f$i', i * 100)]);
      player.seekToFrame(4);
      expect(player.frameIndex, 4);
      expect(player.frame!.id, 'f4');
      // 落点必须在第 4 帧自己的窗口内，不能因为取整滑到相邻帧
      expect(player.progress, greaterThan(4 / 6));
      expect(player.progress, lessThan(5 / 6));
      player.dispose();
    });

    test('step 越界被夹住，不会回到 0 或抛异常', () {
      final player = playerOf([for (var i = 0; i < 3; i += 1) frameOf('f$i', i)]);
      player.step(-5);
      expect(player.frameIndex, 0);
      player.step(99);
      expect(player.frameIndex, 2);
      player.dispose();
    });

    test('每帧停留固定 1 秒：张数不影响播放速度（快慢只由倍速滑块决定）', () {
      final small = playerOf([for (var i = 0; i < 100; i += 1) frameOf('f$i', i)]);
      final big = playerOf([for (var i = 0; i < 400; i += 1) frameOf('f$i', i)]);
      expect(small.dwellSeconds, 1.0);
      expect(big.dwellSeconds, 1.0);
      expect(small.totalSeconds, 100);
      expect(big.totalSeconds, 400);
      small.dispose();
      big.dispose();
    });
  });

  group('stopRanges：时间轴按帧数画', () {
    test('同站连续帧合成一段，空 stopId（移动段）被跳过', () {
      final player = playerOf([
        frameOf('a', 0, stopId: 's1'),
        frameOf('b', 1, stopId: 's1'),
        frameOf('c', 2),
        frameOf('d', 3, stopId: 's2'),
        frameOf('e', 4, stopId: 's2'),
        frameOf('f', 5, stopId: 's2'),
      ]);
      expect(player.stopRanges, const [
        StopFrameRange(stopId: 's1', first: 0, last: 1),
        StopFrameRange(stopId: 's2', first: 3, last: 5),
      ]);
      expect(player.stopRanges.first.count, 2);
      expect(player.stopRanges.last.count, 3);
      player.dispose();
    });

    test('同一站被移动段切开时得到两段（不假设每站只有一段）', () {
      final player = playerOf([
        frameOf('a', 0, stopId: 's1'),
        frameOf('b', 1),
        frameOf('c', 2, stopId: 's1'),
      ]);
      expect(player.stopRanges, const [
        StopFrameRange(stopId: 's1', first: 0, last: 0),
        StopFrameRange(stopId: 's1', first: 2, last: 2),
      ]);
      player.dispose();
    });

    test('全是移动段（没有 stopId）时为空', () {
      final player = playerOf([frameOf('a', 0), frameOf('b', 1)]);
      expect(player.stopRanges, isEmpty);
      player.dispose();
    });
  });
}
