import 'dart:async';
import 'dart:math';
import 'dart:ui' as ui;

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../../core/session.dart';
import '../tv_focus.dart';
import 'tv_photo_saver_playlist.dart';
import 'tv_photo_saver_settings.dart';
import 'tv_photo_transition.dart';
import 'tv_photo_widgets.dart';

/// 屏保中心 + 全屏轮播（P2 / v3）。
///
/// - 「我的」页「屏保」行与相册首页行尾「屏保」卡共用本页；
/// - Hub：4 个来源 + 3 个设置（间隔 / Ken Burns / 淡入淡出）+ 开始播放，
///   设置即时写入 [SettingsStore]；
/// - 播放：随机不重复、播完自动按 cursor 续拉下一页并混洗追加、全部拉完重洗；
///   每张按设置的间隔停留并做 Ken Burns，`OK` 暂停/继续，`←/→` 手动切图，
///   `返回` 退出到进入前页面。
class TvPhotoScreensaverPage extends StatefulWidget {
  const TvPhotoScreensaverPage({
    super.key,
    this.initialSettings,
    this.randomSeed,
  });

  /// 测试注入；生产不传，从 SettingsStore 读取。
  final TvPhotoSaverSettings? initialSettings;

  /// 测试固定随机；生产不传。
  final int? randomSeed;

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

class _SaverPage {
  const _SaverPage({
    required this.items,
    this.nextCursor,
    this.tripId,
    this.personId,
  });

  final List<PhotoItem> items;
  final String? nextCursor;
  final String? tripId;
  final String? personId;
}

class _TvPhotoScreensaverPageState extends State<TvPhotoScreensaverPage> {
  final FocusNode _playFocus = FocusNode(debugLabel: 'tv-photo-saver');
  late final Map<TvSaverSource, FocusNode> _sourceNodes = {
    for (final s in TvSaverSource.values)
      s: FocusNode(debugLabel: 'tv-saver-source-${s.name}'),
  };
  final FocusNode _intervalNode = FocusNode(debugLabel: 'tv-saver-interval');
  final FocusNode _kenBurnsNode = FocusNode(debugLabel: 'tv-saver-kenburns');
  final FocusNode _fadeNode = FocusNode(debugLabel: 'tv-saver-fade');
  final FocusNode _startNode = FocusNode(debugLabel: 'tv-saver-start');

  late TvPhotoSaverSettings _settings;
  late final TvSaverPlaylist _playlist = TvSaverPlaylist(
    random: widget.randomSeed == null
        ? Random()
        : Random(widget.randomSeed),
  );

  Timer? _clock;
  Timer? _hintTimer;
  TvSaverSource? _source;
  String? _nextCursor;
  String? _contextTripId;
  String? _contextPersonId;
  _SaverPage? _pendingPage;
  bool _prefetching = false;
  bool _boundaryBusy = false;
  bool _loading = false;
  bool _failed = false;
  bool _paused = false;
  bool _hintVisible = true;
  DateTime _now = DateTime.now();
  String? _hubCoverPath;
  int _generation = 0;
  final Set<String> _preloadingUrls = <String>{};

  ApiClient get _client => ApiSession.instance.client;

  @override
  void initState() {
    super.initState();
    _settings = widget.initialSettings ?? TvPhotoSaverSettings.load();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      final node = _sourceNodes[_settings.source] ?? _sourceNodes.values.first;
      if (node.context?.mounted ?? false) node.requestFocus();
    });
    unawaited(_loadHubCover());
  }

  @override
  void dispose() {
    _clock?.cancel();
    _hintTimer?.cancel();
    _playFocus.dispose();
    for (final node in _sourceNodes.values) {
      node.dispose();
    }
    _intervalNode.dispose();
    _kenBurnsNode.dispose();
    _fadeNode.dispose();
    _startNode.dispose();
    super.dispose();
  }

  static bool _isBack(KeyEvent event) {
    return event.logicalKey == LogicalKeyboardKey.escape ||
        event.logicalKey == LogicalKeyboardKey.backspace ||
        event.logicalKey == LogicalKeyboardKey.goBack ||
        event.logicalKey == LogicalKeyboardKey.browserBack ||
        event.physicalKey == PhysicalKeyboardKey.escape ||
        event.physicalKey == PhysicalKeyboardKey.backspace ||
        event.physicalKey == PhysicalKeyboardKey.browserBack;
  }

  static bool _isOk(KeyEvent event) {
    final keys = <LogicalKeyboardKey>{
      LogicalKeyboardKey.enter,
      LogicalKeyboardKey.numpadEnter,
      LogicalKeyboardKey.select,
      LogicalKeyboardKey.gameButtonA,
      LogicalKeyboardKey.space,
    };
    final physical = <PhysicalKeyboardKey>{
      PhysicalKeyboardKey.enter,
      PhysicalKeyboardKey.numpadEnter,
      PhysicalKeyboardKey.select,
      PhysicalKeyboardKey.gameButtonA,
      PhysicalKeyboardKey.space,
    };
    return keys.contains(event.logicalKey) ||
        physical.contains(event.physicalKey);
  }

  static IconData _iconFor(TvSaverSource source) => switch (source) {
    TvSaverSource.all => Icons.photo_library_outlined,
    TvSaverSource.journey => Icons.explore_outlined,
    TvSaverSource.onThisDay => Icons.calendar_today_outlined,
    TvSaverSource.people => Icons.groups_2_outlined,
  };

  Future<void> _loadHubCover() async {
    try {
      final res = await _client.photoTimeline(limit: 1);
      if (!mounted || res.items.isEmpty) return;
      setState(() => _hubCoverPath = res.items.first.path);
    } catch (_) {
      // Hub 背景图拿不到时用纯色底，不影响操作。
    }
  }

  // ---------------------------------------------------------------------------
  // Hub 设置交互
  // ---------------------------------------------------------------------------

  void _selectSource(TvSaverSource source) {
    setState(() => _settings = _settings.copyWith(source: source));
    unawaited(_settings.save());
  }

  void _cycleInterval() {
    setState(() => _settings = _settings.nextInterval());
    unawaited(_settings.save());
  }

  void _toggleKenBurns() {
    setState(() => _settings = _settings.copyWith(kenBurns: !_settings.kenBurns));
    unawaited(_settings.save());
  }

  void _toggleFade() {
    setState(() => _settings = _settings.copyWith(fade: !_settings.fade));
    unawaited(_settings.save());
  }

  KeyEventResult _onHubKey(FocusNode node, KeyEvent event) {
    if (event is KeyDownEvent && _isBack(event)) {
      Navigator.of(context).maybePop();
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  // ---------------------------------------------------------------------------
  // 加载与播放
  // ---------------------------------------------------------------------------

  List<PhotoItem> _imageOnly(Iterable<PhotoItem> items) => <PhotoItem>[
    for (final item in items)
      if (item.mediaKind != 'video') item,
  ];

  Future<_SaverPage> _loadSourcePage(
    TvSaverSource source, {
    String? cursor,
  }) async {
    switch (source) {
      case TvSaverSource.all:
        final res = await _client.photoTimeline(limit: 120, cursor: cursor);
        return _SaverPage(
          items: _imageOnly(res.items),
          nextCursor: res.nextCursor,
        );
      case TvSaverSource.journey:
        var tripId = _contextTripId;
        if (tripId == null) {
          final trips = await _client.photoJourneyTrips(limit: 1, sort: 'time');
          if (trips.items.isEmpty) return const _SaverPage(items: []);
          tripId = trips.items.first.id;
          _contextTripId = tripId;
        }
        final frames = await _client.photoJourneyFrames(
          id: tripId,
          limit: 120,
          cursor: cursor,
        );
        return _SaverPage(
          items: _imageOnly(frames.items.map(_frameToPhoto)),
          nextCursor: frames.nextCursor,
          tripId: tripId,
        );
      case TvSaverSource.onThisDay:
        final now = DateTime.now();
        final res = await _client.photoOnThisDay(
          month: now.month,
          day: now.day,
          perYear: 60,
        );
        return _SaverPage(
          items: _imageOnly([for (final year in res.years) ...year.items]),
        );
      case TvSaverSource.people:
        var personId = _contextPersonId;
        if (personId == null) {
          final clusters = await _client.photoFaceClusters(
            limit: 5,
            namedOnly: true,
          );
          for (final cluster in clusters.items) {
            if ((cluster.name ?? '').trim().isEmpty) continue;
            personId = cluster.id;
            break;
          }
          if (personId == null) return const _SaverPage(items: []);
          _contextPersonId = personId;
        }
        final String pid = personId;
        final faces = await _client.photoFaces(
          id: pid,
          limit: 120,
          cursor: cursor == null ? null : int.tryParse(cursor),
        );
        final out = <PhotoItem>[];
        final ids = <String>{};
        for (final face in faces.items) {
          if (ids.add(face.photoId)) out.add(_faceToPhoto(face));
        }
        return _SaverPage(
          items: _imageOnly(out),
          nextCursor: faces.nextCursor,
          personId: personId,
        );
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

  Future<void> _start(TvSaverSource source) async {
    final int gen = ++_generation;
    _clock?.cancel();
    _hintTimer?.cancel();
    setState(() {
      _source = source;
      _loading = true;
      _failed = false;
      _paused = false;
      _nextCursor = null;
      _contextTripId = null;
      _contextPersonId = null;
      _pendingPage = null;
      _prefetching = false;
      _boundaryBusy = false;
      _hintVisible = true;
      _now = DateTime.now();
    });
    try {
      final page = await _loadSourcePage(source, cursor: null);
      if (!mounted || gen != _generation) return;
      _playlist.reset(page.items);
      _nextCursor = page.nextCursor;
      setState(() => _loading = false);
      if (_playlist.isEmpty) return;
      _startClock();
      _preloadNext(1);
      _preloadNext(2);
      _maybePrefetchMore();
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted || gen != _generation || _source == null) return;
        if (_playFocus.context?.mounted ?? false) _playFocus.requestFocus();
      });
    } catch (_) {
      if (!mounted || gen != _generation) return;
      setState(() {
        _loading = false;
        _failed = true;
      });
    }
  }

  void _startClock() {
    _clock?.cancel();
    _clock = Timer.periodic(const Duration(seconds: 1), (_) {
      if (mounted) setState(() => _now = DateTime.now());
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

  void _onPhotoCompleted(String id) {
    if (!mounted || _paused || _loading) return;
    final cur = _playlist.current;
    if (cur == null || cur.id != id || _boundaryBusy) return;
    if (_playlist.moveNext()) {
      setState(() {});
      _afterPhotoChanged();
      return;
    }
    unawaited(_advanceAtBoundary());
  }

  Future<void> _advanceAtBoundary() async {
    if (_boundaryBusy) return;
    _boundaryBusy = true;
    final int gen = _generation;
    final TvSaverSource? source = _source;
    try {
      for (var attempt = 0; attempt < 3; attempt += 1) {
        _SaverPage? page = _pendingPage;
        _pendingPage = null;
        if (page == null && _nextCursor != null && source != null) {
          try {
            page = await _loadSourcePage(source, cursor: _nextCursor);
            if (!mounted || gen != _generation) return;
            _nextCursor = page.nextCursor;
          } catch (_) {
            break;
          }
        }
        if (page == null) {
          if (_nextCursor == null) break;
          continue;
        }
        final added = _playlist.appendPage(page.items);
        if (added > 0 && _playlist.moveNext()) {
          if (!mounted || gen != _generation) return;
          setState(() {});
          _afterPhotoChanged();
          return;
        }
        if (_nextCursor == null) break;
      }
      if (!mounted || gen != _generation) return;
      _playlist.reshuffle();
      setState(() {});
      _afterPhotoChanged();
    } finally {
      _boundaryBusy = false;
    }
  }

  void _maybePrefetchMore() {
    if (_prefetching ||
        _nextCursor == null ||
        _pendingPage != null ||
        _playlist.isEmpty ||
        _source == null) {
      return;
    }
    if (_playlist.items.length - 1 - _playlist.index > 3) return;
    _prefetching = true;
    final int gen = _generation;
    final TvSaverSource source = _source!;
    final String cursor = _nextCursor!;
    unawaited(() async {
      try {
        final page = await _loadSourcePage(source, cursor: cursor);
        if (!mounted || gen != _generation) return;
        _nextCursor = page.nextCursor;
        _pendingPage = page;
      } catch (_) {
        // 续翻失败不打断当前播放，播放到结尾再试 / 重洗。
      } finally {
        _prefetching = false;
      }
    }());
  }

  void _afterPhotoChanged() {
    _preloadNext(1);
    _preloadNext(2);
    _maybePrefetchMore();
  }

  void _step(int delta) {
    if (_playlist.isEmpty) return;
    _playlist.moveBy(delta);
    setState(() {});
    _preloadNext(1);
    _preloadNext(2);
    _showHint();
  }

  void _preloadNext(int delta) {
    final items = _playlist.items;
    if (items.isEmpty) return;
    final int i = ((_playlist.index + delta) % items.length + items.length) %
        items.length;
    final item = items[i];
    if (item.id == _playlist.current?.id) return;
    final url = tvThumbUrlOfPath(item.path, size: 1280);
    if (!_preloadingUrls.add(url)) return;
    unawaited(
      precacheImage(
        NetworkImage(url, headers: ApiSession.instance.authHeaders),
        context,
      )
          .catchError((_) {})
          .whenComplete(() => _preloadingUrls.remove(url)),
    );
  }

  KeyEventResult _onPlayerKey(FocusNode node, KeyEvent event) {
    if (event is KeyUpEvent || event is! KeyDownEvent) {
      return KeyEventResult.ignored;
    }
    if (_isBack(event)) {
      Navigator.of(context).maybePop();
      return KeyEventResult.handled;
    }
    final ok = _isOk(event);
    if (_loading) return KeyEventResult.handled;
    if (_failed || _playlist.isEmpty) {
      if (ok && _source != null) _start(_source!);
      return KeyEventResult.handled;
    }
    if (ok) {
      setState(() => _paused = !_paused);
      _showHint();
      return KeyEventResult.handled;
    }
    if (event.logicalKey == LogicalKeyboardKey.arrowLeft ||
        event.physicalKey == PhysicalKeyboardKey.arrowLeft) {
      _step(-1);
      return KeyEventResult.handled;
    }
    if (event.logicalKey == LogicalKeyboardKey.arrowRight ||
        event.physicalKey == PhysicalKeyboardKey.arrowRight) {
      _step(1);
      return KeyEventResult.handled;
    }
    return KeyEventResult.handled;
  }

  // ---------------------------------------------------------------------------
  // 构建
  // ---------------------------------------------------------------------------

  @override
  Widget build(BuildContext context) {
    if (_source == null) return _buildHub(context);
    return Focus(
      focusNode: _playFocus,
      autofocus: true,
      onKeyEvent: _onPlayerKey,
      child: Scaffold(
        backgroundColor: const Color(0xFF05060A),
        body: _buildPlayer(context),
      ),
    );
  }

  Widget _buildHub(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    final cover = _hubCoverPath;
    return Scaffold(
      backgroundColor: const Color(0xFF05060A),
      body: Focus(
        canRequestFocus: false,
        skipTraversal: true,
        onKeyEvent: _onHubKey,
        child: FocusTraversalGroup(
          policy: ReadingOrderTraversalPolicy(),
          child: Stack(
            fit: StackFit.expand,
            children: [
              if (cover != null && cover.isNotEmpty) ...[
                ImageFiltered(
                  imageFilter: ui.ImageFilter.blur(sigmaX: 46, sigmaY: 46),
                  child: Image.network(
                    tvThumbUrlOfPath(cover, size: 64),
                    headers: ApiSession.instance.authHeaders,
                    fit: BoxFit.cover,
                    gaplessPlayback: true,
                    errorBuilder: (_, _, _) => const SizedBox.shrink(),
                  ),
                ),
                ColoredBox(color: Colors.black.withValues(alpha: 0.68)),
              ],
              Center(
                child: ConstrainedBox(
                  constraints: BoxConstraints(maxWidth: m.px(1280)),
                  child: Padding(
                    padding: EdgeInsets.symmetric(horizontal: m.px(20)),
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: [
                        Row(
                          children: [
                            Container(
                              width: m.px(58),
                              height: m.px(58),
                              decoration: BoxDecoration(
                                borderRadius: BorderRadius.circular(m.px(16)),
                                color: scheme.primary.withValues(alpha: 0.24),
                                border: Border.all(
                                  color: scheme.primary.withValues(alpha: 0.45),
                                ),
                              ),
                              child: Icon(
                                Icons.slideshow_outlined,
                                size: m.px(30),
                                color: scheme.primary,
                              ),
                            ),
                            SizedBox(width: m.px(16)),
                            Expanded(
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.start,
                                mainAxisSize: MainAxisSize.min,
                                children: [
                                  Text(
                                    tr('tv.photo.saver.title'),
                                    style: TextStyle(
                                      fontSize: m.px(34),
                                      fontWeight: FontWeight.w800,
                                      color: Colors.white,
                                      height: 1.1,
                                    ),
                                  ),
                                  SizedBox(height: m.px(6)),
                                  Text(
                                    tr('tv.photo.saver.subtitle'),
                                    style: TextStyle(
                                      fontSize: m.px(16),
                                      color: Colors.white.withValues(alpha: 0.58),
                                    ),
                                  ),
                                ],
                              ),
                            ),
                          ],
                        ),
                        SizedBox(height: m.px(30)),
                        Text(
                          tr('tv.photo.saver.sources'),
                          style: TextStyle(
                            fontSize: m.px(14),
                            fontWeight: FontWeight.w700,
                            letterSpacing: 1,
                            color: Colors.white.withValues(alpha: 0.46),
                          ),
                        ),
                        SizedBox(height: m.px(12)),
                        Row(
                          children: [
                            for (var i = 0; i < TvSaverSource.values.length; i += 1) ...[
                              if (i > 0) SizedBox(width: m.px(20)),
                              Expanded(
                                child: _SaverSourceCard(
                                  cardKey: ValueKey(
                                    'tv-saver-source-${TvSaverSource.values[i].name}',
                                  ),
                                  source: TvSaverSource.values[i],
                                  selected: _settings.source == TvSaverSource.values[i],
                                  focusNode: _sourceNodes[TvSaverSource.values[i]]!,
                                  m: m,
                                  scheme: scheme,
                                  onTap: () => _selectSource(TvSaverSource.values[i]),
                                ),
                              ),
                            ],
                          ],
                        ),
                        SizedBox(height: m.px(26)),
                        Text(
                          tr('tv.photo.saver.settings'),
                          style: TextStyle(
                            fontSize: m.px(14),
                            fontWeight: FontWeight.w700,
                            letterSpacing: 1,
                            color: Colors.white.withValues(alpha: 0.46),
                          ),
                        ),
                        SizedBox(height: m.px(12)),
                        Row(
                          children: [
                            Expanded(
                              child: _SaverSettingCard(
                                cardKey: const ValueKey('tv-saver-interval'),
                                focusNode: _intervalNode,
                                icon: Icons.refresh_rounded,
                                label: tr('tv.photo.saver.interval'),
                                value: tr('tv.photo.saver.intervalSec', {
                                  'sec': _settings.intervalSec,
                                }),
                                hint: '',
                                m: m,
                                scheme: scheme,
                                onTap: _cycleInterval,
                              ),
                            ),
                            SizedBox(width: m.px(18)),
                            Expanded(
                              child: _SaverSettingCard(
                                cardKey: const ValueKey('tv-saver-kenburns'),
                                focusNode: _kenBurnsNode,
                                icon: _settings.kenBurns
                                    ? Icons.check_circle_outline_rounded
                                    : Icons.circle_outlined,
                                label: tr('tv.photo.saver.kenBurns'),
                                value: tr(
                                  _settings.kenBurns
                                      ? 'tv.photo.saver.on'
                                      : 'tv.photo.saver.off',
                                ),
                                valueColor: scheme.primary,
                                hint: tr('tv.photo.saver.kenBurnsHint'),
                                m: m,
                                scheme: scheme,
                                onTap: _toggleKenBurns,
                              ),
                            ),
                            SizedBox(width: m.px(18)),
                            Expanded(
                              child: _SaverSettingCard(
                                cardKey: const ValueKey('tv-saver-fade'),
                                focusNode: _fadeNode,
                                icon: _settings.fade
                                    ? Icons.check_circle_outline_rounded
                                    : Icons.circle_outlined,
                                label: tr('tv.photo.saver.fade'),
                                value: tr(
                                  _settings.fade
                                      ? 'tv.photo.saver.on'
                                      : 'tv.photo.saver.off',
                                ),
                                valueColor: scheme.primary,
                                hint: tr('tv.photo.saver.fadeHint'),
                                m: m,
                                scheme: scheme,
                                onTap: _toggleFade,
                              ),
                            ),
                          ],
                        ),
                        SizedBox(height: m.px(34)),
                        Row(
                          mainAxisAlignment: MainAxisAlignment.end,
                          children: [
                            TvFocusCard(
                              key: const ValueKey('tv-saver-start'),
                              focusNode: _startNode,
                              radius: m.px(16),
                              focusScale: 1.03,
                              onTap: () => _start(_settings.source),
                              child: Container(
                                width: m.px(240),
                                height: m.px(64),
                                decoration: BoxDecoration(
                                  borderRadius: BorderRadius.circular(m.px(16)),
                                  gradient: const LinearGradient(
                                    colors: [Color(0xFF6AA0FF), Color(0xFF2F6FED)],
                                  ),
                                ),
                                child: Row(
                                  mainAxisAlignment: MainAxisAlignment.center,
                                  children: [
                                    Icon(
                                      Icons.play_arrow_rounded,
                                      size: m.px(26),
                                      color: Colors.white,
                                    ),
                                    SizedBox(width: m.px(6)),
                                    Text(
                                      tr('tv.photo.saver.start'),
                                      style: TextStyle(
                                        fontSize: m.px(20),
                                        fontWeight: FontWeight.w800,
                                        color: Colors.white,
                                      ),
                                    ),
                                  ],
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
              Positioned(
                left: 0,
                right: 0,
                bottom: m.px(24),
                child: Text(
                  tr('tv.photo.saver.hubHint'),
                  textAlign: TextAlign.center,
                  style: TextStyle(
                    fontSize: m.px(13.5),
                    color: Colors.white.withValues(alpha: 0.46),
                  ),
                ),
              ),
            ],
          ),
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
    if (_failed || _playlist.isEmpty) {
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
              tr(_failed ? 'tv.photo.saver.loadFailed' : 'tv.photo.saver.empty'),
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
    final item = _playlist.current!;
    final headers = ApiSession.instance.authHeaders;
    String two(int n) => n.toString().padLeft(2, '0');
    final timeText = '${two(_now.hour)}:${two(_now.minute)}';
    final dateText = '${_now.year}-${two(_now.month)}-${two(_now.day)}';
    return Stack(
      fit: StackFit.expand,
      children: [
        const ColoredBox(color: Color(0xFF05060A)),
        AnimatedSwitcher(
          duration: _settings.fade
              ? const Duration(milliseconds: 420)
              : Duration.zero,
          switchInCurve: Curves.easeOut,
          switchOutCurve: Curves.easeIn,
          layoutBuilder: (current, previous) => Stack(
            fit: StackFit.expand,
            children: [...previous, ?current],
          ),
          child: _SaverPhotoLayer(
            key: ValueKey('tv-saver-photo-${item.id}'),
            item: item,
            headers: headers,
            duration: Duration(seconds: _settings.intervalSec),
            running: !_paused,
            animate: _settings.kenBurns,
            seed: item.id.hashCode,
            onCompleted: () => _onPhotoCompleted(item.id),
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
                  tvSaverSourceLabel(_source!),
                  style: TextStyle(
                    fontSize: m.px(14),
                    fontWeight: FontWeight.w600,
                    color: Colors.white.withValues(alpha: 0.9),
                  ),
                ),
                SizedBox(width: m.px(10)),
                Text(
                  '${_playlist.index + 1} / ${_playlist.items.length}',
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
                  Icon(
                    Icons.pause_rounded,
                    size: m.px(16),
                    color: Colors.white70,
                  ),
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

class _SaverPhotoLayer extends StatelessWidget {
  const _SaverPhotoLayer({
    super.key,
    required this.item,
    required this.headers,
    required this.duration,
    required this.running,
    required this.animate,
    required this.seed,
    required this.onCompleted,
  });

  final PhotoItem item;
  final Map<String, String> headers;
  final Duration duration;
  final bool running;
  final bool animate;
  final int seed;
  final VoidCallback onCompleted;

  @override
  Widget build(BuildContext context) {
    return Stack(
      fit: StackFit.expand,
      children: [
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
        TvPhotoKenBurns(
          childKey: ValueKey('kb-${item.id}'),
          duration: duration,
          running: running,
          animate: animate,
          variantSeed: seed,
          onCompleted: onCompleted,
          child: SizedBox.expand(
            child: Image.network(
              tvThumbUrlOfPath(item.path, size: 1280),
              headers: headers,
              fit: BoxFit.contain,
              gaplessPlayback: true,
              errorBuilder: (_, _, _) => const Center(
                child: Icon(
                  Icons.broken_image_outlined,
                  size: 56,
                  color: Colors.white38,
                ),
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
    this.cardKey,
    required this.source,
    required this.selected,
    required this.focusNode,
    required this.m,
    required this.scheme,
    required this.onTap,
  });

  final Key? cardKey;
  final TvSaverSource source;
  final bool selected;
  final FocusNode focusNode;
  final TvMetrics m;
  final ColorScheme scheme;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return TvFocusCard(
      key: cardKey,
      focusNode: focusNode,
      onTap: onTap,
      radius: m.px(18),
      focusScale: 1.02,
      child: AnimatedContainer(
        duration: const Duration(milliseconds: 160),
        curve: Curves.easeOutCubic,
        height: m.px(156),
        padding: EdgeInsets.all(m.px(18)),
        decoration: BoxDecoration(
          borderRadius: BorderRadius.circular(m.px(18)),
          color: selected
              ? scheme.primary.withValues(alpha: 0.20)
              : Colors.white.withValues(alpha: 0.055),
          border: Border.all(
            color: selected
                ? scheme.primary
                : Colors.white.withValues(alpha: 0.10),
            width: selected ? 2 : 1,
          ),
        ),
        child: Stack(
          children: [
            Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Container(
                  width: m.px(42),
                  height: m.px(42),
                  decoration: BoxDecoration(
                    borderRadius: BorderRadius.circular(m.px(12)),
                    color: selected
                        ? scheme.primary.withValues(alpha: 0.32)
                        : Colors.white.withValues(alpha: 0.07),
                  ),
                  child: Icon(
                    _TvPhotoScreensaverPageState._iconFor(source),
                    size: m.px(23),
                    color: selected ? scheme.onPrimary : Colors.white70,
                  ),
                ),
                const Spacer(),
                Text(
                  tvSaverSourceLabel(source),
                  style: TextStyle(
                    fontSize: m.px(22),
                    fontWeight: FontWeight.w800,
                    color: Colors.white,
                  ),
                ),
                SizedBox(height: m.px(5)),
                Text(
                  tvSaverSourceHint(source),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: m.px(12.5),
                    color: Colors.white.withValues(alpha: 0.55),
                  ),
                ),
              ],
            ),
            if (selected)
              Positioned(
                right: 0,
                top: 0,
                child: Container(
                  padding: EdgeInsets.symmetric(
                    horizontal: m.px(9),
                    vertical: m.px(5),
                  ),
                  decoration: BoxDecoration(
                    color: scheme.primary,
                    borderRadius: BorderRadius.circular(99),
                  ),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Icon(
                        Icons.check_rounded,
                        size: m.px(12),
                        color: scheme.onPrimary,
                      ),
                      SizedBox(width: m.px(4)),
                      Text(
                        tr('tv.photo.saver.selected'),
                        style: TextStyle(
                          fontSize: m.px(11.5),
                          fontWeight: FontWeight.w800,
                          color: scheme.onPrimary,
                        ),
                      ),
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

class _SaverSettingCard extends StatelessWidget {
  const _SaverSettingCard({
    this.cardKey,
    required this.focusNode,
    required this.icon,
    required this.label,
    required this.value,
    required this.hint,
    required this.m,
    required this.scheme,
    required this.onTap,
    this.valueColor,
  });

  final Key? cardKey;
  final FocusNode focusNode;
  final IconData icon;
  final String label;
  final String value;
  final String hint;
  final TvMetrics m;
  final ColorScheme scheme;
  final VoidCallback onTap;
  final Color? valueColor;

  @override
  Widget build(BuildContext context) {
    return TvFocusCard(
      key: cardKey,
      focusNode: focusNode,
      onTap: onTap,
      radius: m.px(16),
      focusScale: 1.02,
      child: Container(
        height: m.px(100),
        padding: EdgeInsets.symmetric(
          horizontal: m.px(18),
          vertical: m.px(10),
        ),
        decoration: BoxDecoration(
          borderRadius: BorderRadius.circular(m.px(16)),
          color: Colors.white.withValues(alpha: 0.055),
          border: Border.all(color: Colors.white.withValues(alpha: 0.10)),
        ),
        child: Row(
          children: [
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisAlignment: MainAxisAlignment.center,
                children: [
                  Text(
                    label,
                    style: TextStyle(
                      fontSize: m.px(13),
                      fontWeight: FontWeight.w600,
                      color: Colors.white.withValues(alpha: 0.58),
                    ),
                  ),
                  SizedBox(height: m.px(4)),
                  Text(
                    value,
                    style: TextStyle(
                      fontSize: m.px(20),
                      fontWeight: FontWeight.w800,
                      color: valueColor ?? Colors.white,
                    ),
                  ),
                  if (hint.isNotEmpty) ...[
                    SizedBox(height: m.px(2)),
                    Text(
                      hint,
                      style: TextStyle(
                        fontSize: m.px(11.5),
                        color: Colors.white.withValues(alpha: 0.42),
                      ),
                    ),
                  ],
                ],
              ),
            ),
            Container(
              width: m.px(30),
              height: m.px(30),
              decoration: BoxDecoration(
                shape: BoxShape.circle,
                color: Colors.white.withValues(alpha: 0.06),
              ),
              child: Icon(icon, size: m.px(17), color: Colors.white60),
            ),
          ],
        ),
      ),
    );
  }
}