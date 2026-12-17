import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

/// 一趟行程的时间跨度（秒），至少 1。
///
/// 为什么不用 `(endAt - startAt).clamp(1, 1 << 40)`：**Web 上 `1 << 40` 是 0**
/// （DDC / dart2js 的 `<<` 位移量 ≥ 32 时直接给 0，只保留 32 位），于是
/// `clamp(1, 0)` 抛 `ArgumentError: Invalid argument: 1`，回放页整页崩。
/// VM 上又是对的（int 是 64 位），所以单测抓不到 —— 一律用这个函数。
int journeySpanSeconds(PhotoJourneyTripDetail detail) {
  final span = detail.trip.endAt - detail.trip.startAt;
  return span > 0 ? span : 1;
}

/// 一个站在**帧轴**上占的连续区间（`first`/`last` 都是 frames 下标，含端点）。
///
/// 时间轴按停留时长画时，一趟 6 天里 90% 的宽度被「开车 + 过夜」占掉，
/// 景区里那 40 张照片挤在 2% 的宽度里点不到；换成按帧数画才是「能点能看」的轴。
@immutable
class StopFrameRange {
  const StopFrameRange({
    required this.stopId,
    required this.first,
    required this.last,
  });

  final String stopId;
  final int first;
  final int last;

  int get count => last - first + 1;

  @override
  bool operator ==(Object other) =>
      other is StopFrameRange &&
      other.stopId == stopId &&
      other.first == first &&
      other.last == last;

  @override
  int get hashCode => Object.hash(stopId, first, last);

  @override
  String toString() => 'StopFrameRange($stopId, $first..$last)';
}

/// 回放控制器：按**帧**推进，不按行程时间。
///
/// 旧版按行程时间压缩（`clamp(天数 × 12, 20, 90)` 秒）：拍照密的景区几十张挤在
/// 1 秒里一闪而过，开车/过夜那几百秒只有一张却停很久 —— 用户的原话是
/// 「有的图片显示特别长时间，有的来不及看」。现在每帧停留等长（[dwellSeconds]），
/// 张数多就整体缩短，进度条、站块、照片条、地图全部以「第几帧」为唯一坐标。
class JourneyPlayer extends ChangeNotifier {
  JourneyPlayer({required this.detail, required this.frames}) {
    _stopRanges = _computeStopRanges(frames);
  }

  final PhotoJourneyTripDetail detail;
  final List<PhotoJourneyFrame> frames;

  static const _tick = Duration(milliseconds: 100);

  Timer? _timer;
  bool _playing = false;
  bool _ended = false;
  double _speed = 1;
  double _progress = 0;
  List<StopFrameRange> _stopRanges = const [];

  bool get playing => _playing;
  bool get ended => _ended;
  double get speed => _speed;

  /// 帧轴位置：0 = 第一帧，1 = 播完最后一帧
  double get progress => _progress;

  int get totalFrames => frames.length;

  /// 每一帧在 1× 下停留多久（秒）。
  ///
  /// 固定 1.0s：以前按张数分档（≤120 张 1.0 / ≤300 张 0.8 / 更多 0.6），结果
  /// 「照片一多就飞快」，而用户根本不知道是被系统悄悄提速了 —— 快慢现在只由
  /// 控制条上的倍速滑块决定，默认 1×，一看就是「一张一秒」。
  double get dwellSeconds => 1.0;

  /// 整趟回放总长（秒），只用于文案与「还剩多久」的估算
  double get totalSeconds => frames.isEmpty ? 0 : frames.length * dwellSeconds;

  /// 当前帧下标（进度落在的帧）
  int get frameIndex {
    if (frames.isEmpty) return 0;
    final pos = _progress * frames.length;
    final i = pos.floor();
    return i.clamp(0, frames.length - 1);
  }

  /// 帧轴上的小数位置（0..1 为第一帧内部），只给「帧内插值」类展示用
  double get frameFraction {
    if (frames.isEmpty) return 0;
    final pos = _progress * frames.length;
    return (pos - pos.floor()).clamp(0.0, 1.0);
  }

  PhotoJourneyFrame? get frame => frames.isEmpty ? null : frames[frameIndex];

  /// 站在帧轴上的区间（按 frames 顺序切连续段），供时间轴/照片条分组
  List<StopFrameRange> get stopRanges => _stopRanges;

  /// 当前所在的站（帧上带的 stopId），在移动段里返回 null
  PhotoJourneyStop? get currentStop {
    final id = frame?.stopId ?? '';
    if (id.isEmpty) return null;
    for (final s in detail.stops) {
      if (s.id == id) return s;
    }
    return null;
  }

  void play() {
    if (frames.isEmpty) return;
    if (_ended || _progress >= 1) _progress = 0;
    _ended = false;
    _playing = true;
    _timer?.cancel();
    _timer = Timer.periodic(_tick, (_) => _advance());
    notifyListeners();
  }

  void pause() {
    if (!_playing && _timer == null) return;
    _playing = false;
    _timer?.cancel();
    _timer = null;
    notifyListeners();
  }

  void toggle() => _playing ? pause() : play();

  /// 拖进度条：入参是帧轴位置（0..1）
  void seek(double value) {
    _progress = value.clamp(0.0, 1.0);
    if (_progress < 1) _ended = false;
    notifyListeners();
  }

  /// 跳到第 [index] 帧（点照片条 / 上一张下一张都走这里）
  void seekToFrame(int index) {
    if (frames.isEmpty) return;
    final i = index.clamp(0, frames.length - 1);
    _progress = (i + 0.5) / frames.length;
    _ended = false;
    if (_playing) {
      _timer?.cancel();
      _timer = Timer.periodic(_tick, (_) => _advance());
    }
    notifyListeners();
  }

  /// 逐帧前进 / 后退
  void step(int delta) => seekToFrame(frameIndex + delta);

  void setSpeed(double value) {
    _speed = value;
    notifyListeners();
  }

  /// 追加帧（照片条滚到底「加载更多」时用）。
  ///
  /// 追加不改变已播位置的比例含义：`progress` 是「第几帧 / 总帧数」，
  /// 帧变多会让同一个 progress 指向更靠前的帧 —— 所以这里按**当前帧号**回填，
  /// 用户看到的那张不会跳。
  void appendFrames(List<PhotoJourneyFrame> more) {
    if (more.isEmpty) return;
    final keep = frameIndex;
    frames.addAll(more);
    _stopRanges = _computeStopRanges(frames);
    _progress = frames.isEmpty ? 0 : (keep + 0.5) / frames.length;
    notifyListeners();
  }

  void restart() {
    _progress = 0;
    _ended = false;
    play();
  }

  void _advance() {
    if (frames.isEmpty) return;
    final seconds = _tick.inMilliseconds / 1000;
    _progress += seconds * _speed / (frames.length * dwellSeconds);
    if (_progress >= 1) {
      _progress = 1;
      _playing = false;
      _ended = true;
      _timer?.cancel();
      _timer = null;
    }
    notifyListeners();
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  /// 把「按时间排好序的帧」切成「站连续段」。
  ///
  /// 帧本身是按时间升序的，同一个 stopId 一般连续；但跨站照片可能被抽帧打乱，
  /// 所以这里按「stopId 变化」切段，而不是假设每站只有一段 —— 同一站若被切开，
  /// 会得到多个段，时间轴照样画得出来（点哪里都是真实的帧）。
  static List<StopFrameRange> _computeStopRanges(List<PhotoJourneyFrame> frames) {
    if (frames.isEmpty) return const [];
    final out = <StopFrameRange>[];
    var current = frames.first.stopId;
    var first = 0;
    for (var i = 1; i < frames.length; i += 1) {
      if (frames[i].stopId != current) {
        if (current.isNotEmpty) {
          out.add(StopFrameRange(stopId: current, first: first, last: i - 1));
        }
        current = frames[i].stopId;
        first = i;
      }
    }
    if (current.isNotEmpty) {
      out.add(StopFrameRange(stopId: current, first: first, last: frames.length - 1));
    }
    return out;
  }
}

/// 交通方式文案：显式列举而不是 `tr('photo.journey.mode.$mode')` 拼接 ——
/// 拼接会被 i18n 抽取器当成注册了一个空的父键。
String journeyModeLabel(String mode) {
  switch (mode) {
    case 'car':
      return tr('photo.journey.mode.car');
    case 'train':
      return tr('photo.journey.mode.train');
    case 'flight':
      return tr('photo.journey.mode.flight');
    case 'bike':
      return tr('photo.journey.mode.bike');
    case 'walk':
      return tr('photo.journey.mode.walk');
    default:
      return tr('photo.journey.mode.unknown');
  }
}

/// 秒数 → 「3 天 2 夜 / 6 小时 / 42 分钟」里的时长片段（给停留块用）
String journeyDuration(int seconds) {
  if (seconds >= 86_400) return '${(seconds / 86_400).round()} 天';
  if (seconds >= 3600) {
    final h = seconds ~/ 3600;
    final m = (seconds % 3600) ~/ 60;
    return m == 0 ? '$h 小时' : '$h 小时 $m 分';
  }
  return '${(seconds / 60).round()} 分钟';
}
