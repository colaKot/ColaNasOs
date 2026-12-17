import 'package:colanas_os/features/photo/journey_trail.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:nas_core/nas_core.dart';

PhotoJourneyStop stop(
  String id,
  int seq,
  double lat,
  double lng,
  int arriveAt,
  int leaveAt,
) =>
    PhotoJourneyStop(
      id: id,
      seq: seq,
      name: 'S$seq',
      place: 'P$seq',
      latitude: lat,
      longitude: lng,
      arriveAt: arriveAt,
      leaveAt: leaveAt,
      dwellMin: (leaveAt - arriveAt) ~/ 60,
      photoCount: 1,
      kind: 'city',
      inferred: false,
      coverPath: '',
    );

PhotoJourneyLeg leg(
  int seq,
  String from,
  String to,
  int departAt,
  int arriveAt, {
  List<PhotoJourneyPoint> path = const <PhotoJourneyPoint>[],
}) =>
    PhotoJourneyLeg(
      seq: seq,
      fromStopId: from,
      toStopId: to,
      departAt: departAt,
      arriveAt: arriveAt,
      km: 10,
      mode: 'car',
      path: path,
      photoCount: 0,
    );

GeoPoint identity(double lat, double lng) => GeoPoint(lat, lng);

void main() {
  group('TrailPath：按长度取点', () {
    const a = GeoPoint(0, 0);
    const b = GeoPoint(0, 2);

    test('两端与中点', () {
      final path = TrailPath(const [a, b]);
      expect(path.pointAt(0), a);
      expect(path.pointAt(1), b);
      final mid = path.pointAt(0.5)!;
      expect(mid.lat, closeTo(0, 1e-9));
      expect(mid.lng, closeTo(1, 1e-9));
    });

    test('弯折折线 t=0.5 落在「长度中点」，不是顶点', () {
      // 第一段长 1、第二段长 2；总长 3，t=0.5 → 目标 1.5 → 落在第二段 1/4 处
      final path = TrailPath(const [GeoPoint(0, 0), GeoPoint(0, 1), GeoPoint(0, 3)]);
      final p = path.pointAt(0.5)!;
      expect(p.lng, closeTo(1.5, 1e-9));
      expect(p.lng == 1, isFalse, reason: '按点数取中点会错落在顶点上');
    });

    test('前缀末点 == pointAt，且顶点不重复', () {
      final path = TrailPath(const [GeoPoint(0, 0), GeoPoint(0, 1), GeoPoint(0, 3)]);
      for (final t in <double>[0, 0.2, 0.5, 0.8, 1]) {
        final prefix = path.prefixAt(t);
        expect(prefix.last, path.pointAt(t), reason: 't=$t');
        expect(prefix.length, greaterThanOrEqualTo(1));
        for (var i = 1; i < prefix.length; i += 1) {
          expect(prefix[i], isNot(prefix[i - 1]), reason: 't=$t 出现重复顶点');
        }
      }
    });

    test('单点 / 空 / 重合点都不炸', () {
      final single = TrailPath(const [GeoPoint(1, 2)]);
      expect(single.pointAt(0.7), const GeoPoint(1, 2));
      expect(single.prefixAt(0.7), const [GeoPoint(1, 2)]);
      expect(single.isDegenerate, isTrue);

      final empty = TrailPath(const <GeoPoint>[]);
      expect(empty.isEmpty, isTrue);
      expect(empty.pointAt(0.5), isNull);
      expect(empty.prefixAt(0.5), isEmpty);

      final same = TrailPath(const [GeoPoint(3, 4), GeoPoint(3, 4)]);
      expect(same.isDegenerate, isTrue);
      expect(same.pointAt(0.5), const GeoPoint(3, 4));
      expect(same.prefixAt(1), const [GeoPoint(3, 4)]);
    });
  });

  group('TripTrail：按时刻寻址', () {
    // 10:00 到站 → 10:10 出发 → 11:00 到站 → 11:30 离开
    final stops = <PhotoJourneyStop>[
      stop('s1', 0, 24.4, 111.55, 100, 200),
      stop('s2', 1, 24.9, 110.45, 500, 600),
    ];
    final legs = <PhotoJourneyLeg>[
      leg(
        1,
        's1',
        's2',
        200,
        500,
        path: const [
          PhotoJourneyPoint(latitude: 24.4, longitude: 111.55),
          PhotoJourneyPoint(latitude: 24.9, longitude: 110.45),
        ],
      ),
    ];
    final trail = TripTrail(stops: stops, legs: legs, project: identity);

    test('站在站内：legSeq=-1，位置=站，拖尾末点=站', () {
      final s = trail.at(150);
      expect(s.legSeq, -1);
      expect(s.position, const GeoPoint(24.4, 111.55));
      expect(s.walked.last, s.position);
    });

    test('站在段内：legSeq=段号，位置按进度插值，线头贴气泡', () {
      final s = trail.at(350); // 段长 300s，走到一半
      expect(s.legSeq, 1);
      expect(s.position!.lat, closeTo(24.65, 1e-6));
      expect(s.position!.lng, closeTo(111.0, 1e-6));
      expect(s.walked.last, s.position, reason: '拖尾线头必须等于气泡位置');
    });

    test('第二站在站内：拖尾含整段路径，末点=第二站', () {
      final s = trail.at(550);
      expect(s.legSeq, -1);
      expect(s.position, const GeoPoint(24.9, 110.45));
      expect(s.walked.length, greaterThanOrEqualTo(2));
      expect(s.walked.last, s.position);
    });

    test('旅程之前 / 之后都钉在端点，不返回空', () {
      expect(trail.at(0).position, const GeoPoint(24.4, 111.55));
      expect(trail.at(0).walked.last, const GeoPoint(24.4, 111.55));
      expect(trail.at(99999).position, const GeoPoint(24.9, 110.45));
      expect(trail.at(99999).walked.last, const GeoPoint(24.9, 110.45));
    });

    test('段上没有 path 时用两端站连直线兜底', () {
      final bare = TripTrail(
        stops: stops,
        legs: <PhotoJourneyLeg>[leg(1, 's1', 's2', 200, 500)],
        project: identity,
      );
      final s = bare.at(350);
      expect(s.position!.lat, closeTo(24.65, 1e-6));
      expect(s.walked.last, s.position);
    });

    test('空数据：返回空状态，不抛', () {
      final empty = TripTrail(
        stops: const <PhotoJourneyStop>[],
        legs: const <PhotoJourneyLeg>[],
        project: identity,
      );
      final s = empty.at(123);
      expect(s.position, isNull);
      expect(s.walked, isEmpty);
      expect(s.legSeq, -1);
    });

    test('投影只做一次：构造时投影，at() 不再回调', () {
      var calls = 0;
      final counted = TripTrail(
        stops: stops,
        legs: legs,
        project: (lat, lng) {
          calls += 1;
          return GeoPoint(lat, lng);
        },
      );
      final after = calls;
      for (var i = 0; i < 50; i += 1) {
        counted.at(200 + i * 5);
      }
      expect(calls, after, reason: '播放中不该再做坐标转换');
    });
  });

  group('buildJourneyRoute：一条静态完整路线', () {
    test('按停靠点顺序串成一条，相邻重复点去重', () {
      final stops = <PhotoJourneyStop>[
        stop('s1', 0, 24.4, 111.55, 100, 200),
        stop('s2', 1, 24.9, 110.45, 500, 600),
        stop('s3', 2, 23.1, 113.2, 700, 800),
      ];
      final legs = <PhotoJourneyLeg>[
        leg(1, 's1', 's2', 200, 500, path: const [
          PhotoJourneyPoint(latitude: 24.4, longitude: 111.55),
          PhotoJourneyPoint(latitude: 24.6, longitude: 111.0),
          PhotoJourneyPoint(latitude: 24.9, longitude: 110.45),
        ]),
        leg(2, 's2', 's3', 600, 700),
      ];
      final route = buildJourneyRoute(stops: stops, legs: legs, project: identity);
      expect(route, const [
        GeoPoint(24.4, 111.55),
        GeoPoint(24.6, 111.0),
        GeoPoint(24.9, 110.45),
        GeoPoint(23.1, 113.2),
      ]);
      for (var i = 1; i < route.length; i += 1) {
        expect(route[i], isNot(route[i - 1]), reason: '不能有连续重复点');
      }
    });

    test('合并出来的多段旅程：中间没有 leg 也连成一条连续路线', () {
      final stops = <PhotoJourneyStop>[
        stop('a1', 0, 24.4, 111.55, 100, 200),
        stop('a2', 1, 24.9, 110.45, 300, 400),
        stop('b1', 2, 25.27, 110.29, 9000, 9100),
        stop('b2', 3, 25.75, 110.13, 9200, 9300),
      ];
      final legs = <PhotoJourneyLeg>[
        leg(1, 'a1', 'a2', 200, 300),
        leg(2, 'b1', 'b2', 9100, 9200),
      ];
      final route = buildJourneyRoute(stops: stops, legs: legs, project: identity);
      expect(route.length, 4);
      expect(route.first, const GeoPoint(24.4, 111.55));
      expect(route.last, const GeoPoint(25.75, 110.13));
    });

    test('没有停靠点但有 leg path 时从 leg 兜底；全空返回空', () {
      final legs = <PhotoJourneyLeg>[
        leg(1, 'x', 'y', 10, 20, path: const [
          PhotoJourneyPoint(latitude: 1, longitude: 2),
          PhotoJourneyPoint(latitude: 3, longitude: 4),
        ]),
      ];
      expect(
        buildJourneyRoute(stops: const [], legs: legs, project: identity),
        const [GeoPoint(1, 2), GeoPoint(3, 4)],
      );
      expect(
        buildJourneyRoute(stops: const [], legs: const [], project: identity),
        isEmpty,
      );
    });
  });

  group('groupJourneyPhotos：地图照片点聚合', () {
    PhotoJourneyFrame frame(
      String id,
      int at, {
      String stopId = '',
      double? lat,
      double? lng,
    }) =>
        PhotoJourneyFrame(
          id: id,
          at: at,
          path: '$id.jpg',
          latitude: lat,
          longitude: lng,
          stopId: stopId,
          legSeq: stopId.isEmpty ? 1 : 0,
          placeName: '',
          inferred: lat == null,
          mediaKind: 'image',
        );

    test('同站合并、缺 GPS 落站坐标、移动段按坐标网格聚合、无位置跳过', () {
      final stops = <PhotoJourneyStop>[
        stop('s1', 0, 24.4, 111.55, 100, 200),
        stop('s2', 1, 24.9, 110.45, 500, 600),
      ];
      final frames = <PhotoJourneyFrame>[
        frame('f2', 20, stopId: 's1', lat: 24.4, lng: 111.55),
        frame('f1', 10, stopId: 's1', lat: 24.4, lng: 111.55),
        frame('f3', 30, stopId: 's2'), // 没 GPS → 用 s2 坐标
        frame('f4', 40, lat: 24.5, lng: 111.0),
        frame('f5', 50, lat: 24.50001, lng: 111.00001), // 与 f4 同一网格
        frame('f6', 60), // 既没站也没 GPS → 不上图
      ];
      final points = groupJourneyPhotos(frames: frames, stops: stops, project: identity);
      expect(points.length, 3);
      expect(points[0].count, 2);
      expect(points[0].cover.id, 'f1', reason: '封面取时间最早的一张');
      expect(points[0].frames.map((f) => f.id), ['f1', 'f2']);
      expect(points[1].position, const GeoPoint(24.9, 110.45));
      expect(points[1].count, 1);
      expect(points[2].count, 2);
      expect(points[2].cover.id, 'f4');
    });
  });
}
