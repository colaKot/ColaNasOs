import 'dart:async';
import 'dart:ui' as ui;

import 'package:flutter/services.dart';
import 'package:flutter_map/flutter_map.dart';
import 'package:latlong2/latlong.dart';
import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../../core/map_tiles.dart';
import '../../../core/session.dart';
import '../../photo/journey_player.dart';
import '../tv_focus.dart';
import 'tv_photo_widgets.dart';

/// 旅程回放（设计稿 §5.6.3，P1）—— 「自动播放的查看器」。
///
/// 不用学新按键：与全屏查看器共用同一套按键，只是进来就自动播（每帧 1 秒）。
/// 没有倍速、没有 ↑/↓ 切站点、没有可聚焦的结束卡：
/// - `OK` / 媒体播放暂停：暂停 / 继续；播完再按 = 从头重播
/// - `← / →`：上一帧 / 下一帧（同时暂停）
/// - `↑`：开 / 关信息面板
/// - `返回`：退出，回旅程详情
class TvJourneyReplayPage extends StatefulWidget {
  const TvJourneyReplayPage({
    super.key,
    required this.detail,
    required this.frames,
    this.nextCursor,
  });

  final PhotoJourneyTripDetail detail;
  final List<PhotoJourneyFrame> frames;
  final String? nextCursor;

  static Future<void> open(
    BuildContext context, {
    required PhotoJourneyTripDetail detail,
    required List<PhotoJourneyFrame> frames,
    String? nextCursor,
  }) {
    return Navigator.of(context).push(
      MaterialPageRoute<void>(
        fullscreenDialog: true,
        builder: (_) => TvJourneyReplayPage(
          detail: detail,
          frames: frames,
          nextCursor: nextCursor,
        ),
      ),
    );
  }

  @override
  State<TvJourneyReplayPage> createState() => _TvJourneyReplayPageState();
}

class _TvJourneyReplayPageState extends State<TvJourneyReplayPage> {
  final FocusNode _focus = FocusNode(debugLabel: 'tv-journey-replay');
  final MapController _map = MapController();

  late final JourneyPlayer _player;
  String? _nextCursor;
  bool _loadingMore = false;
  bool _preparing = false;
  bool _mapReady = false;
  bool _infoVisible = false;

  late int _frameIndex;
  late bool _ended;
  late String _stopId;
  bool _hintVisible = true;
  Timer? _hintTimer;

  ApiClient get _client => ApiSession.instance.client;

  @override
  void initState() {
    super.initState();
    _player = JourneyPlayer(
      detail: widget.detail,
      frames: [...widget.frames],
    )..addListener(_onTick);
    _nextCursor = widget.nextCursor;
    _frameIndex = _player.frameIndex;
    _ended = _player.ended;
    _stopId = _player.currentStop?.id ?? '';
    _hintTimer = Timer(const Duration(seconds: 5), () {
      if (mounted) setState(() => _hintVisible = false);
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      _focus.requestFocus();
      if (_player.totalFrames == 0) {
        _loadInitialFrames();
      } else {
        _player.play();
        _preloadAround(_frameIndex);
      }
    });
  }

  @override
  void dispose() {
    _hintTimer?.cancel();
    _player.removeListener(_onTick);
    _player.dispose();
    _focus.dispose();
    super.dispose();
  }

  Future<void> _loadInitialFrames() async {
    if (_preparing) return;
    setState(() => _preparing = true);
    try {
      final res = await _client.photoJourneyFrames(
        id: widget.detail.trip.id,
        limit: 60,
      );
      if (!mounted) return;
      _nextCursor = res.nextCursor;
      setState(() => _preparing = false);
      if (res.items.isNotEmpty) {
        _player.appendFrames(res.items);
        _player.play();
        _preloadAround(_player.frameIndex);
      }
    } catch (_) {
      if (mounted) setState(() => _preparing = false);
    }
  }

  void _onTick() {
    if (!mounted) return;
    final fi = _player.frameIndex;
    final ended = _player.ended;
    final stopKey = _player.currentStop?.id ?? '';
    if (fi != _frameIndex || ended != _ended) {
      final oldIndex = _frameIndex;
      _frameIndex = fi;
      _ended = ended;
      setState(() {});
      if (fi != oldIndex) {
        _preloadAround(fi);
        _maybeLoadMore();
      }
    }
    if (stopKey != _stopId) {
      _stopId = stopKey;
      setState(() {});
      _followMap();
    }
  }

  void _preloadAround(int index) {
    final headers = ApiSession.instance.authHeaders;
    final frames = _player.frames;
    for (final delta in <int>[-2, -1, 1, 2]) {
      final i = index + delta;
      if (i < 0 || i >= frames.length) continue;
      final url = tvThumbUrlOfPath(frames[i].path, size: 1280);
      unawaited(
        precacheImage(NetworkImage(url, headers: headers), context).catchError((_) {}),
      );
    }
  }

  Future<void> _maybeLoadMore() async {
    if (_loadingMore || _nextCursor == null) return;
    if (_player.frameIndex < _player.totalFrames - 8) return;
    _loadingMore = true;
    try {
      final res = await _client.photoJourneyFrames(
        id: widget.detail.trip.id,
        cursor: _nextCursor,
        limit: 60,
      );
      if (!mounted) return;
      _nextCursor = res.nextCursor;
      if (res.items.isNotEmpty) _player.appendFrames(res.items);
    } catch (_) {
      // 翻页失败不打断回放；下次靠近尾部再试。
    } finally {
      _loadingMore = false;
    }
  }

  void _followMap() {
    if (!_mapReady) return;
    final stop = _player.currentStop;
    if (stop == null) return;
    _map.move(LatLng(stop.latitude, stop.longitude), 12);
  }

  void _showHint() {
    _hintTimer?.cancel();
    if (!_hintVisible && mounted) setState(() => _hintVisible = true);
    _hintTimer = Timer(const Duration(seconds: 3), () {
      if (mounted) setState(() => _hintVisible = false);
    });
  }

  static bool _match(KeyEvent event, List<LogicalKeyboardKey> logical,
      List<PhysicalKeyboardKey> physical) {
    return logical.contains(event.logicalKey) ||
        physical.contains(event.physicalKey);
  }

  int _stopSeq(PhotoJourneyStop stop) {
    final index = widget.detail.stops.indexWhere((s) => s.id == stop.id);
    return index < 0 ? 0 : index + 1;
  }

  String _dateTime(int sec) {
    if (sec <= 0) return '';
    final d = DateTime.fromMillisecondsSinceEpoch(sec * 1000);
    String two(int n) => n.toString().padLeft(2, '0');
    return '${d.year}-${two(d.month)}-${two(d.day)} ${two(d.hour)}:${two(d.minute)}';
  }

  String _framePlace(PhotoJourneyFrame? frame) {
    if (frame == null) return '';
    if (frame.placeName.trim().isNotEmpty) return frame.placeName.trim();
    if (frame.stopId.isNotEmpty) {
      for (final s in widget.detail.stops) {
        if (s.id == frame.stopId) return s.name;
      }
    }
    return tr('tv.photo.journey.replay.onTheWay');
  }

  KeyEventResult _onKey(FocusNode node, KeyEvent event) {
    if (event is KeyUpEvent) return KeyEventResult.ignored;
    final isDown = event is KeyDownEvent;
    if (_match(
      event,
      const [LogicalKeyboardKey.arrowLeft],
      const [PhysicalKeyboardKey.arrowLeft],
    )) {
      _player.pause();
      _player.step(-1);
      return KeyEventResult.handled;
    }
    if (_match(
      event,
      const [LogicalKeyboardKey.arrowRight],
      const [PhysicalKeyboardKey.arrowRight],
    )) {
      _player.pause();
      _player.step(1);
      return KeyEventResult.handled;
    }
    if (_match(
      event,
      const [LogicalKeyboardKey.arrowUp],
      const [PhysicalKeyboardKey.arrowUp],
    )) {
      if (isDown) setState(() => _infoVisible = !_infoVisible);
      return KeyEventResult.handled;
    }
    if (_match(
      event,
      const [LogicalKeyboardKey.arrowDown],
      const [PhysicalKeyboardKey.arrowDown],
    )) {
      return KeyEventResult.handled;
    }
    if (_match(
      event,
      const [
        LogicalKeyboardKey.enter,
        LogicalKeyboardKey.numpadEnter,
        LogicalKeyboardKey.select,
        LogicalKeyboardKey.gameButtonA,
        LogicalKeyboardKey.space,
        LogicalKeyboardKey.mediaPlayPause,
      ],
      const [
        PhysicalKeyboardKey.enter,
        PhysicalKeyboardKey.numpadEnter,
        PhysicalKeyboardKey.select,
        PhysicalKeyboardKey.gameButtonA,
        PhysicalKeyboardKey.space,
        PhysicalKeyboardKey.mediaPlayPause,
      ],
    )) {
      if (!isDown) return KeyEventResult.handled;
      if (_player.totalFrames == 0) {
        unawaited(_loadInitialFrames());
      } else if (_player.ended) {
        _player.restart();
      } else {
        _player.toggle();
      }
      _showHint();
      return KeyEventResult.handled;
    }
    if (_match(
      event,
      const [LogicalKeyboardKey.mediaTrackNext],
      const [PhysicalKeyboardKey.mediaTrackNext],
    )) {
      _player.pause();
      _player.step(1);
      return KeyEventResult.handled;
    }
    if (_match(
      event,
      const [LogicalKeyboardKey.mediaTrackPrevious],
      const [PhysicalKeyboardKey.mediaTrackPrevious],
    )) {
      _player.pause();
      _player.step(-1);
      return KeyEventResult.handled;
    }
    if (_match(
      event,
      const [
        LogicalKeyboardKey.escape,
        LogicalKeyboardKey.backspace,
        LogicalKeyboardKey.goBack,
        LogicalKeyboardKey.browserBack,
      ],
      const [
        PhysicalKeyboardKey.escape,
        PhysicalKeyboardKey.backspace,
        PhysicalKeyboardKey.browserBack,
      ],
    )) {
      if (isDown) Navigator.of(context).maybePop();
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final frame = _player.frame;
    return Focus(
      focusNode: _focus,
      autofocus: true,
      onKeyEvent: _onKey,
      child: Scaffold(
        backgroundColor: const Color(0xFF05060A),
        body: frame == null
            ? Center(
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    if (_preparing)
                      const CircularProgressIndicator(strokeWidth: 2.6),
                    if (_preparing) SizedBox(height: m.px(14)),
                    Text(
                      tr('tv.photo.journey.replay.preparing'),
                      style: TextStyle(
                        fontSize: m.px(16),
                        color: Colors.white70,
                      ),
                    ),
                  ],
                ),
              )
            : Stack(
                fit: StackFit.expand,
                children: [
                  _buildBackdrop(m, frame),
                  Center(child: _buildMainImage(m, frame)),
                  Positioned(
                    top: 0,
                    left: 0,
                    right: 0,
                    child: _buildTop(context, m, frame),
                  ),
                  Positioned(
                    left: 0,
                    right: 0,
                    bottom: 0,
                    child: _buildBottom(context, m, frame),
                  ),
                  if (_infoVisible)
                    Positioned(
                      top: 0,
                      right: 0,
                      bottom: 0,
                      width: MediaQuery.sizeOf(context).width * 0.4,
                      child: _buildInfoPanel(context, m, frame),
                    ),
                ],
              ),
      ),
    );
  }

  Widget _buildBackdrop(TvMetrics m, PhotoJourneyFrame frame) {
    final headers = ApiSession.instance.authHeaders;
    return Stack(
      fit: StackFit.expand,
      children: [
        const ColoredBox(color: Color(0xFF05060A)),
        ImageFiltered(
          imageFilter: ui.ImageFilter.blur(sigmaX: 28, sigmaY: 28),
          child: Image.network(
            tvThumbUrlOfPath(frame.path, size: 64),
            headers: headers,
            fit: BoxFit.cover,
            gaplessPlayback: true,
            errorBuilder: (_, _, _) => const SizedBox.shrink(),
          ),
        ),
        ColoredBox(color: Colors.black.withValues(alpha: 0.78)),
      ],
    );
  }

  Widget _buildMainImage(TvMetrics m, PhotoJourneyFrame frame) {
    final headers = ApiSession.instance.authHeaders;
    return Image.network(
      tvThumbUrlOfPath(frame.path, size: 1280),
      headers: headers,
      fit: BoxFit.contain,
      gaplessPlayback: true,
      errorBuilder: (_, _, _) => Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Icon(Icons.broken_image_outlined, size: m.px(56), color: Colors.white54),
          SizedBox(height: m.px(10)),
          Text(
            tr('tv.photo.viewer.notFound'),
            style: TextStyle(fontSize: m.px(16), color: Colors.white70),
          ),
        ],
      ),
    );
  }

  Widget _buildTop(BuildContext context, TvMetrics m, PhotoJourneyFrame frame) {
    final scheme = Theme.of(context).colorScheme;
    final stop = _player.currentStop;
    final place = _framePlace(frame);
    final subtitle = stop == null
        ? place
        : '${_stopSeq(stop)}/${widget.detail.stops.length} · ${stop.name.isEmpty ? place : stop.name}';
    return Padding(
      padding: EdgeInsets.symmetric(horizontal: m.px(28), vertical: m.px(20)),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            widget.detail.trip.title,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              fontSize: m.px(22),
              fontWeight: FontWeight.w800,
              color: Colors.white,
              shadows: const [Shadow(color: Colors.black87, blurRadius: 8)],
            ),
          ),
          SizedBox(height: m.px(4)),
          Text(
            subtitle,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              fontSize: m.px(14),
              fontWeight: FontWeight.w600,
              color: scheme.primary.withValues(alpha: 0.95),
              shadows: const [Shadow(color: Colors.black87, blurRadius: 8)],
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildBottom(
    BuildContext context,
    TvMetrics m,
    PhotoJourneyFrame frame,
  ) {
    final scheme = Theme.of(context).colorScheme;
    final stop = _player.currentStop;
    final place = _framePlace(frame);
    final parts = <String>[
      if (_dateTime(frame.at).isNotEmpty) _dateTime(frame.at),
      if (place.isNotEmpty) place,
      if (stop != null)
        '${tr('tv.photo.journey.stops')} ${_stopSeq(stop)}/${widget.detail.stops.length}',
    ];
    return Padding(
      padding: EdgeInsets.fromLTRB(m.px(28), 0, m.px(28), m.px(18)),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: MainAxisSize.min,
        children: [
          Row(
            crossAxisAlignment: CrossAxisAlignment.end,
            children: [
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Text(
                      parts.join(' · '),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: m.px(14),
                        fontWeight: FontWeight.w600,
                        color: Colors.white.withValues(alpha: 0.86),
                        shadows: const [Shadow(color: Colors.black87, blurRadius: 8)],
                      ),
                    ),
                  ],
                ),
              ),
              SizedBox(width: m.px(16)),
              _buildMiniMap(context, m),
            ],
          ),
          SizedBox(height: m.px(12)),
          AnimatedBuilder(
            animation: _player,
            builder: (context, _) => _buildProgress(context, m),
          ),
          SizedBox(height: m.px(8)),
          Row(
            children: [
              Expanded(
                child: AnimatedBuilder(
                  animation: _player,
                  builder: (context, _) {
                    final status = _player.ended
                        ? tr('tv.photo.journey.replay.ended')
                        : (_player.playing
                              ? tr('tv.photo.journey.replay.playing')
                              : tr('tv.photo.journey.replay.paused'));
                    final counter = tr('tv.photo.journey.replay.frameCounter', {
                      'current': _player.frameIndex + 1,
                      'total': _player.totalFrames,
                    });
                    return Text(
                      '$counter · $status',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: m.px(13),
                        color: Colors.white.withValues(alpha: 0.82),
                      ),
                    );
                  },
                ),
              ),
              SizedBox(width: m.px(16)),
              AnimatedOpacity(
                opacity: _hintVisible ? 1 : 0,
                duration: const Duration(milliseconds: 220),
                child: Text(
                  tr('tv.photo.journey.replay.hint'),
                  style: TextStyle(
                    fontSize: m.px(12),
                    color: Colors.white.withValues(alpha: 0.62),
                  ),
                ),
              ),
            ],
          ),
          SizedBox(height: m.px(4)),
          // 细线颜色引一下主题，保持与查看器一致的强调色
          Container(height: 1, color: scheme.primary.withValues(alpha: 0.0)),
        ],
      ),
    );
  }

  Widget _buildProgress(BuildContext context, TvMetrics m) {
    final scheme = Theme.of(context).colorScheme;
    final ranges = _player.stopRanges;
    final total = _player.totalFrames;
    if (ranges.isEmpty || total == 0) {
      return ClipRRect(
        borderRadius: BorderRadius.circular(99),
        child: LinearProgressIndicator(
          value: _player.progress,
          minHeight: m.px(6),
          backgroundColor: Colors.white.withValues(alpha: 0.16),
          valueColor: AlwaysStoppedAnimation<Color>(scheme.primary),
        ),
      );
    }
    final pos = _player.progress * total;
    final currentIndex = _player.frameIndex;
    return SizedBox(
      height: m.px(6),
      child: Row(
        children: [
          for (final range in ranges) ...[
            if (range.first != ranges.first.first) SizedBox(width: m.px(2)),
            Expanded(
              flex: range.count,
              child: ClipRRect(
                borderRadius: BorderRadius.circular(99),
                child: ColoredBox(
                  color: Colors.white.withValues(alpha: 0.16),
                  child: Align(
                    alignment: Alignment.centerLeft,
                    child: FractionallySizedBox(
                      widthFactor: ((pos - range.first) / range.count).clamp(
                        0.0,
                        1.0,
                      ),
                      child: ColoredBox(
                        color: currentIndex >= range.first && currentIndex <= range.last
                            ? scheme.primary
                            : scheme.primary.withValues(alpha: 0.55),
                        child: SizedBox(height: m.px(6)),
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildMiniMap(BuildContext context, TvMetrics m) {
    final scheme = Theme.of(context).colorScheme;
    final detail = widget.detail;
    final points = <LatLng>[];
    for (final leg in detail.legs) {
      for (final p in leg.path) {
        points.add(LatLng(p.latitude, p.longitude));
      }
    }
    if (points.isEmpty) {
      for (final s in detail.stops) {
        points.add(LatLng(s.latitude, s.longitude));
      }
    }
    if (points.isEmpty) return const SizedBox.shrink();
    final current = _player.currentStop;
    return ClipRRect(
      borderRadius: BorderRadius.circular(m.px(14)),
      child: Container(
        width: m.px(416),
        height: m.px(248),
        decoration: BoxDecoration(
          color: Colors.black.withValues(alpha: 0.55),
          border: Border.all(color: Colors.white.withValues(alpha: 0.10)),
        ),
        child: ExcludeSemantics(
          child: IgnorePointer(
            child: FlutterMap(
              mapController: _map,
              options: MapOptions(
                initialCenter: current != null
                    ? LatLng(current.latitude, current.longitude)
                    : points.first,
                initialZoom: 12,
                initialCameraFit: CameraFit.coordinates(
                  coordinates: points,
                  padding: EdgeInsets.all(m.px(20)),
                  maxZoom: 13,
                ),
                minZoom: 2,
                maxZoom: 16,
                interactionOptions: const InteractionOptions(
                  flags: InteractiveFlag.none,
                ),
                onMapReady: () {
                  _mapReady = true;
                  Future<void>.delayed(const Duration(milliseconds: 60), () {
                    if (mounted) _followMap();
                  });
                },
              ),
              children: [
                TileLayer(
                  urlTemplate: tileProxyTemplate(withToken: true),
                  userAgentPackageName: 'com.colanas.os',
                  maxNativeZoom: 18,
                ),
                if (points.length > 1)
                  PolylineLayer(
                    polylines: [
                      Polyline(
                        points: points,
                        strokeWidth: 3,
                        color: scheme.primary,
                        borderStrokeWidth: 1.2,
                        borderColor: Colors.black26,
                      ),
                    ],
                  ),
                MarkerLayer(
                  markers: [
                    for (var i = 0; i < detail.stops.length; i += 1)
                      Marker(
                        point: LatLng(
                          detail.stops[i].latitude,
                          detail.stops[i].longitude,
                        ),
                        width: current?.id == detail.stops[i].id
                            ? m.px(24)
                            : m.px(12),
                        height: current?.id == detail.stops[i].id
                            ? m.px(24)
                            : m.px(12),
                        child: Container(
                          decoration: BoxDecoration(
                            shape: BoxShape.circle,
                            color: current?.id == detail.stops[i].id
                                ? scheme.primary
                                : Colors.white70,
                            border: Border.all(
                              color: Colors.black45,
                              width: 1.2,
                            ),
                          ),
                        ),
                      ),
                  ],
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildInfoPanel(
    BuildContext context,
    TvMetrics m,
    PhotoJourneyFrame frame,
  ) {
    final stop = _player.currentStop;
    final labelStyle = TextStyle(
      fontSize: m.px(14),
      color: Colors.white.withValues(alpha: 0.56),
    );
    final valueStyle = TextStyle(
      fontSize: m.px(15),
      color: Colors.white.withValues(alpha: 0.94),
      height: 1.4,
    );
    final rows = <(String, String)>[
      (tr('tv.photo.journey.title'), widget.detail.trip.title),
      (tr('tv.photo.journey.stops'), stop == null
          ? tr('tv.photo.journey.replay.onTheWay')
          : '${_stopSeq(stop)}/${widget.detail.stops.length} · ${stop.name}'),
      (tr('photo.info.takenAt'), _dateTime(frame.at)),
      if (_framePlace(frame).isNotEmpty)
        (tr('tv.photo.journey.replay.place'), _framePlace(frame)),
      if (frame.latitude != null && frame.longitude != null)
        (
          tr('photo.info.gps'),
          '${frame.latitude!.toStringAsFixed(5)}, ${frame.longitude!.toStringAsFixed(5)}',
        ),
      (
        tr('tv.photo.home.timeline'),
        tr('tv.photo.journey.replay.frameCounter', {
          'current': _player.frameIndex + 1,
          'total': _player.totalFrames,
        }),
      ),
    ];
    return DecoratedBox(
      decoration: BoxDecoration(
        color: Colors.black.withValues(alpha: 0.74),
        border: Border(
          left: BorderSide(color: Colors.white.withValues(alpha: 0.08)),
        ),
      ),
      child: Padding(
        padding: EdgeInsets.fromLTRB(m.px(26), m.px(72), m.px(26), m.px(24)),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              tr('photo.info.title'),
              style: TextStyle(
                fontSize: m.px(20),
                fontWeight: FontWeight.w700,
                color: Colors.white,
              ),
            ),
            SizedBox(height: m.px(14)),
            Expanded(
              child: ListView.separated(
                padding: EdgeInsets.zero,
                itemCount: rows.length,
                separatorBuilder: (_, _) => SizedBox(height: m.px(12)),
                itemBuilder: (context, i) => Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(rows[i].$1, style: labelStyle),
                    SizedBox(height: m.px(3)),
                    Text(rows[i].$2, style: valueStyle),
                  ],
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}