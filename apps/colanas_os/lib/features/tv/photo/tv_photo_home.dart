import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../../core/session.dart';
import '../tv_focus.dart';
import 'tv_photo_widgets.dart';

/// 相册首页（设计稿 §5.3）：Hero「最近旅程」+ 四排货架（最近旅程 / 人物 /
/// 那年今日 / 最近照片），每排（除那年今日）行尾一张可聚焦入口卡。
/// 「人物」上方另有全宽的「时间轴」入口（2026-12-29 新增，与顶部「时间轴」tab 并行）。
///
/// 数据加载在 `TvPhotoSection`（分块到达：哪个块先回来先 setState 填哪块），
/// 这里只负责按可用数据渲染；`summary == null` 表示还在加载。
class TvPhotoHome extends StatefulWidget {
  const TvPhotoHome({
    super.key,
    required this.firstFocusNode,
    required this.summary,
    required this.trips,
    required this.tripsTotal,
    required this.recent,
    required this.summaryFailed,
    required this.tripsFailed,
    required this.recentFailed,
    required this.heroNode,
    required this.journeyNodes,
    required this.personNodes,
    required this.onThisDayNodes,
    required this.timelineEntryNode,
    required this.timelineTopEntryNode,
    required this.journeysEntryNode,
    required this.peopleEntryNode,
    required this.onOpenTimeline,
    required this.onOpenTimelineFromTop,
    required this.onOpenPeopleWall,
    required this.onOpenPerson,
    required this.onOpenJourneys,
    required this.onOpenJourney,
    required this.onOpenRecent,
    required this.onOpenOnThisDay,
    this.albums = const <PhotoAlbum>[],
    this.albumNodes = const <String, FocusNode>{},
    this.onOpenAlbum,
    this.saverEntryNode,
    this.onOpenSaver,
  });

  final FocusNode? firstFocusNode;
  final PhotoHomeSummary? summary;
  final List<PhotoJourneyTripSummary>? trips;
  final int tripsTotal;

  /// 最近照片这一页（首页只显示前 12 张；查看器 feed 用同一份 feed）。
  final PhotoTimelineResponse? recent;
  final bool summaryFailed;
  final bool tripsFailed;
  final bool recentFailed;

  final FocusNode heroNode;
  final Map<String, FocusNode> journeyNodes;
  final Map<String, FocusNode> personNodes;
  final Map<String, FocusNode> onThisDayNodes;
  final FocusNode timelineEntryNode;

  /// 「人物」上方全宽时间轴入口的焦点节点。
  final FocusNode timelineTopEntryNode;
  final FocusNode journeysEntryNode;
  final FocusNode peopleEntryNode;

  final VoidCallback onOpenTimeline;
  final VoidCallback onOpenTimelineFromTop;
  final VoidCallback onOpenPeopleWall;
  final void Function(PhotoHomePerson person) onOpenPerson;
  final VoidCallback onOpenJourneys;
  final void Function(PhotoJourneyTripSummary trip) onOpenJourney;
  final void Function(PhotoItem item, int index) onOpenRecent;
  final void Function(PhotoHomeOnThisDay day) onOpenOnThisDay;

  /// P2 相册排：有相册（items > 0）才出现；默认空不显示。
  final List<PhotoAlbum> albums;
  final Map<String, FocusNode> albumNodes;
  final void Function(PhotoAlbum album)? onOpenAlbum;

  /// P2 屏保入口（「最近照片」行尾，时间轴卡之后）：
  final FocusNode? saverEntryNode;
  final VoidCallback? onOpenSaver;

  @override
  State<TvPhotoHome> createState() => _TvPhotoHomeState();
}

class _TvAlbumCard extends StatelessWidget {
  const _TvAlbumCard({
    required this.album,
    required this.width,
    required this.focusNode,
    required this.onTap,
  });

  final PhotoAlbum album;
  final double width;
  final FocusNode focusNode;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    final cover = (album.coverPath ?? '').trim();
    return SizedBox(
      width: width,
      child: TvFocusCard(
        focusNode: focusNode,
        radius: m.px(14),
        onTap: onTap,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          mainAxisSize: MainAxisSize.min,
          children: [
            ClipRRect(
              borderRadius: BorderRadius.circular(m.px(14)),
              child: Container(
                width: width,
                height: width * 2 / 3,
                color: Colors.white.withValues(alpha: 0.06),
                child: cover.isEmpty
                    ? Icon(
                        Icons.photo_album_outlined,
                        size: m.px(46),
                        color: scheme.primary,
                      )
                    : Image.network(
                        tvThumbUrlOfPath(cover, size: 480),
                        headers: ApiSession.instance.authHeaders,
                        fit: BoxFit.cover,
                        errorBuilder: (_, _, _) => Icon(
                          Icons.photo_album_outlined,
                          size: m.px(46),
                          color: scheme.primary,
                        ),
                      ),
              ),
            ),
            SizedBox(height: m.px(8)),
            Text(
              album.name,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                fontSize: m.px(16),
                fontWeight: FontWeight.w700,
                color: scheme.onSurface,
              ),
            ),
            SizedBox(height: m.px(3)),
            Text(
              tr('tv.photo.people.photosCount', {'count': album.items}),
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                fontSize: m.px(12.5),
                color: scheme.onSurfaceVariant,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _TvPhotoHomeState extends State<TvPhotoHome> {
  final Map<String, FocusNode> _recentNodes = <String, FocusNode>{};
  bool _placeholderFocused = false;

  @override
  void dispose() {
    for (final node in _recentNodes.values) {
      node.dispose();
    }
    super.dispose();
  }

  FocusNode _recentNode(String id) => _recentNodes.putIfAbsent(
    id,
    () => FocusNode(debugLabel: 'tv-photo-home-recent-$id'),
  );

  bool _hasHero(List<PhotoJourneyTripSummary>? trips) =>
      trips != null && trips.isNotEmpty && trips.first.coverPath.isNotEmpty;

  @override
  void didUpdateWidget(covariant TvPhotoHome oldWidget) {
    super.didUpdateWidget(oldWidget);
    // 加载骨架上的「首焦点占位」有焦点，数据到达后把同一个节点交给真正的首卡。
    if (_placeholderFocused && !_hasHero(oldWidget.trips) && widget.trips != null) {
      _placeholderFocused = false;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) widget.firstFocusNode?.requestFocus();
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    final summary = widget.summary;
    final trips = widget.trips;
    final recent = widget.recent;
    final allLoaded = summary != null && trips != null && recent != null;
    final nothing =
        allLoaded &&
        trips.isEmpty &&
        recent.items.isEmpty &&
        summary.people.items.isEmpty &&
        summary.onThisDay.isEmpty;

    if (allLoaded && nothing) {
      return NasEmptyState(
        title: tr('tv.photo.home.emptyTitle'),
        message: tr('tv.photo.home.emptyHint'),
        icon: Icons.photo_outlined,
      );
    }

    final hero = _hasHero(trips);
    var anchorUsed = false;
    FocusNode? takeAnchorIfFree() {
      if (!anchorUsed) {
        anchorUsed = true;
        return widget.heroNode;
      }
      return null;
    }

    final children = <Widget>[];
    void gap(double h) => children.add(SizedBox(height: m.px(h)));

    // ---------------- Hero / 最近旅程 ----------------
    if (hero) {
      final first = trips!.first;
      children.add(
        TvJourneyHeroCard(
          trip: first,
          focusNode: takeAnchorIfFree(),
          onTap: () => widget.onOpenJourney(first),
        ),
      );
      gap(18);
    }
    if (trips == null) {
      if (!widget.tripsFailed) {
        // 骨架 + 焦点占位（数据到达后把焦点交还给真正的首卡）
        children.add(
          TvFocusCard(
            focusNode: takeAnchorIfFree(),
            onTap: () {},
            onFocused: () => _placeholderFocused = true,
            radius: m.px(16),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                TvSkeletonBar(height: m.px(20), width: m.px(160)),
                SizedBox(height: m.px(12)),
                Row(
                  children: [
                    for (var i = 0; i < 5; i += 1) ...[
                      if (i > 0) SizedBox(width: m.px(14)),
                      Expanded(
                        child: TvSkeletonBar(
                          height: m.px(191),
                          width: double.infinity,
                        ),
                      ),
                    ],
                  ],
                ),
              ],
            ),
          ),
        );
        gap(18);
      }
    } else if (trips.isNotEmpty) {
      final journeyRow = <Widget>[
        for (final trip in trips.take(8))
          TvJourneyCard(
            trip: trip,
            width: m.px(340),
            height: m.px(191),
            focusNode: widget.journeyNodes.putIfAbsent(
              trip.id,
              () => FocusNode(debugLabel: 'tv-photo-home-trip-${trip.id}'),
            ),
            onTap: () => widget.onOpenJourney(trip),
          ),
        TvEntryCard(
          width: m.px(340),
          height: m.px(191),
          icon: Icons.arrow_forward_rounded,
          title: tr('tv.photo.home.all'),
          subtitle: tr('tv.photo.home.seeAllTrips', {
            'count': widget.tripsTotal > 0 ? widget.tripsTotal : trips.length,
          }),
          focusNode: widget.journeysEntryNode,
          onTap: widget.onOpenJourneys,
        ),
      ];
      children.add(
        TvSectionHeader(
          title: tr('tv.photo.home.recentTrips'),
          trailing: Text(
            tr('tv.photo.home.seeAllTrips', {
              'count': widget.tripsTotal > 0 ? widget.tripsTotal : trips.length,
            }),
            style: TextStyle(fontSize: m.px(13), color: scheme.onSurfaceVariant),
          ),
        ),
      );
      children.add(_horizontalRow(m, journeyRow));
      gap(18);
    }

    // ---------------- 相册（P2，有才显示） ----------------
    if (widget.albums.isNotEmpty && widget.onOpenAlbum != null) {
      final albumRow = <Widget>[
        for (final album in widget.albums)
          _TvAlbumCard(
            album: album,
            width: m.px(220),
            focusNode: widget.albumNodes.putIfAbsent(
              album.id,
              () => FocusNode(debugLabel: 'tv-photo-home-album-${album.id}'),
            ),
            onTap: () => widget.onOpenAlbum!(album),
          ),
      ];
      children.add(TvSectionHeader(title: tr('tv.photo.home.albums')));
      children.add(_horizontalRow(m, albumRow));
      gap(18);
    }

    // ---------------- 时间轴入口（人物上方） ----------------
    children.add(
      TvFocusCard(
        key: const ValueKey<String>('tv-photo-home-timeline-top'),
        focusNode: widget.timelineTopEntryNode,
        radius: m.px(14),
        onTap: widget.onOpenTimelineFromTop,
        child: Container(
          height: m.px(66),
          padding: EdgeInsets.symmetric(horizontal: m.px(18)),
          decoration: BoxDecoration(
            borderRadius: BorderRadius.circular(m.px(14)),
            gradient: LinearGradient(
              colors: [
                scheme.primary.withValues(alpha: 0.22),
                scheme.primary.withValues(alpha: 0.08),
                Colors.white.withValues(alpha: 0.045),
              ],
              stops: const [0.0, 0.62, 1.0],
            ),
            border: Border.all(
              color: scheme.primary.withValues(alpha: 0.32),
            ),
          ),
          child: Row(
            children: [
              Container(
                width: m.px(40),
                height: m.px(40),
                decoration: BoxDecoration(
                  borderRadius: BorderRadius.circular(m.px(12)),
                  color: scheme.primary.withValues(alpha: 0.24),
                ),
                child: Icon(
                  Icons.view_timeline_outlined,
                  size: m.px(22),
                  color: scheme.primary,
                ),
              ),
              SizedBox(width: m.px(14)),
              Expanded(
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      tr('tv.photo.home.timeline'),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: m.px(19),
                        fontWeight: FontWeight.w800,
                        color: scheme.onSurface,
                      ),
                    ),
                    SizedBox(height: m.px(4)),
                    Text(
                      tr('tv.photo.home.timelineHint'),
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
              SizedBox(width: m.px(14)),
              Text(
                tr('tv.photo.home.timelineGo'),
                style: TextStyle(
                  fontSize: m.px(13),
                  fontWeight: FontWeight.w700,
                  color: scheme.primary,
                ),
              ),
              SizedBox(width: m.px(5)),
              Icon(
                Icons.chevron_right_rounded,
                size: m.px(18),
                color: scheme.primary,
              ),
            ],
          ),
        ),
      ),
    );
    gap(8);

    // ---------------- 人物 ----------------
    if (summary == null) {
      if (!widget.summaryFailed) {
        children.add(TvSkeletonBar(height: m.px(20), width: m.px(120)));
        gap(10);
        children.add(
          Row(
            children: [
              for (var i = 0; i < 8; i += 1) ...[
                if (i > 0) SizedBox(width: m.px(14)),
                TvSkeletonBar(height: m.px(176), width: m.px(150)),
              ],
            ],
          ),
        );
        gap(18);
      }
    } else if (summary.people.items.isNotEmpty) {
      final personRow = <Widget>[
        for (final person in summary.people.items)
          TvPersonCard(
            name: (person.name ?? '').trim(),
            count: person.size,
            coverPath: person.coverPath,
            width: m.px(176),
            avatarSize: m.px(150),
            focusNode: widget.personNodes.putIfAbsent(
              person.id,
              () => FocusNode(debugLabel: 'tv-photo-home-person-${person.id}'),
            ),
            onTap: () => widget.onOpenPerson(person),
          ),
        TvEntryCard(
          width: m.px(176),
          height: m.px(220),
          icon: Icons.groups_2_outlined,
          title: tr('tv.photo.home.all'),
          subtitle: tr('tv.photo.people.title'),
          focusNode: widget.peopleEntryNode,
          onTap: widget.onOpenPeopleWall,
        ),
      ];
      children.add(TvSectionHeader(title: tr('tv.photo.home.people')));
      children.add(_horizontalRow(m, personRow));
      gap(18);
    }

    // ---------------- 那年今日 ----------------
    if (summary != null && summary.onThisDay.isNotEmpty) {
      final dayRow = <Widget>[
        for (final day in summary.onThisDay)
          TvOnThisDayCard(
            year: day.year,
            count: day.photoCount,
            items: day.items,
            width: m.px(300),
            height: m.px(180),
            focusNode: widget.onThisDayNodes.putIfAbsent(
              '${day.year}',
              () => FocusNode(debugLabel: 'tv-photo-home-otd-${day.year}'),
            ),
            onTap: () => widget.onOpenOnThisDay(day),
          ),
      ];
      children.add(
        TvSectionHeader(
          title: tr('tv.photo.home.onThisDay'),
          trailing: Text(
            summary.onThisDay.first.date,
            style: TextStyle(fontSize: m.px(13), color: scheme.onSurfaceVariant),
          ),
        ),
      );
      children.add(_horizontalRow(m, dayRow));
      gap(18);
    }

    // ---------------- 最近照片 ----------------
    if (recent == null) {
      if (!widget.recentFailed) {
        children.add(TvSkeletonBar(height: m.px(20), width: m.px(140)));
        gap(10);
        children.add(
          Row(
            children: [
              for (var i = 0; i < 10; i += 1) ...[
                if (i > 0) SizedBox(width: m.px(10)),
                Expanded(
                  child: TvSkeletonBar(height: m.px(118), width: double.infinity),
                ),
              ],
            ],
          ),
        );
      }
    } else if (recent.items.isNotEmpty) {
      final shown = recent.items.take(12).toList();
      final recentRow = <Widget>[
        for (var i = 0; i < shown.length; i += 1)
          TvFocusCard(
            key: ValueKey<String>('tv-photo-home-recent-${shown[i].id}'),
            focusNode: _recentNode(shown[i].id),
            radius: m.px(12),
            onTap: () => widget.onOpenRecent(shown[i], i),
            child: TvPhotoTileView(
              item: shown[i],
              width: m.px(158),
              height: m.px(118),
              thumbSize: 320,
            ),
          ),
        TvEntryCard(
          width: m.px(158),
          height: m.px(118),
          icon: Icons.view_timeline_outlined,
          title: tr('tv.photo.home.timeline'),
          focusNode: widget.timelineEntryNode,
          onTap: widget.onOpenTimeline,
        ),
        if (widget.saverEntryNode != null && widget.onOpenSaver != null)
          TvEntryCard(
            width: m.px(158),
            height: m.px(118),
            icon: Icons.slideshow_outlined,
            title: tr('tv.photo.home.saver'),
            focusNode: widget.saverEntryNode!,
            onTap: widget.onOpenSaver!,
          ),
      ];
      children.add(TvSectionHeader(title: tr('tv.photo.home.recent')));
      children.add(_horizontalRow(m, recentRow));
    }

    if (widget.summaryFailed || widget.tripsFailed || widget.recentFailed) {
      gap(14);
      children.add(
        Padding(
          padding: EdgeInsets.symmetric(horizontal: m.px(6)),
          child: Text(
            tr('tv.photo.home.partialFailed'),
            style: TextStyle(fontSize: m.px(13), color: scheme.onSurfaceVariant),
          ),
        ),
      );
    }

    return SingleChildScrollView(
      padding: EdgeInsets.only(top: m.px(2), bottom: m.px(24)),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: children,
      ),
    );
  }

  Widget _horizontalRow(TvMetrics m, List<Widget> children) {
    return SingleChildScrollView(
      scrollDirection: Axis.horizontal,
      padding: EdgeInsets.symmetric(horizontal: m.px(6), vertical: m.px(4)),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          for (var i = 0; i < children.length; i += 1) ...[
            if (i > 0) SizedBox(width: m.px(14)),
            children[i],
          ],
        ],
      ),
    );
  }
}