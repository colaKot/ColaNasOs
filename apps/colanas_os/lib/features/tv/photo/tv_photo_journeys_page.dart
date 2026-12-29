import 'dart:async';

import 'package:flutter_map/flutter_map.dart';
import 'package:latlong2/latlong.dart';
import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../../core/map_tiles.dart';
import '../../../core/session.dart';
import '../tv_focus.dart';
import 'tv_photo_feed.dart';
import 'tv_photo_grid.dart';
import 'tv_photo_journey_replay_page.dart';
import 'tv_photo_viewer_page.dart';
import 'tv_photo_widgets.dart';

/// 旅程列表（设计稿 §5.6.1）：4 列 16:9 大卡，固定按最近（sort=time）、
/// 只看 2 站以上；没有排序 / 筛选 chips。
class TvPhotoJourneyListPage extends StatefulWidget {
  const TvPhotoJourneyListPage({
    super.key,
    required this.nodes,
    required this.onOpenTrip,
  });

  /// 焦点节点池（按 trip.id），由分区持有 → 从旅程详情返回能落回原卡。
  final Map<String, FocusNode> nodes;
  final void Function(PhotoJourneyTripSummary trip) onOpenTrip;

  @override
  State<TvPhotoJourneyListPage> createState() => _TvPhotoJourneyListPageState();
}

class _TvPhotoJourneyListPageState extends State<TvPhotoJourneyListPage> {
  static const int _pageSize = 12;

  final List<PhotoJourneyTripSummary> _items = <PhotoJourneyTripSummary>[];
  String? _nextCursor;
  bool _loading = true;
  bool _loadingMore = false;
  bool _failed = false;
  bool _moreFailed = false;
  bool _autoFocused = false;
  int _total = 0;

  ApiClient get _client => ApiSession.instance.client;

  @override
  void initState() {
    super.initState();
    _load(first: true);
  }

  Future<void> _load({bool first = false}) async {
    if (!first && (_loadingMore || _nextCursor == null)) return;
    if (first) {
      setState(() {
        _loading = true;
        _failed = false;
      });
    } else {
      setState(() {
        _loadingMore = true;
        _moreFailed = false;
      });
    }
    try {
      final res = await _client.photoJourneyTrips(
        limit: _pageSize,
        cursor: first ? null : _nextCursor,
        sort: 'time',
      );
      if (!mounted) return;
      setState(() {
        if (first) {
          _items
            ..clear()
            ..addAll(res.items);
        } else {
          final seen = _items.map((e) => e.id).toSet();
          _items.addAll(res.items.where((e) => seen.add(e.id)));
        }
        _total = res.total;
        _nextCursor = res.nextCursor;
        _loading = false;
        _loadingMore = false;
        _failed = false;
      });
      if (first && !_autoFocused && _items.isNotEmpty) {
        _autoFocused = true;
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (!mounted) return;
          _nodeOf(_items.first.id).requestFocus();
        });
      }
    } catch (_) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _loadingMore = false;
        if (first && _items.isEmpty) {
          _failed = true;
        } else {
          _moreFailed = true;
        }
      });
    }
  }

  FocusNode _nodeOf(String id) => widget.nodes.putIfAbsent(
    id,
    () => FocusNode(debugLabel: 'tv-photo-journey-$id'),
  );

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    if (_loading) return const Center(child: CircularProgressIndicator());
    if (_failed && _items.isEmpty) {
      return NasErrorState(message: tr('common.error'), onRetry: () => _load(first: true));
    }
    if (_items.isEmpty) {
      return NasEmptyState(
        title: tr('tv.photo.journey.empty'),
        message: tr('tv.photo.journey.emptyHint'),
        icon: Icons.route_outlined,
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        SizedBox(
          height: m.px(40),
          child: Row(
            children: [
              Text(
                tr('tv.photo.journey.title'),
                style: TextStyle(
                  fontSize: m.px(20),
                  fontWeight: FontWeight.w800,
                  color: scheme.onSurface,
                ),
              ),
              SizedBox(width: m.px(14)),
              Text(
                tr('tv.photo.journey.count', {'count': _total > 0 ? _total : _items.length}),
                style: TextStyle(fontSize: m.px(13), color: scheme.onSurfaceVariant),
              ),
            ],
          ),
        ),
        SizedBox(height: m.px(8)),
        Expanded(
          child: SingleChildScrollView(
            padding: EdgeInsets.only(bottom: m.px(24), top: m.px(4)),
            child: LayoutBuilder(
              builder: (context, constraints) {
                const gap = 14.0;
                final cols = 4;
                final width =
                    (constraints.maxWidth - m.px(gap) * (cols - 1)) / cols - 1;
                final height = width * 9 / 16;
                return Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Wrap(
                      spacing: m.px(gap),
                      runSpacing: m.px(14),
                      children: [
                        for (var i = 0; i < _items.length; i += 1)
                          SizedBox(
                            width: width,
                            height: height,
                            child: TvJourneyCard(
                              trip: _items[i],
                              width: width,
                              height: height,
                              focusNode: _nodeOf(_items[i].id),
                              onTap: () => widget.onOpenTrip(_items[i]),
                            ),
                          ),
                      ],
                    ),
                    if (_loadingMore)
                      Padding(
                        padding: EdgeInsets.only(top: m.px(18)),
                        child: Text(
                          tr('tv.photo.journey.loadingMore'),
                          textAlign: TextAlign.center,
                          style: TextStyle(
                            fontSize: m.px(13),
                            color: scheme.onSurfaceVariant,
                          ),
                        ),
                      )
                    else if (_moreFailed)
                      Padding(
                        padding: EdgeInsets.only(top: m.px(18)),
                        child: TvPhotoRetryRow(
                          label: tr('tv.photo.journey.loadMoreFailed'),
                          onRetry: () => _load(),
                        ),
                      ),
                  ],
                );
              },
            ),
          ),
        ),
      ],
    );
  }
}

/// 旅程详情（设计稿 §5.6.2）：左 40% 静态地图（不可交互），右 60% 站点条 + 帧网格。
///
/// P0 没有「回放整趟」按钮（P1 旅程回放），默认焦点落站点条第一项；
/// 站点卡 OK → 焦点跳到该站第一帧。
class TvPhotoJourneyDetailPage extends StatefulWidget {
  const TvPhotoJourneyDetailPage({
    super.key,
    required this.tripId,
    required this.fallbackTrip,
    required this.onOpenViewer,
  });

  final String tripId;
  final PhotoJourneyTripSummary fallbackTrip;
  final void Function(TvViewerSource source, int index) onOpenViewer;

  @override
  State<TvPhotoJourneyDetailPage> createState() => _TvPhotoJourneyDetailPageState();
}

class _TvPhotoJourneyDetailPageState extends State<TvPhotoJourneyDetailPage> {
  final Map<String, FocusNode> _frameNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _stopNodes = <String, FocusNode>{};
  final FocusNode _replayNode = FocusNode(debugLabel: 'tv-photo-trip-replay');
  final ScrollController _gridScroll = ScrollController();

  /// 原始帧（回放页要拿 `PhotoJourneyFrame`，网格用的是映射后的 PhotoItem）。
  final List<PhotoJourneyFrame> _rawFrames = <PhotoJourneyFrame>[];
  String? _rawFramesNextCursor;

  PhotoJourneyTripDetail? _detail;
  TvPhotoFeed? _feed;
  bool _loading = true;
  bool _failed = false;
  bool _moreFailed = false;
  bool _autoFocused = false;
  int _frameTotal = 0;

  ApiClient get _client => ApiSession.instance.client;

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _gridScroll.dispose();
    _replayNode.dispose();
    for (final n in _frameNodes.values) {
      n.dispose();
    }
    for (final n in _stopNodes.values) {
      n.dispose();
    }
    super.dispose();
  }

  static PhotoItem _frameToItem(PhotoJourneyFrame frame) => PhotoItem(
    id: frame.id,
    libraryId: '',
    path: frame.path,
    takenAt: frame.at,
    size: 0,
    width: frame.width,
    height: frame.height,
    mime: 'image/jpeg',
    favorite: false,
    mediaKind: frame.mediaKind.isEmpty ? 'image' : frame.mediaKind,
    durationMs: null,
    liveKind: '',
  );

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _failed = false;
    });
    try {
      final detailFuture = _client.photoJourneyTrip(id: widget.tripId);
      final framesFuture = _client.photoJourneyFrames(
        id: widget.tripId,
        limit: 60,
      );
      final detail = await detailFuture;
      final frames = await framesFuture;
      if (!mounted) return;
      _rememberFrames(frames.items);
      _rawFrames
        ..clear()
        ..addAll(frames.items);
      _rawFramesNextCursor = frames.nextCursor;
      final firstItems = [for (final f in frames.items) _frameToItem(f)];
      setState(() {
        _detail = detail;
        _frameTotal = frames.total;
        _feed = TvPhotoFeed(
          title: detail.trip.title,
          loader: (cursor) async {
            final res = await _client.photoJourneyFrames(
              id: widget.tripId,
              cursor: cursor,
              limit: 60,
            );
            _rememberFrames(res.items);
            _rawFrames.addAll(res.items);
            _rawFramesNextCursor = res.nextCursor;
            return TvPhotoFeedPage(
              items: [for (final f in res.items) _frameToItem(f)],
              nextCursor: res.nextCursor,
            );
          },
          initialItems: firstItems,
          initialNextCursor: frames.nextCursor,
        );
        _loading = false;
        _failed = false;
      });
      if (!_autoFocused) {
        _autoFocused = true;
        // 设计稿 §5.6.2：有「回放整趟」按钮时默认焦点落在它上面（P1 已提供）。
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (!mounted) return;
          _replayNode.requestFocus();
        });
      }
    } catch (_) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _failed = true;
      });
    }
  }

  Future<void> _loadMore() async {
    final feed = _feed;
    if (feed == null || feed.loading || !feed.hasMore) return;
    setState(() => _moreFailed = false);
    try {
      await feed.loadMore();
      if (!mounted) return;
      setState(() {});
    } catch (_) {
      if (!mounted) return;
      setState(() => _moreFailed = true);
    }
  }

  FocusNode _stopNode(String id) => _stopNodes.putIfAbsent(
    id,
    () => FocusNode(debugLabel: 'tv-photo-trip-stop-$id'),
  );

  Future<void> _openReplay() async {
    final detail = _detail;
    if (detail == null) return;
    await TvJourneyReplayPage.open(
      context,
      detail: detail,
      frames: List<PhotoJourneyFrame>.of(_rawFrames),
      nextCursor: _rawFramesNextCursor,
    );
    if (!mounted) return;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      if (_replayNode.context != null) _replayNode.requestFocus();
    });
  }

  Widget _replayButton(BuildContext context, TvMetrics m) {
    final scheme = Theme.of(context).colorScheme;
    return TvFocusCard(
      focusNode: _replayNode,
      radius: m.px(12),
      focusScale: 1.04,
      onTap: () => unawaited(_openReplay()),
      child: Container(
        height: m.px(42),
        padding: EdgeInsets.symmetric(horizontal: m.px(16)),
        decoration: BoxDecoration(
          color: scheme.primary.withValues(alpha: 0.20),
          borderRadius: BorderRadius.circular(m.px(12)),
          border: Border.all(color: scheme.primary.withValues(alpha: 0.55)),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(Icons.play_arrow_rounded, size: m.px(20), color: scheme.primary),
            SizedBox(width: m.px(6)),
            Text(
              tr('tv.photo.journey.playAll'),
              style: TextStyle(
                fontSize: m.px(15),
                fontWeight: FontWeight.w700,
                color: scheme.primary,
              ),
            ),
          ],
        ),
      ),
    );
  }

  void _focusFrameOfStop(PhotoJourneyStop stop) {
    final feed = _feed;
    if (feed == null) return;
    // 帧网格里按 stopId 找不到（PhotoItem 不含 stopId）；用首帧索引近似：
    // 站点条跳到该站照片区的第一张 = 帧列表里 stopId 匹配的第一张。
    final frames = _rawFramesByStop[stop.id];
    if (frames == null || frames.isEmpty) {
      if (feed.hasMore) unawaited(_loadMore());
      return;
    }
    final id = frames.first;
    final node = _frameNodes.putIfAbsent(
      id,
      () => FocusNode(debugLabel: 'tv-photo-trip-frame-$id'),
    );
    if (node.context != null) {
      node.requestFocus();
    } else {
      // 还没构建到：先回到网格顶部再请求一次。
      if (_gridScroll.hasClients) _gridScroll.jumpTo(0);
    }
  }

  /// stopId → 该站帧 id 列表（映射前保留，供站点条跳转用）。
  final Map<String, List<String>> _rawFramesByStop = <String, List<String>>{};

  void _rememberFrames(Iterable<PhotoJourneyFrame> frames) {
    for (final f in frames) {
      if (f.stopId.isEmpty) continue;
      final list = _rawFramesByStop.putIfAbsent(f.stopId, () => <String>[]);
      if (!list.contains(f.id)) list.add(f.id);
    }
  }

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    if (_loading) return const Center(child: CircularProgressIndicator());
    if (_failed || _detail == null) {
      return NasErrorState(message: tr('common.error'), onRetry: _load);
    }
    final detail = _detail!;
    final trip = detail.trip;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        SizedBox(
          height: m.px(58),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisAlignment: MainAxisAlignment.center,
            children: [
              Text(
                trip.title,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontSize: m.px(22),
                  fontWeight: FontWeight.w800,
                  color: scheme.onSurface,
                ),
              ),
              SizedBox(height: m.px(4)),
              Text(
                '${tvDateRangeLabel(trip.startAt, trip.endAt)} · ${tvJourneyMetaLabel(trip)}',
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontSize: m.px(13),
                  color: scheme.onSurfaceVariant,
                ),
              ),
            ],
          ),
        ),
        SizedBox(height: m.px(8)),
        Expanded(
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Expanded(flex: 4, child: _buildMap(context, m, detail)),
              SizedBox(width: m.px(16)),
              Expanded(
                flex: 6,
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Align(
                      alignment: Alignment.centerLeft,
                      child: _replayButton(context, m),
                    ),
                    SizedBox(height: m.px(12)),
                    _sectionLabel(context, m, tr('tv.photo.journey.stops')),
                    SizedBox(height: m.px(8)),
                    SizedBox(
                      height: m.px(64),
                      child: SingleChildScrollView(
                        scrollDirection: Axis.horizontal,
                        child: Row(
                          children: [
                            for (var i = 0; i < detail.stops.length; i += 1) ...[
                              if (i > 0) SizedBox(width: m.px(10)),
                              _stopCard(context, m, detail.stops[i], i + 1),
                            ],
                          ],
                        ),
                      ),
                    ),
                    SizedBox(height: m.px(14)),
                    _sectionLabel(
                      context,
                      m,
                      '${tr('tv.photo.journey.photoSection')} · ${tr('tv.photo.common.count', {'count': _frameTotal > 0 ? _frameTotal : (_feed?.items.length ?? 0)})}',
                    ),
                    SizedBox(height: m.px(8)),
                    Expanded(child: _buildFrames(context, m, trip)),
                  ],
                ),
              ),
            ],
          ),
        ),
      ],
    );
  }

  Widget _sectionLabel(BuildContext context, TvMetrics m, String text) {
    final scheme = Theme.of(context).colorScheme;
    return Row(
      children: [
        Container(
          width: m.px(4),
          height: m.px(16),
          decoration: BoxDecoration(
            color: scheme.primary,
            borderRadius: BorderRadius.circular(m.px(3)),
          ),
        ),
        SizedBox(width: m.px(8)),
        Text(
          text,
          style: TextStyle(
            fontSize: m.px(14),
            fontWeight: FontWeight.w700,
            color: scheme.onSurfaceVariant,
          ),
        ),
      ],
    );
  }

  Widget _stopCard(
    BuildContext context,
    TvMetrics m,
    PhotoJourneyStop stop,
    int seq,
  ) {
    final scheme = Theme.of(context).colorScheme;
    final circle = _indexLabel(seq);
    return TvFocusCard(
      focusNode: _stopNode(stop.id),
      radius: m.px(14),
      onTap: () => _focusFrameOfStop(stop),
      child: Container(
        height: m.px(64),
        padding: EdgeInsets.symmetric(horizontal: m.px(14)),
        decoration: BoxDecoration(
          color: Colors.white.withValues(alpha: 0.055),
          borderRadius: BorderRadius.circular(m.px(14)),
          border: Border.all(color: Colors.white.withValues(alpha: 0.08)),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Container(
              width: m.px(24),
              height: m.px(24),
              alignment: Alignment.center,
              decoration: BoxDecoration(
                color: scheme.primary.withValues(alpha: 0.22),
                shape: BoxShape.circle,
              ),
              child: Text(
                circle,
                style: TextStyle(
                  fontSize: m.px(12),
                  fontWeight: FontWeight.w800,
                  color: scheme.primary,
                ),
              ),
            ),
            SizedBox(width: m.px(10)),
            Column(
              mainAxisAlignment: MainAxisAlignment.center,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  stop.name.isEmpty ? stop.place : stop.name,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: m.px(15),
                    fontWeight: FontWeight.w700,
                    color: scheme.onSurface,
                  ),
                ),
                SizedBox(height: m.px(2)),
                Text(
                  tr('tv.photo.journey.stopPhotos', {'count': stop.photoCount}),
                  style: TextStyle(
                    fontSize: m.px(12),
                    color: scheme.onSurfaceVariant,
                  ),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  static String _indexLabel(int n) {
    const digits = '①②③④⑤⑥⑦⑧⑨⑩⑪⑫⑬⑭⑮⑯⑰⑱⑲⑳';
    if (n >= 1 && n <= digits.length) return digits[n - 1];
    return '$n';
  }

  Widget _buildMap(BuildContext context, TvMetrics m, PhotoJourneyTripDetail detail) {
    final scheme = Theme.of(context).colorScheme;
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
    Widget fallback() => Container(
      decoration: BoxDecoration(
        color: Colors.white.withValues(alpha: 0.045),
        borderRadius: BorderRadius.circular(m.px(16)),
        border: Border.all(color: Colors.white.withValues(alpha: 0.08)),
      ),
      padding: EdgeInsets.all(m.px(18)),
      child: Column(
        mainAxisAlignment: MainAxisAlignment.center,
        children: [
          Icon(Icons.map_outlined, size: m.px(42), color: scheme.onSurfaceVariant),
          SizedBox(height: m.px(10)),
          Text(
            tr('tv.photo.journey.mapUnavailable'),
            style: TextStyle(fontSize: m.px(14), color: scheme.onSurfaceVariant),
          ),
        ],
      ),
    );
    if (points.isEmpty) return fallback();
    return ClipRRect(
      borderRadius: BorderRadius.circular(m.px(16)),
      child: ExcludeSemantics(
        child: IgnorePointer(
          child: FlutterMap(
            options: MapOptions(
              initialCenter: points.first,
              initialCameraFit: CameraFit.coordinates(
                coordinates: points,
                padding: EdgeInsets.all(m.px(28)),
                maxZoom: 13,
              ),
              minZoom: 2,
              maxZoom: 16,
              interactionOptions: const InteractionOptions(
                flags: InteractiveFlag.none,
              ),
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
                      strokeWidth: 3.5,
                      color: scheme.primary,
                      borderStrokeWidth: 1.5,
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
                      width: m.px(26),
                      height: m.px(26),
                      child: Container(
                        alignment: Alignment.center,
                        decoration: BoxDecoration(
                          shape: BoxShape.circle,
                          color: scheme.primary,
                          border: Border.all(color: Colors.white, width: 2),
                        ),
                        child: Text(
                          _indexLabel(i + 1),
                          style: TextStyle(
                            fontSize: m.px(12),
                            color: Colors.white,
                            fontWeight: FontWeight.w800,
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
    );
  }

  Widget _buildFrames(
    BuildContext context,
    TvMetrics m,
    PhotoJourneyTripSummary trip,
  ) {
    final feed = _feed;
    if (feed == null) return const SizedBox.shrink();
    if (feed.items.isEmpty) {
      if (feed.hasMore && !feed.loading) {
        unawaited(_loadMore());
      }
      return feed.loading
          ? const Center(child: CircularProgressIndicator())
          : Center(
              child: Text(
                tr('tv.photo.common.empty'),
                style: TextStyle(color: Theme.of(context).colorScheme.onSurfaceVariant),
              ),
            );
    }
    return TvPhotoGrid(
      items: feed.items,
      columns: 5,
      controller: _gridScroll,
      focusNodes: _frameNodes,
      focusNodePrefix: 'tv-photo-trip-frame',
      onOpen: (item, index) {
        widget.onOpenViewer(
          TvViewerSource(
            items: feed.items,
            loadMore: feed.loadMore,
            title: trip.title,
          ),
          index,
        );
      },
      onLoadMore: _loadMore,
      loadingMore: feed.loading,
      hasMore: feed.hasMore,
      loadMoreFailed: _moreFailed,
      onRetryLoadMore: () {
        setState(() => _moreFailed = false);
        unawaited(_loadMore());
      },
    );
  }
}