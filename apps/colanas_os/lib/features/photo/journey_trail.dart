import 'dart:math' as math;

import 'package:nas_core/nas_core.dart';

/// 轨迹上的一点（已做过 WGS→GCJ 的屏幕坐标系）。
///
/// 特意不直接用 `flutter_map` 的 `LatLng`：这一层要被单测覆盖，
/// 不该把地图库拖进测试；页面里转换一次即可。
class GeoPoint {
  const GeoPoint(this.lat, this.lng);

  final double lat;
  final double lng;

  @override
  bool operator ==(Object other) =>
      other is GeoPoint && other.lat == lat && other.lng == lng;

  @override
  int get hashCode => Object.hash(lat, lng);

  @override
  String toString() => 'GeoPoint($lat, $lng)';
}

/// 一段折线 + 累计长度。构造一次，之后每帧只读（`pointAt` / `prefixAt`）。
///
/// 长度用等距近似（经度按纬度余弦缩放），只需要「比例」不需要「米」，
/// 所以不引入 proj4dart 重投影。
class TrailPath {
  TrailPath(List<GeoPoint> points)
      : _points = List<GeoPoint>.unmodifiable(points),
        _cumulative = _cumulativeOf(points);

  final List<GeoPoint> _points;
  final List<double> _cumulative;

  List<GeoPoint> get points => _points;

  bool get isEmpty => _points.isEmpty;

  bool get isDegenerate => _cumulative.isEmpty || _cumulative.last <= 0;

  GeoPoint? get first => _points.isEmpty ? null : _points.first;

  GeoPoint? get last => _points.isEmpty ? null : _points.last;

  double get length => _cumulative.isEmpty ? 0 : _cumulative.last;

  static List<double> _cumulativeOf(List<GeoPoint> points) {
    if (points.length < 2) return const <double>[];
    final acc = <double>[0];
    for (var i = 1; i < points.length; i += 1) {
      acc.add(acc[i - 1] + _segmentLength(points[i - 1], points[i]));
    }
    return List<double>.unmodifiable(acc);
  }

  /// 等距近似：纬度 1° ≈ 1，经度 1° ≈ cos(lat)。
  static double _segmentLength(GeoPoint a, GeoPoint b) {
    final lat = (a.lat + b.lat) / 2 * math.pi / 180;
    final dx = (b.lng - a.lng) * math.cos(lat);
    final dy = b.lat - a.lat;
    return math.sqrt(dx * dx + dy * dy);
  }

  /// 按**长度**取点（不是按点数）：`t=0.5` 落在折线中点的长度位置。
  GeoPoint? pointAt(double t) {
    if (_points.isEmpty) return null;
    if (_points.length == 1 || isDegenerate) return _points.first;
    final target = length * t.clamp(0.0, 1.0);
    var lo = 0;
    var hi = _cumulative.length - 1;
    while (lo < hi) {
      final mid = (lo + hi) >> 1;
      if (_cumulative[mid] < target) {
        lo = mid + 1;
      } else {
        hi = mid;
      }
    }
    final i = lo == 0 ? 1 : lo;
    final segLen = _cumulative[i] - _cumulative[i - 1];
    final ratio = segLen <= 0 ? 0.0 : (target - _cumulative[i - 1]) / segLen;
    return _lerp(_points[i - 1], _points[i], ratio.clamp(0.0, 1.0));
  }

  /// 折线前缀：顶点 0..i 全部 + 一个插值出的线头，**末点就是当前位置**。
  List<GeoPoint> prefixAt(double t) {
    if (_points.isEmpty) return const <GeoPoint>[];
    if (_points.length == 1 || isDegenerate) return <GeoPoint>[_points.first];
    final head = pointAt(t)!;
    final target = length * t.clamp(0.0, 1.0);
    final out = <GeoPoint>[_points.first];
    for (var i = 1; i < _points.length; i += 1) {
      if (_cumulative[i] <= target) {
        out.add(_points[i]);
      } else {
        break;
      }
    }
    if (out.last != head) out.add(head);
    return out;
  }

  static GeoPoint _lerp(GeoPoint a, GeoPoint b, double r) =>
      GeoPoint(a.lat + (b.lat - a.lat) * r, a.lng + (b.lng - a.lng) * r);
}

/// 一条完整的静态路线：按停靠点时间顺序把相邻站之间的 leg.path 串起来（没有 path 用两端站坐标），
/// 去掉连续重复点。合并出来的多段旅程同样只得到这一条连续折线；与播放进度无关。
List<GeoPoint> buildJourneyRoute({
  required List<PhotoJourneyStop> stops,
  required List<PhotoJourneyLeg> legs,
  required GeoPoint Function(double lat, double lng) project,
}) {
  final out = <GeoPoint>[];
  void add(GeoPoint p) {
    if (out.isEmpty || out.last != p) out.add(p);
  }

  final sortedStops = stops.toList()..sort((a, b) => a.arriveAt.compareTo(b.arriveAt));
  final sortedLegs = legs.toList()
    ..sort((a, b) {
      final c = a.departAt.compareTo(b.departAt);
      return c != 0 ? c : a.seq.compareTo(b.seq);
    });

  for (var i = 0; i < sortedStops.length; i += 1) {
    final cur = sortedStops[i];
    add(project(cur.latitude, cur.longitude));
    if (i + 1 >= sortedStops.length) continue;
    final next = sortedStops[i + 1];
    PhotoJourneyLeg? between;
    for (final l in sortedLegs) {
      if (l.fromStopId == cur.id && l.toStopId == next.id) {
        between = l;
        break;
      }
    }
    if (between != null && between.path.length > 1) {
      for (final p in between.path.skip(1)) {
        add(project(p.latitude, p.longitude));
      }
    }
    add(project(next.latitude, next.longitude));
  }

  if (out.isEmpty && sortedLegs.isNotEmpty) {
    for (final l in sortedLegs) {
      for (final p in l.path) {
        add(project(p.latitude, p.longitude));
      }
    }
  }
  return out;
}

/// 地图上的一个「照片点」：同一点（同一站，或坐标约 11m 网格内）的照片聚成一组，封面是一张小图。
class JourneyPhotoPoint {
  JourneyPhotoPoint({required this.position, required this.frames});

  final GeoPoint position;

  /// 这个点上的帧，按拍摄时间排；第一张当缩略图封面
  final List<PhotoJourneyFrame> frames;

  PhotoJourneyFrame get cover => frames.first;

  int get count => frames.length;
}

class _PhotoGroup {
  _PhotoGroup(this.position);
  final GeoPoint position;
  final List<PhotoJourneyFrame> frames = <PhotoJourneyFrame>[];
}

/// 把有位置的帧聚合成照片点：站内帧按 stopId 合并（缺 GPS 时落站坐标），移动段帧按坐标网格（4 位小数）合并。
List<JourneyPhotoPoint> groupJourneyPhotos({
  required List<PhotoJourneyFrame> frames,
  required List<PhotoJourneyStop> stops,
  required GeoPoint Function(double lat, double lng) project,
}) {
  final stopById = <String, PhotoJourneyStop>{for (final s in stops) s.id: s};
  final groups = <String, _PhotoGroup>{};
  for (final f in frames) {
    double? lat = f.latitude;
    double? lng = f.longitude;
    String? key;
    if (f.stopId.isNotEmpty) {
      key = 'stop:${f.stopId}';
      final s = stopById[f.stopId];
      if ((lat == null || lng == null) && s != null) {
        lat = s.latitude;
        lng = s.longitude;
      }
    } else if (lat != null && lng != null) {
      key = 'geo:${lat.toStringAsFixed(4)},${lng.toStringAsFixed(4)}';
    }
    if (key == null || lat == null || lng == null) continue;
    final la = lat;
    final ln = lng;
    final g = groups.putIfAbsent(key, () => _PhotoGroup(project(la, ln)));
    g.frames.add(f);
  }
  final out = <JourneyPhotoPoint>[];
  for (final g in groups.values) {
    g.frames.sort((a, b) => a.at.compareTo(b.at));
    out.add(JourneyPhotoPoint(position: g.position, frames: g.frames));
  }
  out.sort((a, b) => a.cover.at.compareTo(b.cover.at));
  return out;
}

/// 某一刻的轨迹状态。
class TrailState {
  const TrailState({this.position, this.walked = const <GeoPoint>[], this.legSeq = -1});

  /// 气泡位置（null = 这段拿不到坐标，调用方退回帧 GPS）
  final GeoPoint? position;

  /// 已走折线，末点 == [position]（在站内时就是那一站）
  final List<GeoPoint> walked;

  /// 当前移动段序号；-1 = 在站内 / 旅程两端
  final int legSeq;
}

/// 整趟旅程的「按时刻可寻址」轨迹：输入时刻，输出位置与已走折线。
///
/// 无状态：`seek` 到任何位置都直接算，不依赖上一次调用（拖进度条不会错位）。
class TripTrail {
  TripTrail({
    required List<PhotoJourneyStop> stops,
    required List<PhotoJourneyLeg> legs,
    required GeoPoint Function(double lat, double lng) project,
  })  : _stops = List<PhotoJourneyStop>.unmodifiable(
          stops.toList()..sort((a, b) => a.arriveAt.compareTo(b.arriveAt)),
        ),
        _legs = List<PhotoJourneyLeg>.unmodifiable(
          legs.toList()..sort((a, b) => a.departAt.compareTo(b.departAt)),
        ),
        _pathOf = _prepare(legs: legs, stops: stops, project: project);

  final List<PhotoJourneyStop> _stops;
  final List<PhotoJourneyLeg> _legs;

  /// leg.seq → 折线（构造时一次性投影，播放中不再做坐标转换）
  final Map<int, TrailPath> _pathOf;

  bool get isEmpty => _stops.isEmpty && _legs.isEmpty;

  static Map<int, TrailPath> _prepare({
    required List<PhotoJourneyLeg> legs,
    required List<PhotoJourneyStop> stops,
    required GeoPoint Function(double lat, double lng) project,
  }) {
    final byId = {for (final s in stops) s.id: s};
    final out = <int, TrailPath>{};
    for (final leg in legs) {
      final raw = <GeoPoint>[
        for (final p in leg.path) project(p.latitude, p.longitude),
      ];
      if (raw.length >= 2) {
        out[leg.seq] = TrailPath(raw);
        continue;
      }
      // 兜底：服务端没给路径（或只有一个点）时，用两端站坐标连直线
      final a = byId[leg.fromStopId];
      final b = byId[leg.toStopId];
      if (a != null && b != null) {
        out[leg.seq] = TrailPath(<GeoPoint>[
          project(a.latitude, a.longitude),
          project(b.latitude, b.longitude),
        ]);
      }
    }
    return out;
  }

  /// 当前所在站（不在站内返回 null）
  PhotoJourneyStop? stopAt(int at) {
    for (final s in _stops) {
      if (at >= s.arriveAt && at <= s.leaveAt) return s;
    }
    return null;
  }

  /// 当前所在移动段（不在段内返回 null）
  PhotoJourneyLeg? legAt(int at) {
    for (final leg in _legs) {
      if (at >= leg.departAt && at <= leg.arriveAt && leg.arriveAt > leg.departAt) return leg;
    }
    return null;
  }

  TrailState at(int at) {
    if (isEmpty) return const TrailState();

    // 旅程之前 / 之后：钉在首站 / 末站
    final start = _stops.isNotEmpty ? _stops.first : null;
    final end = _stops.isNotEmpty ? _stops.last : null;
    if (start != null && at < start.arriveAt) {
      return TrailState(position: _stopPoint(start), walked: <GeoPoint>[_stopPoint(start)]);
    }
    if (end != null && at > end.leaveAt && _legs.every((l) => at >= l.arriveAt)) {
      final p = _stopPoint(end);
      return TrailState(position: p, walked: _walkedTo(null, p));
    }

    final leg = legAt(at);
    if (leg != null) {
      final path = _pathOf[leg.seq];
      final span = leg.arriveAt - leg.departAt;
      final t = span <= 0 ? 1.0 : (at - leg.departAt) / span;
      final pos = path?.pointAt(t);
      final walked = path == null
          ? const <GeoPoint>[]
          : (_walkedTo(leg.seq, null)..addAll(path.prefixAt(t)));
      return TrailState(position: pos, walked: walked, legSeq: leg.seq);
    }

    final stop = stopAt(at);
    if (stop != null) {
      final p = _stopPoint(stop);
      return TrailState(position: p, walked: _walkedTo(null, p));
    }

    // 落在两个区间之间的缝里（数据可能有跳变）：取前一个已知点，别让画面空掉
    final fallback = _nearestStop(at);
    if (fallback == null) return const TrailState();
    final p = _stopPoint(fallback);
    return TrailState(position: p, walked: _walkedTo(null, p));
  }

  GeoPoint _stopPoint(PhotoJourneyStop s) => GeoPoint(s.latitude, s.longitude);

  /// 已经走完的段（`untilSeq == null` 表示按时刻算）+ 一个收尾点
  List<GeoPoint> _walkedTo(int? untilSeq, GeoPoint? tail) {
    final out = <GeoPoint>[];
    for (final leg in _legs) {
      if (untilSeq != null && leg.seq >= untilSeq) break;
      final path = _pathOf[leg.seq];
      if (path == null) continue;
      for (final p in path.points) {
        if (out.isEmpty || out.last != p) out.add(p);
      }
    }
    if (tail != null && (out.isEmpty || out.last != tail)) out.add(tail);
    return out;
  }

  PhotoJourneyStop? _nearestStop(int at) {
    PhotoJourneyStop? best;
    // 不要写 `1 << 62`：Web 上位移量 ≥32 得 0（只保留 32 位），首轮比较就永远不成立
    var bestGap = double.infinity;
    for (final s in _stops) {
      final gap = at < s.arriveAt ? s.arriveAt - at : (at > s.leaveAt ? at - s.leaveAt : 0);
      if (gap < bestGap) {
        bestGap = gap.toDouble();
        best = s;
      }
    }
    return best;
  }
}
