import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../../core/session.dart';
import '../tv_focus.dart';
import 'tv_photo_album_page.dart';
import 'tv_photo_feed.dart';
import 'tv_photo_home.dart';
import 'tv_photo_journeys_page.dart';
import 'tv_photo_people_page.dart';
import 'tv_photo_screensaver_page.dart';
import 'tv_photo_timeline_page.dart';
import 'tv_photo_viewer_page.dart';

/// TV 相册分区（设计稿 §5.2）：持有分区内页面栈与首页数据缓存。
///
/// - 页面栈：home → timeline / peopleWall → person / journeys → journey；
///   `back.handler` 逐级弹栈；栈空返回 false 交回外壳（回顶栏）。
/// - 时间轴页在栈顶且焦点在右侧索引栏内时，Back 先让焦点回网格（不弹栈）。
/// - 首页三请求并发、各自 setState 分块到达；summary 缓存给时间轴页用。
class TvPhotoSection extends StatefulWidget {
  const TvPhotoSection({
    super.key,
    required this.back,
    this.firstFocusNode,
    this.onSwitchToTimelineTab,
  });

  final TvBackController back;

  /// 顶部 tab 下键进入内容时，外壳会 request 这个节点。
  final FocusNode? firstFocusNode;

  /// 点击相册首页「人物」上方的全宽时间轴入口时，由外壳切到顶部「时间轴」tab；
  /// 为空（例如无顶部时间轴 tab）时退回分区内推入时间轴页。
  final VoidCallback? onSwitchToTimelineTab;

  @override
  State<TvPhotoSection> createState() => _TvPhotoSectionState();
}

enum _PhotoRouteKind { timeline, peopleWall, unnamedPeople, person, journeys, journey, album }

class _PhotoRoute {
  const _PhotoRoute({
    required this.kind,
    this.personId,
    this.personName,
    this.personCount,
    this.faceId,
    this.coverPath,
    this.tripId,
    this.trip,
    this.returnFocus,
    this.unnamedTotal,
    this.album,
  });

  final _PhotoRouteKind kind;
  final String? personId;
  final String? personName;
  final int? personCount;
  final String? faceId;
  final String? coverPath;
  final String? tripId;
  final PhotoJourneyTripSummary? trip;

  /// 从哪个入口打开的时间轴页（返回时聚焦回该入口）。
  final FocusNode? returnFocus;

  /// 未命名人物簇墙的总簇数（来自人物墙统计）。
  final int? unnamedTotal;

  /// 打开的相册（相册详情页用）。
  final PhotoAlbum? album;
}

class _TvPhotoSectionState extends State<TvPhotoSection> {
  final List<_PhotoRoute> _stack = <_PhotoRoute>[];
  final GlobalKey<TvPhotoTimelinePageState> _timelineKey =
      GlobalKey<TvPhotoTimelinePageState>();
  final FocusNode _ownedFirstFocus = FocusNode(debugLabel: 'tv-photo-first');

  // 首页数据（分块到达）。
  PhotoHomeSummary? _summary;
  bool _summaryFailed = false;
  List<PhotoJourneyTripSummary>? _trips;
  int _tripsTotal = 0;
  bool _tripsFailed = false;
  PhotoTimelineResponse? _recent;
  TvPhotoFeed? _recentFeed;
  bool _recentFailed = false;
  List<PhotoAlbum> _albums = const <PhotoAlbum>[];

  // 跨页面持有的焦点节点池（返回时能聚焦回原卡）。
  final Map<String, FocusNode> _homeJourneyNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _homePersonNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _homeOnThisDayNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _peopleWallNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _journeyListNodes = <String, FocusNode>{};
  final Map<String, FocusNode> _albumNodes = <String, FocusNode>{};
  final FocusNode _homeTimelineEntry = FocusNode(
    debugLabel: 'tv-photo-home-timeline',
  );
  final FocusNode _homeSaverEntry = FocusNode(
    debugLabel: 'tv-photo-home-saver',
  );
  final FocusNode _homeTimelineTopEntry = FocusNode(
    debugLabel: 'tv-photo-home-timeline-top',
  );
  final FocusNode _homeJourneysEntry = FocusNode(
    debugLabel: 'tv-photo-home-journeys',
  );
  final FocusNode _homePeopleEntry = FocusNode(
    debugLabel: 'tv-photo-home-people',
  );

  FocusNode get _firstFocus => widget.firstFocusNode ?? _ownedFirstFocus;

  ApiClient get _client => ApiSession.instance.client;

  @override
  void initState() {
    super.initState();
    widget.back.handler = _handleBack;
    widget.back.overlay = _hasOverlay;
    _loadHome();
  }

  @override
  void dispose() {
    if (widget.back.handler == _handleBack) {
      widget.back.handler = null;
      widget.back.overlay = null;
    }
    for (final map in [
      _homeJourneyNodes,
      _homePersonNodes,
      _homeOnThisDayNodes,
      _peopleWallNodes,
      _journeyListNodes,
      _albumNodes,
    ]) {
      for (final node in map.values) {
        node.dispose();
      }
    }
    _homeTimelineEntry.dispose();
    _homeTimelineTopEntry.dispose();
    _homeSaverEntry.dispose();
    _homeJourneysEntry.dispose();
    _homePeopleEntry.dispose();
    _ownedFirstFocus.dispose();
    super.dispose();
  }

  bool _hasOverlay() => _stack.isNotEmpty;

  void _loadHome() {
    unawaited(_loadSummary());
    unawaited(_loadTrips());
    unawaited(_loadRecent());
    unawaited(_loadAlbums());
  }

  Future<void> _loadAlbums() async {
    try {
      final res = await _client.photoAlbumList();
      if (!mounted) return;
      setState(() {
        _albums = [
          for (final a in res.items)
            if (a.items > 0) a,
        ];
      });
    } catch (_) {
      if (!mounted) return;
      setState(() => _albums = const <PhotoAlbum>[]);
    }
  }

  Future<void> _loadSummary() async {
    try {
      final res = await _client.photoHomeSummary();
      if (!mounted) return;
      setState(() {
        _summary = res;
        _summaryFailed = false;
      });
    } catch (_) {
      if (!mounted) return;
      setState(() => _summaryFailed = true);
    }
  }

  Future<void> _loadTrips() async {
    try {
      final res = await _client.photoJourneyTrips(limit: 10, sort: 'time');
      if (!mounted) return;
      setState(() {
        _trips = res.items;
        _tripsTotal = res.total;
        _tripsFailed = false;
      });
    } catch (_) {
      if (!mounted) return;
      setState(() => _tripsFailed = true);
    }
  }

  Future<void> _loadRecent() async {
    try {
      final res = await _client.photoTimeline(limit: 16);
      if (!mounted) return;
      setState(() {
        _recent = res;
        _recentFeed = TvPhotoFeed(
          title: tr('tv.photo.timeline.title'),
          loader: (cursor) async {
            final page = await _client.photoTimeline(
              cursor: cursor,
              limit: 120,
            );
            return TvPhotoFeedPage(
              items: page.items,
              nextCursor: page.nextCursor,
            );
          },
          initialItems: res.items,
          initialNextCursor: res.nextCursor,
        );
        _recentFailed = false;
      });
    } catch (_) {
      if (!mounted) return;
      setState(() => _recentFailed = true);
    }
  }

  // ---------------------------------------------------------------------------
  // 导航
  // ---------------------------------------------------------------------------

  void _push(_PhotoRoute route) {
    setState(() => _stack.add(route));
  }

  void _openTimeline() => _openTimelineFromTop();

  void _openTimelineFromTop() {
    final switchTab = widget.onSwitchToTimelineTab;
    if (switchTab != null) {
      switchTab();
      return;
    }
    _push(
      _PhotoRoute(
        kind: _PhotoRouteKind.timeline,
        returnFocus: _homeTimelineTopEntry,
      ),
    );
  }

  void _openPeopleWall() =>
      _push(const _PhotoRoute(kind: _PhotoRouteKind.peopleWall));

  void _openUnnamedPeople(int total) {
    _push(_PhotoRoute(kind: _PhotoRouteKind.unnamedPeople, unnamedTotal: total));
  }

  void _openAlbum(PhotoAlbum album) {
    _push(_PhotoRoute(kind: _PhotoRouteKind.album, album: album));
  }

  void _openPersonFromHome(PhotoHomePerson person) {
    _push(
      _PhotoRoute(
        kind: _PhotoRouteKind.person,
        personId: person.id,
        personName: (person.name ?? '').trim(),
        personCount: person.size,
        coverPath: person.coverPath,
      ),
    );
  }

  void _openPersonFromWall(PhotoFaceClusterItem cluster) {
    _push(
      _PhotoRoute(
        kind: _PhotoRouteKind.person,
        personId: cluster.id,
        personName: (cluster.name ?? '').trim(),
        personCount: cluster.size,
        faceId: cluster.coverFaceId,
      ),
    );
  }

  void _openJourneys() =>
      _push(const _PhotoRoute(kind: _PhotoRouteKind.journeys));

  void _openJourney(PhotoJourneyTripSummary trip) {
    _push(
      _PhotoRoute(
        kind: _PhotoRouteKind.journey,
        tripId: trip.id,
        trip: trip,
      ),
    );
  }

  Future<void> _openSaver() async {
    await TvPhotoScreensaverPage.open(context);
    if (!mounted) return;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      if (_homeSaverEntry.context?.mounted ?? false) {
        _homeSaverEntry.requestFocus();
      }
    });
  }

  Future<void> _openViewer(TvViewerSource source, int index) async {
    await TvPhotoViewerPage.open(context, source, index);
  }

  Future<void> _openOnThisDay(PhotoHomeOnThisDay day) async {
    final now = DateTime.now();
    List<PhotoItem> items = day.items;
    int count = day.photoCount;
    try {
      final res = await _client.photoOnThisDay(
        month: now.month,
        day: now.day,
        perYear: 60,
      );
      for (final y in res.years) {
        if (y.year == day.year && y.items.isNotEmpty) {
          items = y.items;
          count = y.photoCount;
          break;
        }
      }
    } catch (_) {
      // 用首页拼贴里的那几张兜底。
    }
    if (!mounted || items.isEmpty) return;
    final title = tr('tv.photo.onThisDay.yearCount', {
      'year': day.year,
      'date': day.date,
      'count': count,
    });
    await TvPhotoViewerPage.open(
      context,
      TvViewerSource(items: items, title: title),
      0,
    );
    if (!mounted) return;
    _homeOnThisDayNodes['${day.year}']?.requestFocus();
  }

  Future<void> _openRecent(PhotoItem item, int index) async {
    final feed = _recentFeed;
    final items = feed?.items ?? _recent?.items ?? const <PhotoItem>[];
    if (items.isEmpty) return;
    final safeIndex = index.clamp(0, items.length - 1);
    await TvPhotoViewerPage.open(
      context,
      TvViewerSource(
        items: items,
        loadMore: feed?.loadMore,
        title: tr('tv.photo.timeline.title'),
      ),
      safeIndex,
    );
  }

  bool _handleBack() {
    if (_stack.isEmpty) return false;
    final top = _stack.last;
    if (top.kind == _PhotoRouteKind.timeline) {
      if (_timelineKey.currentState?.exitRailIfFocused() ?? false) return true;
    }
    setState(() => _stack.removeLast());
    _restoreFocusAfterPop(top);
    return true;
  }

  void _restoreFocusAfterPop(_PhotoRoute popped) {
    FocusNode? target;
    if (_stack.isEmpty) {
      target = switch (popped.kind) {
        _PhotoRouteKind.timeline =>
          popped.returnFocus ?? _homeTimelineEntry,
        _PhotoRouteKind.peopleWall =>
          _peopleWallNodes[popped.personId] ?? _homePeopleEntry,
        _PhotoRouteKind.unnamedPeople => _peopleWallNodes['__unnamed__'],
        _PhotoRouteKind.person =>
          _homePersonNodes[popped.personId] ?? _homePeopleEntry,
        _PhotoRouteKind.journeys => _homeJourneysEntry,
        _PhotoRouteKind.journey =>
          _homeJourneyNodes[popped.tripId] ?? _homeJourneysEntry,
        _PhotoRouteKind.album =>
          popped.album == null ? null : _albumNodes[popped.album!.id],
      };
    } else {
      final nowTop = _stack.last;
      if ((nowTop.kind == _PhotoRouteKind.peopleWall ||
              nowTop.kind == _PhotoRouteKind.unnamedPeople) &&
          popped.kind == _PhotoRouteKind.person &&
          popped.personId != null) {
        target = _peopleWallNodes[popped.personId];
      } else if (popped.kind == _PhotoRouteKind.unnamedPeople) {
        target = _peopleWallNodes['__unnamed__'] ?? _homePeopleEntry;
      } else if (nowTop.kind == _PhotoRouteKind.journeys &&
          popped.kind == _PhotoRouteKind.journey &&
          popped.tripId != null) {
        target = _journeyListNodes[popped.tripId];
      }
    }
    if (target == null) return;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      if (target!.context != null) target.requestFocus();
    });
  }

  @override
  Widget build(BuildContext context) {
    if (_stack.isEmpty) {
      return TvPhotoHome(
        firstFocusNode: _firstFocus,
        summary: _summary,
        trips: _trips,
        tripsTotal: _tripsTotal,
        recent: _recent,
        summaryFailed: _summaryFailed,
        tripsFailed: _tripsFailed,
        recentFailed: _recentFailed,
        heroNode: _firstFocus,
        journeyNodes: _homeJourneyNodes,
        personNodes: _homePersonNodes,
        onThisDayNodes: _homeOnThisDayNodes,
        timelineEntryNode: _homeTimelineEntry,
        timelineTopEntryNode: _homeTimelineTopEntry,
        journeysEntryNode: _homeJourneysEntry,
        peopleEntryNode: _homePeopleEntry,
        onOpenTimeline: _openTimeline,
        onOpenTimelineFromTop: _openTimelineFromTop,
        onOpenPeopleWall: _openPeopleWall,
        onOpenPerson: _openPersonFromHome,
        onOpenJourneys: _openJourneys,
        onOpenJourney: _openJourney,
        onOpenRecent: _openRecent,
        onOpenOnThisDay: _openOnThisDay,
        albums: _albums,
        albumNodes: _albumNodes,
        onOpenAlbum: _openAlbum,
        saverEntryNode: _homeSaverEntry,
        onOpenSaver: _openSaver,
      );
    }
    final top = _stack.last;
    switch (top.kind) {
      case _PhotoRouteKind.timeline:
        return TvPhotoTimelinePage(
          key: _timelineKey,
          summary: _summary,
          onOpenViewer: _openViewer,
        );
      case _PhotoRouteKind.peopleWall:
        return TvPhotoPeoplePage(
          nodes: _peopleWallNodes,
          onOpenPerson: _openPersonFromWall,
          onOpenUnnamed: _openUnnamedPeople,
        );
      case _PhotoRouteKind.unnamedPeople:
        return TvUnnamedPeoplePage(
          key: const ValueKey<String>('unnamed-people'),
          nodes: _peopleWallNodes,
          onOpenPerson: _openPersonFromWall,
          initialTotal: top.unnamedTotal,
        );
      case _PhotoRouteKind.person:
        return TvPersonDetailPage(
          key: ValueKey<String>('person-${top.personId}'),
          personId: top.personId ?? '',
          name: top.personName ?? '',
          initialCount: top.personCount ?? 0,
          faceId: top.faceId,
          coverPath: top.coverPath,
          onOpenViewer: _openViewer,
        );
      case _PhotoRouteKind.journeys:
        return TvPhotoJourneyListPage(
          nodes: _journeyListNodes,
          onOpenTrip: _openJourney,
        );
      case _PhotoRouteKind.album:
        final album = top.album;
        if (album == null) return const SizedBox.shrink();
        return TvAlbumPage(
          key: ValueKey<String>('album-${album.id}'),
          album: album,
          onOpenViewer: _openViewer,
        );
      case _PhotoRouteKind.journey:
        return TvPhotoJourneyDetailPage(
          key: ValueKey<String>('trip-${top.tripId}'),
          tripId: top.tripId ?? '',
          fallbackTrip: top.trip!,
          onOpenViewer: _openViewer,
        );
    }
  }
}

/// 顶部「时间轴」tab 的根分区：直接打开时间轴页，不经过相册首页。
///
/// - 账号有相册权限才会被外壳挂出（外壳直接用此分区）；
/// - 索引栏内按返回先退栏；否则返回 false 交回外壳把焦点送回顶部 tab；
/// - summary 只用于统计串与年份集合，失败时时间轴页自己用 photoYearCovers 兜底。
class TvPhotoTimelineSection extends StatefulWidget {
  const TvPhotoTimelineSection({
    super.key,
    required this.back,
    this.firstFocusNode,
  });

  final TvBackController back;
  final FocusNode? firstFocusNode;

  @override
  State<TvPhotoTimelineSection> createState() => _TvPhotoTimelineSectionState();
}

class _TvPhotoTimelineSectionState extends State<TvPhotoTimelineSection> {
  final GlobalKey<TvPhotoTimelinePageState> _timelineKey =
      GlobalKey<TvPhotoTimelinePageState>();
  PhotoHomeSummary? _summary;

  ApiClient get _client => ApiSession.instance.client;

  @override
  void initState() {
    super.initState();
    widget.back.handler = _handleBack;
    widget.back.overlay = () => false;
    _loadSummary();
  }

  @override
  void dispose() {
    if (widget.back.handler == _handleBack) {
      widget.back.handler = null;
      widget.back.overlay = null;
    }
    super.dispose();
  }

  Future<void> _loadSummary() async {
    try {
      final res = await _client.photoHomeSummary();
      if (!mounted) return;
      setState(() => _summary = res);
    } catch (_) {
      // 统计串退回「全部照片」，年份由时间轴页自己兜底。
    }
  }

  bool _handleBack() {
    if (_timelineKey.currentState?.exitRailIfFocused() ?? false) return true;
    return false;
  }

  Future<void> _openViewer(TvViewerSource source, int index) async {
    await TvPhotoViewerPage.open(context, source, index);
  }

  @override
  Widget build(BuildContext context) {
    return TvPhotoTimelinePage(
      key: _timelineKey,
      summary: _summary,
      onOpenViewer: _openViewer,
    );
  }
}