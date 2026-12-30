import 'dart:async';
import 'dart:ui' as ui;

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:media_kit/media_kit.dart';
import 'package:media_kit_video/media_kit_video.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_media/nas_media.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../../core/session.dart';
import '../../photo/photo_media.dart';
import '../../photo/photo_video_page.dart';
import '../tv_focus.dart';
import 'tv_photo_slideshow_progress.dart';
import 'tv_photo_transition.dart';
import 'tv_photo_widgets.dart';

/// 全屏查看器的 feed 来源（grid 里传进来的那段列表 + 可选续翻）。
class TvViewerSource {
  TvViewerSource({
    required this.items,
    this.loadMore,
    required this.title,
    this.subtitle,
  });

  /// 活列表：续翻时由 feed 追加/替换，查看器每次 setState 重新读长度。
  final List<PhotoItem> items;
  final Future<bool> Function()? loadMore;
  final String title;
  final String? subtitle;
}

/// 全屏查看器（设计稿 §5.8）：没有任何可聚焦按钮，只有两个开关。
///
/// | 键 | 行为 |
/// | ← / → | 上一张 / 下一张（幻灯片中 → 停；信息面板开着 → 自动收起） |
/// | OK / 媒体播放暂停 | 幻灯片 开/关（5s 一张，尾部循环）；视频项 = 打开 PhotoVideoPage |
/// | ↑ | 信息面板 开/关 |
/// | 返回 | 直接退出，回原网格原位置 |
class TvPhotoViewerPage extends StatefulWidget {
  const TvPhotoViewerPage({
    super.key,
    required this.source,
    required this.initialIndex,
    this.slideInterval = const Duration(seconds: 5),
  });

  final TvViewerSource source;
  final int initialIndex;

  /// 幻灯片每张停留时长（默认 5 秒；测试可注入更短时长）。
  final Duration slideInterval;

  static Future<void> open(
    BuildContext context,
    TvViewerSource source,
    int index,
  ) {
    return Navigator.of(context).push(
      MaterialPageRoute<void>(
        fullscreenDialog: true,
        builder: (_) => TvPhotoViewerPage(source: source, initialIndex: index),
      ),
    );
  }

  @override
  State<TvPhotoViewerPage> createState() => _TvPhotoViewerPageState();
}

class _TvPhotoViewerPageState extends State<TvPhotoViewerPage>
    with SingleTickerProviderStateMixin {
  final FocusNode _focus = FocusNode(debugLabel: 'tv-photo-viewer');

  late int _index;
  bool _slideshow = false;
  AnimationController? _slideController;
  final Set<String> _preloading = <String>{};
  bool _infoVisible = false;
  bool _infoLoading = false;
  bool _infoFailed = false;
  Map<String, dynamic>? _exif;
  Map<String, dynamic>? _ai;
  String? _infoItemId;

  bool _hintVisible = true;
  Timer? _hintTimer;
  DateTime? _lastStepAt;
  bool _loadingMore = false;

  // 实况照片（P1）：切到该张自动静音播一次，播完回静态；不循环、不需要按键。
  Player? _livePlayer;
  VideoController? _liveController;
  final List<StreamSubscription<dynamic>> _liveSubs =
      <StreamSubscription<dynamic>>[];
  String? _liveItemId;
  bool _livePlaying = false;

  List<PhotoItem> get _items => widget.source.items;

  @override
  void initState() {
    super.initState();
    _index = _items.isEmpty
        ? 0
        : widget.initialIndex.clamp(0, _items.length - 1);
    _showHint(seconds: 5);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      _focus.requestFocus();
      _preloadAround();
      if (_items.isNotEmpty) _maybeLoadMore();
      _maybePlayLive(_item);
    });
  }

  @override
  void dispose() {
    _stopLive();
    _focus.dispose();
    _slideController?.dispose();
    _hintTimer?.cancel();
    super.dispose();
  }

  void _stopLive() {
    for (final sub in _liveSubs) {
      unawaited(sub.cancel());
    }
    _liveSubs.clear();
    final player = _livePlayer;
    _livePlayer = null;
    _liveController = null;
    _liveItemId = null;
    _livePlaying = false;
    if (player != null) {
      unawaited(player.dispose());
    }
  }

  void _maybePlayLive(PhotoItem? item) {
    if (item == null || isVideoItem(item) || !isLiveItem(item)) {
      if (_livePlayer != null) {
        _stopLive();
        if (mounted) setState(() {});
      }
      return;
    }
    if (_liveItemId == item.id) return;
    _stopLive();
    final player = Player();
    final controller = VideoController(player);
    _livePlayer = player;
    _liveController = controller;
    _liveItemId = item.id;
    _livePlaying = true;
    _liveSubs.add(
      player.stream.completed.listen((done) {
        if (!done || !mounted || _liveItemId != item.id) return;
        setState(() => _livePlaying = false);
      }),
    );
    unawaited(player.setVolume(0));
    final url = MediaUrls(ApiSession.instance.baseUrl).livePhoto(item.id);
    unawaited(
      player
          .open(Media(url, httpHeaders: ApiSession.instance.authHeaders))
          .catchError((_) {
            if (!mounted || _liveItemId != item.id) return;
            setState(() => _livePlaying = false);
          }),
    );
    if (mounted) setState(() {});
  }

  PhotoItem? get _item {
    if (_items.isEmpty) return null;
    final i = _index.clamp(0, _items.length - 1);
    return _items[i];
  }

  void _showHint({int seconds = 2}) {
    _hintTimer?.cancel();
    if (!_hintVisible && mounted) {
      setState(() => _hintVisible = true);
    } else {
      _hintVisible = true;
    }
    _hintTimer = Timer(Duration(seconds: seconds), () {
      if (mounted) setState(() => _hintVisible = false);
    });
  }

  void _precacheUrl(String url, BuildContext context) {
    if (url.isEmpty || !_preloading.add(url)) return;
    final headers = ApiSession.instance.authHeaders;
    unawaited(
      precacheImage(NetworkImage(url, headers: headers), context)
          .catchError((_) {})
          .whenComplete(() => _preloading.remove(url)),
    );
  }

  void _preloadAround() {
    final item = _item;
    if (item == null) return;
    // 当前项先垫 320 缩略图（大图慢时也不黑屏）。
    if (!isVideoItem(item)) {
      _precacheUrl(tvThumbUrl(item, size: 320), context);
    }
    for (final delta in <int>[-2, -1, 1, 2]) {
      final i = _index + delta;
      if (i < 0 || i >= _items.length) continue;
      final neighbor = _items[i];
      if (isVideoItem(neighbor)) continue;
      _precacheUrl(tvLargeThumbUrl(neighbor, size: 1600), context);
    }
  }

  Future<void> _maybeLoadMore() async {
    final loadMore = widget.source.loadMore;
    if (loadMore == null || _loadingMore) return;
    if (_index < _items.length - 5) return;
    _loadingMore = true;
    try {
      final grew = await loadMore();
      if (!mounted) return;
      if (grew) setState(() {});
    } catch (_) {
      // 翻页失败不打断当前查看；下次切图再试。
    } finally {
      _loadingMore = false;
    }
  }

  void _go(int target) {
    if (_items.isEmpty) return;
    final next = target.clamp(0, _items.length - 1);
    if (next == _index) return;
    if (_slideshow) _stopSlideshow();
    if (_infoVisible) {
      _infoVisible = false;
    }
    setState(() {
      _index = next;
      _resetInfoState();
    });
    _showHint();
    _preloadAround();
    _maybeLoadMore();
    _stopLive();
    _maybePlayLive(_item);
  }

  void _step(int delta) {
    final now = DateTime.now();
    final last = _lastStepAt;
    if (last != null && now.difference(last).inMilliseconds < 150) {
      return;
    }
    _lastStepAt = now;
    _go(_index + delta);
  }

  void _resetInfoState() {
    _exif = null;
    _ai = null;
    _infoItemId = null;
    _infoFailed = false;
    _infoLoading = false;
  }

  void _startSlideshow() {
    if (_items.isEmpty) return;
    var controller = _slideController;
    if (controller == null) {
      controller = AnimationController(
        vsync: this,
        duration: widget.slideInterval,
      );
      controller.addStatusListener((status) {
        if (status == AnimationStatus.completed) _onSlideCompleted();
      });
      _slideController = controller;
    }
    controller.duration = widget.slideInterval;
    controller.forward(from: 0);
    setState(() => _slideshow = true);
    _preloadAround();
  }

  void _stopSlideshow() {
    _slideController?.stop();
    _slideController?.reset();
    if (_slideshow && mounted) setState(() => _slideshow = false);
  }

  void _onSlideCompleted() {
    if (!mounted || !_slideshow || _items.isEmpty) return;
    final next = (_index + 1) % _items.length;
    setState(() {
      if (_infoVisible) _infoVisible = false;
      _index = next;
      _resetInfoState();
    });
    _preloadAround();
    _maybeLoadMore();
    _stopLive();
    _maybePlayLive(_item);
    _slideController?.forward(from: 0);
  }

  void _toggleSlideshow() {
    if (_slideshow) {
      _stopSlideshow();
    } else {
      _startSlideshow();
    }
    _showHint();
  }

  Future<void> _toggleInfo() async {
    if (_infoVisible) {
      setState(() => _infoVisible = false);
      return;
    }
    final item = _item;
    if (item == null) return;
    setState(() => _infoVisible = true);
    await _loadInfo(item);
  }

  Future<void> _loadInfo(PhotoItem item) async {
    if (_infoItemId == item.id && (_exif != null || _infoFailed)) return;
    setState(() {
      _infoLoading = true;
      _infoFailed = false;
    });
    Map<String, dynamic>? exif;
    Map<String, dynamic>? ai;
    try {
      exif = await ApiSession.instance.client.photoExif(id: item.id);
    } catch (_) {
      exif = null;
    }
    try {
      ai = await _loadAiInfo(item.id);
    } catch (_) {
      ai = null;
    }
    if (!mounted) return;
    if (_item?.id != item.id) return; // 期间已切图
    setState(() {
      _infoItemId = item.id;
      _exif = exif;
      _ai = ai;
      _infoLoading = false;
      _infoFailed = exif == null;
    });
  }

  Future<Map<String, dynamic>?> _loadAiInfo(String id) async {
    final client = ApiSession.instance.client;
    final token = ApiSession.instance.token;
    final res = await client.transport.send(
      'GET',
      Uri.parse(
        '${client.baseUrl}/api/v1/photo/ai-info?id=${Uri.encodeQueryComponent(id)}',
      ),
      headers: <String, String>{
        'content-type': 'application/json',
        if (token != null && token.isNotEmpty) 'authorization': 'Bearer $token',
      },
    );
    if (!res.isOk) return null;
    final data = res.json;
    if (data is! Map) return null;
    final ai = data['ai'];
    return ai is Map ? Map<String, dynamic>.from(ai) : null;
  }

  Future<void> _openVideo(PhotoItem item) async {
    _stopSlideshow();
    _stopLive();
    final name = item.path.split('/').last;
    await Navigator.of(context).push(
      MaterialPageRoute<void>(
        builder: (_) => PhotoVideoPage(
          url: tvFilePathUrl(item),
          title: name,
          subtitle: _dateTime(item),
        ),
      ),
    );
    if (mounted) {
      _focus.requestFocus();
      _showHint();
    }
  }

  String _dateTime(PhotoItem item) {
    if (item.takenAt <= 0) return '';
    final d = DateTime.fromMillisecondsSinceEpoch(item.takenAt * 1000);
    String two(int n) => n.toString().padLeft(2, '0');
    return '${d.year}-${two(d.month)}-${two(d.day)} ${two(d.hour)}:${two(d.minute)}';
  }

  String _topLeft(PhotoItem item) {
    final dt = _dateTime(item);
    return dt;
  }

  static bool _match(KeyEvent event, List<LogicalKeyboardKey> logical,
      List<PhysicalKeyboardKey> physical) {
    return logical.contains(event.logicalKey) ||
        physical.contains(event.physicalKey);
  }

  KeyEventResult _onKey(FocusNode node, KeyEvent event) {
    if (event is KeyUpEvent) return KeyEventResult.ignored;
    final isDown = event is KeyDownEvent;
    if (_match(
      event,
      const [LogicalKeyboardKey.arrowLeft],
      const [PhysicalKeyboardKey.arrowLeft],
    )) {
      _step(-1);
      return KeyEventResult.handled;
    }
    if (_match(
      event,
      const [LogicalKeyboardKey.arrowRight],
      const [PhysicalKeyboardKey.arrowRight],
    )) {
      _step(1);
      return KeyEventResult.handled;
    }
    if (_match(
      event,
      const [LogicalKeyboardKey.arrowUp],
      const [PhysicalKeyboardKey.arrowUp],
    )) {
      if (isDown) unawaited(_toggleInfo());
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
      final item = _item;
      if (item != null && isVideoItem(item)) {
        unawaited(_openVideo(item));
      } else {
        _toggleSlideshow();
      }
      return KeyEventResult.handled;
    }
    if (_match(
      event,
      const [LogicalKeyboardKey.mediaTrackNext],
      const [PhysicalKeyboardKey.mediaTrackNext],
    )) {
      _step(1);
      return KeyEventResult.handled;
    }
    if (_match(
      event,
      const [LogicalKeyboardKey.mediaTrackPrevious],
      const [PhysicalKeyboardKey.mediaTrackPrevious],
    )) {
      _step(-1);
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
    final item = _item;
    return Focus(
      focusNode: _focus,
      autofocus: true,
      onKeyEvent: _onKey,
      child: Scaffold(
        backgroundColor: const Color(0xFF05060A),
        body: item == null
            ? Center(
                child: Text(
                  tr('tv.photo.viewer.notFound'),
                  style: TextStyle(color: Colors.white70, fontSize: m.px(18)),
                ),
              )
            : Stack(
                fit: StackFit.expand,
                children: [
                  _buildBackdrop(context, m, item),
                  Center(child: _buildMainImage(context, m, item)),
                  Positioned(top: 0, left: 0, right: 0, child: _buildTop(context, m, item)),
                  if (_slideshow && _slideController != null)
                    Positioned(
                      top: m.px(22),
                      left: m.px(56),
                      right: m.px(56),
                      child: TvSlideshowProgress(
                        key: const ValueKey('tv-photo-viewer-slideshow-progress'),
                        index: _index,
                        total: _items.length,
                        progress: _slideController!,
                      ),
                    ),
                  Positioned(left: 0, right: 0, bottom: 0, child: _buildBottomHint(context, m, item)),
                  if (_infoVisible)
                    Positioned(
                      top: 0,
                      right: 0,
                      bottom: 0,
                      width: MediaQuery.sizeOf(context).width * 0.45,
                      child: _buildInfoPanel(context, m, item),
                    ),
                ],
              ),
      ),
    );
  }

  Widget _buildBackdrop(BuildContext context, TvMetrics m, PhotoItem item) {
    final headers = ApiSession.instance.authHeaders;
    final small = tvLargeThumbUrl(item, size: 64);
    return Stack(
      fit: StackFit.expand,
      children: [
        const ColoredBox(color: Color(0xFF06080D)),
        TvPhotoCrossfade(
          switchKey: ValueKey('bg-${item.id}'),
          scaleBegin: 1.0,
          child: ImageFiltered(
            imageFilter: ui.ImageFilter.blur(sigmaX: 28, sigmaY: 28),
            child: Image.network(
              small,
              headers: headers,
              fit: BoxFit.cover,
              gaplessPlayback: true,
              errorBuilder: (_, _, _) => const SizedBox.shrink(),
            ),
          ),
        ),
        ColoredBox(color: Colors.black.withValues(alpha: 0.78)),
      ],
    );
  }

  Widget _buildMainImage(BuildContext context, TvMetrics m, PhotoItem item) {
    final headers = ApiSession.instance.authHeaders;
    Widget notFound() => Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        Icon(Icons.broken_image_outlined, size: m.px(64), color: Colors.white54),
        SizedBox(height: m.px(12)),
        Text(
          tr('tv.photo.viewer.notFound'),
          style: TextStyle(fontSize: m.px(18), color: Colors.white70),
        ),
      ],
    );
    // 实况照片：自动静音播一次（播完/出错回到静态图）。
    final liveController = _liveController;
    if (!isVideoItem(item) &&
        isLiveItem(item) &&
        _livePlaying &&
        _liveItemId == item.id &&
        liveController != null) {
      return SizedBox.expand(
        child: Video(
          controller: liveController,
          controls: NoVideoControls,
          fit: BoxFit.contain,
        ),
      );
    }
    if (isVideoItem(item)) {
      return Stack(
        alignment: Alignment.center,
        children: [
          Image.network(
            tvThumbUrl(item, size: 1600),
            headers: headers,
            fit: BoxFit.contain,
            gaplessPlayback: true,
            errorBuilder: (_, _, _) => notFound(),
          ),
          Container(
            width: m.px(96),
            height: m.px(96),
            decoration: BoxDecoration(
              color: Colors.black.withValues(alpha: 0.55),
              shape: BoxShape.circle,
            ),
            child: Icon(Icons.play_arrow_rounded, size: m.px(56), color: Colors.white),
          ),
        ],
      );
    }
    return TvPhotoCrossfade(
      switchKey: ValueKey(item.id),
      child: _ViewerPhoto(item: item, headers: headers, notFound: notFound()),
    );
  }

  Widget _buildTop(BuildContext context, TvMetrics m, PhotoItem item) {
    final scheme = Theme.of(context).colorScheme;
    final style = TextStyle(
      fontSize: m.px(16),
      fontWeight: FontWeight.w600,
      color: Colors.white.withValues(alpha: 0.9),
      shadows: const [Shadow(color: Colors.black87, blurRadius: 8)],
    );
    return Padding(
      padding: EdgeInsets.fromLTRB(
        m.px(28),
        m.px(_slideshow ? 58 : 20),
        m.px(28),
        m.px(20),
      ),
      child: Row(
        children: [
          Expanded(
            child: Text(
              _topLeft(item),
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: style,
            ),
          ),
          if (_slideshow)
            Text(
              tr('tv.photo.viewer.slideshowOn'),
              style: style.copyWith(
                fontSize: m.px(14),
                fontWeight: FontWeight.w600,
                color: scheme.primary.withValues(alpha: 0.95),
              ),
            ),
          SizedBox(width: m.px(16)),
          Text(
            '${_index + 1} / ${_items.length}',
            style: style.copyWith(fontFeatures: const [ui.FontFeature.tabularFigures()]),
          ),
        ],
      ),
    );
  }

  Widget _buildBottomHint(BuildContext context, TvMetrics m, PhotoItem item) {
    final isVideo = isVideoItem(item);
    final text = isVideo
        ? tr('tv.photo.viewer.videoHint')
        : (_slideshow
              ? tr('tv.photo.viewer.slideshowHint')
              : tr('tv.photo.viewer.hint'));
    return IgnorePointer(
      child: AnimatedOpacity(
        opacity: _hintVisible ? 1 : 0,
        duration: const Duration(milliseconds: 220),
        child: Padding(
          padding: EdgeInsets.only(bottom: m.px(20), left: m.px(24), right: m.px(24)),
          child: Center(
            child: DecoratedBox(
              decoration: BoxDecoration(
                color: Colors.black.withValues(alpha: 0.52),
                borderRadius: BorderRadius.circular(m.px(20)),
              ),
              child: Padding(
                padding: EdgeInsets.symmetric(horizontal: m.px(18), vertical: m.px(8)),
                child: Text(
                  text,
                  style: TextStyle(
                    fontSize: m.px(13),
                    color: Colors.white.withValues(alpha: 0.86),
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildInfoPanel(BuildContext context, TvMetrics m, PhotoItem item) {
    final labelStyle = TextStyle(
      fontSize: m.px(14),
      color: Colors.white.withValues(alpha: 0.56),
    );
    final valueStyle = TextStyle(
      fontSize: m.px(15),
      color: Colors.white.withValues(alpha: 0.94),
      height: 1.4,
    );
    final rows = <(String, String)>[];
    void add(String label, String? value) {
      if (value == null || value.trim().isEmpty) return;
      rows.add((label, value.trim()));
    }

    final d = _exif;
    if (d != null) {
      final w = (d['width'] as num?)?.toInt();
      final h = (d['height'] as num?)?.toInt();
      if (w != null && h != null) {
        add(tr('photo.info.dimensions'), '$w × $h');
      }
      final size = (d['size'] as num?)?.toInt() ?? item.size;
      if (size > 0) add(tr('photo.info.size'), formatBytes(size));
      final taken = (d['takenAt'] as num?)?.toInt() ?? item.takenAt;
      if (taken > 0) add(tr('photo.info.takenAt'), _dateTimeFor(taken));
      final make = '${d['make'] ?? ''}'.trim();
      final model = '${d['camera'] ?? ''}'.trim();
      final camera = make.isNotEmpty && model.isNotEmpty && !model.startsWith(make)
          ? '$make $model'
          : (model.isNotEmpty ? model : make);
      add(tr('photo.info.camera'), camera);
      final parts = <String>[];
      final iso = (d['iso'] as num?)?.toInt();
      if (iso != null && iso > 0) parts.add('ISO $iso');
      final aperture = (d['fNumber'] as num?)?.toDouble();
      if (aperture != null && aperture > 0) {
        parts.add('f/${aperture.toStringAsFixed(1)}');
      }
      final shutter = (d['exposureTimeSec'] as num?)?.toDouble();
      if (shutter != null && shutter > 0) {
        parts.add(shutter >= 1
            ? '${shutter.toStringAsFixed(1)}s'
            : '1/${(1 / shutter).round()}s');
      }
      final focal = (d['focalLengthMm'] as num?)?.toDouble();
      if (focal != null && focal > 0) parts.add('${focal.toStringAsFixed(0)} mm');
      if (parts.isNotEmpty) {
        add('${tr('photo.info.iso')} / ${tr('photo.info.aperture')}', parts.join(' · '));
      }
      final lat = (d['latitude'] as num?)?.toDouble();
      final lng = (d['longitude'] as num?)?.toDouble();
      if (lat != null && lng != null) {
        add(tr('photo.info.gps'), '${lat.toStringAsFixed(5)}, ${lng.toStringAsFixed(5)}');
      }
    }
    final ai = _ai;
    if (ai != null) {
      final people = ai['people'];
      if (people is List && people.isNotEmpty) {
        add(tr('tv.photo.info.people'), people.map((e) => '$e').join('、'));
      }
      final desc = '${ai['description'] ?? ''}'.trim();
      if (desc.isNotEmpty) add(tr('tv.photo.info.description'), desc);
    }

    return DecoratedBox(
      decoration: BoxDecoration(
        color: Colors.black.withValues(alpha: 0.74),
        border: Border(left: BorderSide(color: Colors.white.withValues(alpha: 0.08))),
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
            if (_infoLoading)
              Padding(
                padding: EdgeInsets.only(top: m.px(8)),
                child: LinearProgressIndicator(
                  minHeight: m.px(2),
                  backgroundColor: Colors.white12,
                ),
              )
            else if (_infoFailed && rows.isEmpty)
              Text(
                tr('photo.info.loadFailed', {'error': ''}),
                style: labelStyle,
              )
            else
              Expanded(
                child: ListView.separated(
                  padding: EdgeInsets.zero,
                  itemCount: rows.length + (rows.isEmpty ? 1 : 0),
                  separatorBuilder: (_, _) => SizedBox(height: m.px(12)),
                  itemBuilder: (context, i) {
                    if (rows.isEmpty) {
                      return Text(tr('tv.photo.info.noInfo'), style: labelStyle);
                    }
                    final row = rows[i];
                    return Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(row.$1, style: labelStyle),
                        SizedBox(height: m.px(3)),
                        Text(row.$2, style: valueStyle),
                      ],
                    );
                  },
                ),
              ),
          ],
        ),
      ),
    );
  }

  String _dateTimeFor(int sec) {
    if (sec <= 0) return '';
    final d = DateTime.fromMillisecondsSinceEpoch(sec * 1000);
    String two(int n) => n.toString().padLeft(2, '0');
    return '${d.year}-${two(d.month)}-${two(d.day)} ${two(d.hour)}:${two(d.minute)}';
  }
}

/// 查看器单张图片层：320 缩略图垫底，1600 大图首帧到达后 180ms 淡入。
class _ViewerPhoto extends StatelessWidget {
  const _ViewerPhoto({
    required this.item,
    required this.headers,
    required this.notFound,
  });

  final PhotoItem item;
  final Map<String, String> headers;
  final Widget notFound;

  @override
  Widget build(BuildContext context) {
    return Stack(
      fit: StackFit.expand,
      alignment: Alignment.center,
      children: [
        Image.network(
          tvThumbUrl(item, size: 320),
          headers: headers,
          fit: BoxFit.contain,
          gaplessPlayback: true,
          errorBuilder: (_, _, _) => const SizedBox.shrink(),
        ),
        Image.network(
          tvLargeThumbUrl(item, size: 1600),
          key: ValueKey('tv-photo-viewer-image-${item.id}'),
          headers: headers,
          fit: BoxFit.contain,
          gaplessPlayback: true,
          frameBuilder: (context, child, frame, wasSynchronouslyLoaded) {
            if (wasSynchronouslyLoaded) return child;
            return AnimatedOpacity(
              opacity: frame == null ? 0 : 1,
              duration: const Duration(milliseconds: 180),
              curve: Curves.easeOut,
              child: child,
            );
          },
          errorBuilder: (_, _, _) => notFound,
        ),
      ],
    );
  }
}