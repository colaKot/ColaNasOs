import 'dart:async';
import 'dart:ui' as ui;

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../../core/session.dart';
import '../tv_focus.dart';
import 'tv_photo_widgets.dart';

/// 屏保 / 相框模式（P2）：全屏常驻轮播照片 + 大时钟。
///
/// - 进入先选来源（全部照片 / 最近旅程 / 那年今日 / 人物），选好即自动播放；
/// - 播放中每 8 秒换一张；`OK` 暂停/继续，`← / →` 上一张/下一张并重置计时；
/// - `返回` 退出到相册首页；
/// - 没有 BGM（设计稿把 BGM 列为后续，这里不额外占用音乐播放服务）。
class TvPhotoScreensaverPage extends StatefulWidget {
  const TvPhotoScreensaverPage({super.key});

  static Future<void> open(BuildContext context) {
    return Navigator.of(context).push(
      MaterialPageRoute<void>(
        fullscreenDialog: true,
        builder: (_) => const TvPhotoScreensaverPage(),
      ),
    );
  }

  @override
  State<TvPhotoScreensaverPage> createState() => _TvPhotoScreensaverPageState();
}

enum _SaverSource { all, journey, onThisDay, people }

class _TvPhotoScreensaverPageState extends State<TvPhotoScreensaverPage> {
  static const int _photoSeconds = 8;

  final FocusNode _focus = FocusNode(debugLabel: 'tv-photo-saver');
  Timer? _clock;
  Timer? _hintTimer;
  int _pickIndex = 0;
  _SaverSource? _source;
  List<PhotoItem> _items = const <PhotoItem>[];
  int _index = 0;
  int _seconds = 0;
  bool _loading = false;
  bool _failed = false;
  bool _paused = false;
  bool _hintVisible = true;
  DateTime _now = DateTime.now();

  ApiClient get _client => ApiSession.instance.client;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) _focus.requestFocus();
    });
  }

  @override
  void dispose() {
    _clock?.cancel();
    _hintTimer?.cancel();
    _focus.dispose();
    super.dispose();
  }

  static String _label(_SaverSource source) => switch (source) {
    _SaverSource.all => tr('tv.photo.saver.all'),
    _SaverSource.journey => tr('tv.photo.saver.journey'),
    _SaverSource.onThisDay => tr('tv.photo.saver.onThisDay'),
    _SaverSource.people => tr('tv.photo.saver.people'),
  };

  static String _hint(_SaverSource source) => switch (source) {
    _SaverSource.all => tr('tv.photo.saver.allHint'),
    _SaverSource.journey => tr('tv.photo.saver.journeyHint'),
    _SaverSource.onThisDay => tr('tv.photo.saver.onThisDayHint'),
    _SaverSource.people => tr('tv.photo.saver.peopleHint'),
  };

  Future<void> _start(_SaverSource source) async {
    setState(() {
      _source = source;
      _loading = true;
      _failed = false;
      _items = const <PhotoItem>[];
      _index = 0;
      _seconds = 0;
      _paused = false;
    });
    try {
      final loaded = await _loadSource(source);
      if (!mounted) return;
      final filtered = [
        for (final item in loaded)
          if (item.mediaKind != 'video') item,
      ];
      setState(() {
        _items = filtered;
        _loading = false;
        _failed = false;
      });
      if (filtered.isNotEmpty) {
        _startClock();
        _preload(1);
      }
    } catch (_) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _failed = true;
      });
    }
  }

  Future<List<PhotoItem>> _loadSource(_SaverSource source) async {
    switch (source) {
      case _SaverSource.all:
        final res = await _client.photoTimeline(limit: 120);
        return res.items;
      case _SaverSource.journey:
        final trips = await _client.photoJourneyTrips(limit: 1, sort: 'time');
        if (trips.items.isEmpty) return const <PhotoItem>[];
        final frames = await _client.photoJourneyFrames(
          id: trips.items.first.id,
          limit: 120,
        );
        return [for (final f in frames.items) _frameToPhoto(f)];
      case _SaverSource.onThisDay:
        final now = DateTime.now();
        final res = await _client.photoOnThisDay(
          month: now.month,
          day: now.day,
          perYear: 60,
        );
        return [for (final year in res.years) ...year.items];
      case _SaverSource.people:
        final clusters = await _client.photoFaceClusters(
          limit: 5,
          namedOnly: true,
        );
        for (final cluster in clusters.items) {
          if ((cluster.name ?? '').trim().isEmpty) continue;
          final faces = await _client.photoFaces(id: cluster.id, limit: 120);
          final out = <PhotoItem>[];
          final ids = <String>{};
          for (final face in faces.items) {
            if (ids.add(face.photoId)) out.add(_faceToPhoto(face));
          }
          if (out.isNotEmpty) return out;
        }
        return const <PhotoItem>[];
    }
  }

  static PhotoItem _frameToPhoto(PhotoJourneyFrame f) => PhotoItem(
    id: f.id,
    libraryId: '',
    path: f.path,
    takenAt: f.at,
    size: 0,
    width: f.width,
    height: f.height,
    mime: 'image/jpeg',
    favorite: false,
    mediaKind: f.mediaKind,
    durationMs: null,
    liveKind: '',
  );

  static PhotoItem _faceToPhoto(PhotoFaceItem face) => PhotoItem(
    id: face.photoId,
    libraryId: '',
    path: face.path,
    takenAt: face.takenAt,
    size: 0,
    width: null,
    height: null,
    mime: 'image/jpeg',
    favorite: false,
    mediaKind: 'image',
    durationMs: null,
    liveKind: '',
  );

  void _startClock() {
    _clock?.cancel();
    _clock = Timer.periodic(const Duration(seconds: 1), (_) {
      if (!mounted) return;
      if (_paused) {
        setState(() => _now = DateTime.now());
        return;
      }
      final next = _seconds + 1;
      if (next >= _photoSeconds) {
        _step(1, restartClock: true);
      } else {
        setState(() {
          _seconds = next;
          _now = DateTime.now();
        });
      }
    });
    _hintTimer?.cancel();
    _hintTimer = Timer(const Duration(seconds: 6), () {
      if (mounted) setState(() => _hintVisible = false);
    });
  }

  void _showHint() {
    _hintTimer?.cancel();
    if (!_hintVisible && mounted) setState(() => _hintVisible = true);
    _hintTimer = Timer(const Duration(seconds: 4), () {
      if (mounted) setState(() => _hintVisible = false);
    });
  }

  void _step(int delta, {bool restartClock = false}) {
    if (_items.isEmpty) return;
    final next = (_index + delta) % _items.length;
    setState(() {
      _index = next < 0 ? next + _items.length : next;
      _seconds = 0;
      _now = DateTime.now();
    });
    _preload(1);
  }

  void _preload(int delta) {
    if (_items.isEmpty) return;
    final i = (_index + delta) % _items.length;
    final path = _items[i].path;
    unawaited(
      precacheImage(
        NetworkImage(
          tvThumbUrlOfPath(path, size: 1280),
          headers: ApiSession.instance.authHeaders,
        ),
        context,
      ).catchError((_) {}),
    );
  }

  static bool _match(KeyEvent event, List<LogicalKeyboardKey> logical,
      List<PhysicalKeyboardKey> physical) {
    return logical.contains(event.logicalKey) ||
        physical.contains(event.physicalKey);
  }

  KeyEventResult _onKey(FocusNode node, KeyEvent event) {
    if (event is KeyUpEvent) return KeyEventResult.ignored;
    final isDown = event is KeyDownEvent;
    if (!isDown) return KeyEventResult.ignored;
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
      Navigator.of(context).maybePop();
      return KeyEventResult.handled;
    }
    final ok = _match(
      event,
      const [
        LogicalKeyboardKey.enter,
        LogicalKeyboardKey.numpadEnter,
        LogicalKeyboardKey.select,
        LogicalKeyboardKey.gameButtonA,
        LogicalKeyboardKey.space,
      ],
      const [
        PhysicalKeyboardKey.enter,
        PhysicalKeyboardKey.numpadEnter,
        PhysicalKeyboardKey.select,
        PhysicalKeyboardKey.gameButtonA,
        PhysicalKeyboardKey.space,
      ],
    );
    if (_source == null) {
      if (_match(
        event,
        const [LogicalKeyboardKey.arrowLeft, LogicalKeyboardKey.arrowRight],
        const [PhysicalKeyboardKey.arrowLeft, PhysicalKeyboardKey.arrowRight],
      )) {
        final delta = event.logicalKey == LogicalKeyboardKey.arrowLeft ||
                event.physicalKey == PhysicalKeyboardKey.arrowLeft
            ? -1
            : 1;
        setState(() {
          _pickIndex = (_pickIndex + delta + _SaverSource.values.length) %
              _SaverSource.values.length;
        });
        return KeyEventResult.handled;
      }
      if (_match(
        event,
        const [LogicalKeyboardKey.arrowUp, LogicalKeyboardKey.arrowDown],
        const [PhysicalKeyboardKey.arrowUp, PhysicalKeyboardKey.arrowDown],
      )) {
        return KeyEventResult.handled;
      }
      if (ok) {
        _start(_SaverSource.values[_pickIndex]);
        return KeyEventResult.handled;
      }
      return KeyEventResult.ignored;
    }
    if (_loading) return KeyEventResult.handled;
    if (_failed || _items.isEmpty) {
      if (ok) {
        final source = _source;
        if (source != null) _start(source);
      }
      return KeyEventResult.handled;
    }
    if (ok) {
      setState(() => _paused = !_paused);
      _showHint();
      return KeyEventResult.handled;
    }
    if (_match(
      event,
      const [LogicalKeyboardKey.arrowLeft],
      const [PhysicalKeyboardKey.arrowLeft],
    )) {
      _step(-1);
      _showHint();
      return KeyEventResult.handled;
    }
    if (_match(
      event,
      const [LogicalKeyboardKey.arrowRight],
      const [PhysicalKeyboardKey.arrowRight],
    )) {
      _step(1);
      _showHint();
      return KeyEventResult.handled;
    }
    return KeyEventResult.handled;
  }

  @override
  Widget build(BuildContext context) {
    return Focus(
      focusNode: _focus,
      autofocus: true,
      onKeyEvent: _onKey,
      child: Scaffold(
        backgroundColor: const Color(0xFF05060A),
        body: _source == null
            ? _buildPicker(context)
            : _buildPlayer(context),
      ),
    );
  }

  Widget _buildPicker(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    return Center(
      child: ConstrainedBox(
        constraints: BoxConstraints(maxWidth: m.px(1280)),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text(
              tr('tv.photo.saver.title'),
              style: TextStyle(
                fontSize: m.px(34),
                fontWeight: FontWeight.w800,
                color: Colors.white,
              ),
            ),
            SizedBox(height: m.px(8)),
            Text(
              tr('tv.photo.saver.pick'),
              style: TextStyle(
                fontSize: m.px(16),
                color: Colors.white70,
              ),
            ),
            SizedBox(height: m.px(24)),
            Wrap(
              spacing: m.px(20),
              runSpacing: m.px(20),
              children: [
                for (var i = 0; i < _SaverSource.values.length; i += 1)
                  _SaverSourceCard(
                    source: _SaverSource.values[i],
                    index: i,
                    selected: i == _pickIndex,
                    m: m,
                    scheme: scheme,
                  ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildPlayer(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    if (_loading) {
      return const Center(child: CircularProgressIndicator());
    }
    if (_failed || _items.isEmpty) {
      return Center(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(
              Icons.slideshow_outlined,
              size: m.px(56),
              color: Colors.white54,
            ),
            SizedBox(height: m.px(14)),
            Text(
              tr(_failed
                  ? 'tv.photo.saver.loadFailed'
                  : 'tv.photo.saver.empty'),
              style: TextStyle(fontSize: m.px(18), color: Colors.white70),
            ),
            SizedBox(height: m.px(8)),
            Text(
              tr('tv.photo.saver.pauseHint'),
              style: TextStyle(fontSize: m.px(13), color: Colors.white54),
            ),
          ],
        ),
      );
    }
    final item = _items[_index];
    final headers = ApiSession.instance.authHeaders;
    String two(int n) => n.toString().padLeft(2, '0');
    final timeText = '${two(_now.hour)}:${two(_now.minute)}';
    final dateText = '${_now.year}-${two(_now.month)}-${two(_now.day)}';
    return Stack(
      fit: StackFit.expand,
      children: [
        const ColoredBox(color: Color(0xFF05060A)),
        ImageFiltered(
          imageFilter: ui.ImageFilter.blur(sigmaX: 34, sigmaY: 34),
          child: Image.network(
            tvThumbUrlOfPath(item.path, size: 64),
            headers: headers,
            fit: BoxFit.cover,
            gaplessPlayback: true,
            errorBuilder: (_, _, _) => const SizedBox.shrink(),
          ),
        ),
        ColoredBox(color: Colors.black.withValues(alpha: 0.72)),
        Center(
          child: Image.network(
            tvThumbUrlOfPath(item.path, size: 1280),
            headers: headers,
            fit: BoxFit.contain,
            gaplessPlayback: true,
            errorBuilder: (_, _, _) => Icon(
              Icons.broken_image_outlined,
              size: m.px(56),
              color: Colors.white38,
            ),
          ),
        ),
        Positioned(
          left: m.px(56),
          bottom: m.px(44),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(
                timeText,
                style: TextStyle(
                  fontSize: m.px(88),
                  fontWeight: FontWeight.w200,
                  height: 1.0,
                  letterSpacing: 2,
                  color: Colors.white.withValues(alpha: 0.94),
                  shadows: const [Shadow(color: Colors.black54, blurRadius: 18)],
                ),
              ),
              SizedBox(height: m.px(6)),
              Text(
                dateText,
                style: TextStyle(
                  fontSize: m.px(20),
                  fontWeight: FontWeight.w500,
                  color: Colors.white.withValues(alpha: 0.78),
                  shadows: const [Shadow(color: Colors.black54, blurRadius: 12)],
                ),
              ),
            ],
          ),
        ),
        Positioned(
          left: m.px(56),
          top: m.px(44),
          child: Container(
            padding: EdgeInsets.symmetric(
              horizontal: m.px(14),
              vertical: m.px(8),
            ),
            decoration: BoxDecoration(
              color: Colors.black.withValues(alpha: 0.42),
              borderRadius: BorderRadius.circular(99),
              border: Border.all(color: Colors.white.withValues(alpha: 0.14)),
            ),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Icon(
                  Icons.slideshow_outlined,
                  size: m.px(16),
                  color: scheme.primary,
                ),
                SizedBox(width: m.px(8)),
                Text(
                  _label(_source!),
                  style: TextStyle(
                    fontSize: m.px(14),
                    fontWeight: FontWeight.w600,
                    color: Colors.white.withValues(alpha: 0.9),
                  ),
                ),
                SizedBox(width: m.px(10)),
                Text(
                  '${_index + 1} / ${_items.length}',
                  style: TextStyle(
                    fontSize: m.px(12),
                    color: Colors.white.withValues(alpha: 0.58),
                  ),
                ),
              ],
            ),
          ),
        ),
        if (_paused)
          Positioned(
            right: m.px(56),
            top: m.px(44),
            child: Container(
              padding: EdgeInsets.symmetric(
                horizontal: m.px(12),
                vertical: m.px(7),
              ),
              decoration: BoxDecoration(
                color: Colors.black.withValues(alpha: 0.42),
                borderRadius: BorderRadius.circular(99),
              ),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Icon(Icons.pause_rounded, size: m.px(16), color: Colors.white70),
                  SizedBox(width: m.px(6)),
                  Text(
                    tr('tv.photo.saver.paused'),
                    style: TextStyle(fontSize: m.px(12), color: Colors.white70),
                  ),
                ],
              ),
            ),
          ),
        Positioned(
          right: m.px(56),
          bottom: m.px(44),
          child: AnimatedOpacity(
            opacity: _hintVisible ? 1 : 0,
            duration: const Duration(milliseconds: 300),
            child: Text(
              tr('tv.photo.saver.pauseHint'),
              style: TextStyle(
                fontSize: m.px(13),
                color: Colors.white.withValues(alpha: 0.62),
                shadows: const [Shadow(color: Colors.black54, blurRadius: 10)],
              ),
            ),
          ),
        ),
      ],
    );
  }
}

class _SaverSourceCard extends StatelessWidget {
  const _SaverSourceCard({
    required this.source,
    required this.index,
    required this.selected,
    required this.m,
    required this.scheme,
  });

  final _SaverSource source;
  final int index;
  final bool selected;
  final TvMetrics m;
  final ColorScheme scheme;

  IconData get _icon => switch (source) {
    _SaverSource.all => Icons.photo_library_outlined,
    _SaverSource.journey => Icons.explore_outlined,
    _SaverSource.onThisDay => Icons.calendar_today_outlined,
    _SaverSource.people => Icons.groups_2_outlined,
  };

  @override
  Widget build(BuildContext context) {
    final width = m.px(300);
    return AnimatedContainer(
      duration: const Duration(milliseconds: 160),
      curve: Curves.easeOutCubic,
      width: width,
      height: m.px(190),
      padding: EdgeInsets.all(m.px(22)),
      decoration: BoxDecoration(
        borderRadius: BorderRadius.circular(m.px(20)),
        color: selected
            ? scheme.primary.withValues(alpha: 0.20)
            : Colors.white.withValues(alpha: 0.055),
        border: Border.all(
          color: selected
              ? scheme.primary
              : Colors.white.withValues(alpha: 0.10),
          width: selected ? 3 : 1,
        ),
        boxShadow: selected
            ? [
                BoxShadow(
                  color: scheme.primary.withValues(alpha: 0.45),
                  blurRadius: 22,
                  spreadRadius: 2,
                ),
              ]
            : null,
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Container(
            width: m.px(52),
            height: m.px(52),
            decoration: BoxDecoration(
              borderRadius: BorderRadius.circular(m.px(14)),
              color: scheme.primary.withValues(alpha: 0.22),
            ),
            child: Icon(_icon, size: m.px(28), color: scheme.primary),
          ),
          const Spacer(),
          Text(
            _TvPhotoScreensaverPageState._label(source),
            style: TextStyle(
              fontSize: m.px(24),
              fontWeight: FontWeight.w800,
              color: Colors.white,
            ),
          ),
          SizedBox(height: m.px(6)),
          Text(
            _TvPhotoScreensaverPageState._hint(source),
            maxLines: 2,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              fontSize: m.px(14),
              color: Colors.white.withValues(alpha: 0.62),
            ),
          ),
        ],
      ),
    );
  }
}