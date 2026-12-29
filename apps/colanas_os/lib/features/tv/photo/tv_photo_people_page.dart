import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../../core/session.dart';
import '../tv_focus.dart';
import 'tv_photo_feed.dart';
import 'tv_photo_grid.dart';
import 'tv_photo_viewer_page.dart';
import 'tv_photo_widgets.dart';

/// 人物墙（设计稿 §5.5）：已命名人物 + 行尾「未命名人物」入口（P2，有未命名簇才出现）。
///
/// 数据：`photoFaceClusters(limit: 500, namedOnly: true)` 按 size 倒序；具名簇豁免 minCount
/// 必在。服务端 `namedOnly` 直接过滤未命名碎簇（P1）；客户端仍保留一次
/// `name` 非空兜底过滤（兼容未升级的旧内核），具名不足且还有 nextCursor 再翻一页（上限 2 页）。
/// 未命名总数 = `minCount=1` 全量 total - 具名 total；电视上不提供命名，只读浏览。
class TvPhotoPeoplePage extends StatefulWidget {
  const TvPhotoPeoplePage({
    super.key,
    required this.nodes,
    required this.onOpenPerson,
    required this.onOpenUnnamed,
    this.unnamedTotal,
  });

  /// 焦点节点池（按 cluster.id），由分区持有 → 从人物详情返回还能聚焦回原卡。
  final Map<String, FocusNode> nodes;
  final void Function(PhotoFaceClusterItem cluster) onOpenPerson;
  final int? unnamedTotal;
  final ValueChanged<int> onOpenUnnamed;

  @override
  State<TvPhotoPeoplePage> createState() => _TvPhotoPeoplePageState();
}

class _TvPhotoPeoplePageState extends State<TvPhotoPeoplePage> {
  bool _loading = true;
  bool _failed = false;
  bool _autoFocused = false;
  final List<PhotoFaceClusterItem> _people = <PhotoFaceClusterItem>[];
  int _unnamedTotal = 0;

  ApiClient get _client => ApiSession.instance.client;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _failed = false;
    });
    final result = <PhotoFaceClusterItem>[];
    String? cursor;
    int? namedTotal;
    try {
      for (var page = 0; page < 2; page += 1) {
        final res = await _client.photoFaceClusters(
          limit: 500,
          cursor: cursor == null ? null : int.tryParse(cursor),
          namedOnly: true,
        );
        namedTotal ??= res.total;
        for (final item in res.items) {
          final name = (item.name ?? '').trim();
          if (name.isEmpty) continue;
          if (result.any((e) => e.id == item.id)) continue;
          result.add(item);
        }
        cursor = res.nextCursor;
        if (cursor == null) break;
        // 已拿到足够多的具名人物（实测 10 个）就不再翻第二页。
        if (result.length >= 20) break;
      }
    } catch (_) {
      if (mounted) {
        setState(() {
          _loading = false;
          _failed = result.isEmpty;
        });
      }
      return;
    }
    if (!mounted) return;
    var unnamedTotal = 0;
    try {
      final all = await _client.photoFaceClusters(limit: 1, minCount: 1);
      final allTotal = all.total ?? 0;
      unnamedTotal = (allTotal - (namedTotal ?? 0)).clamp(0, 1 << 30);
      if (allTotal == 0) unnamedTotal = 0;
    } catch (_) {
      unnamedTotal = 0;
    }
    if (!mounted) return;
    result.sort((a, b) {
      final s = b.size.compareTo(a.size);
      if (s != 0) return s;
      return (a.name ?? '').compareTo(b.name ?? '');
    });
    setState(() {
      _people
        ..clear()
        ..addAll(result);
      _unnamedTotal = widget.unnamedTotal ?? unnamedTotal;
      _loading = false;
      _failed = false;
    });
    if (!_autoFocused && _people.isNotEmpty) {
      _autoFocused = true;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) return;
        _nodeOf(_people.first.id).requestFocus();
      });
    }
  }

  FocusNode _nodeOf(String id) => widget.nodes.putIfAbsent(
    id,
    () => FocusNode(debugLabel: 'tv-photo-person-$id'),
  );

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    if (_loading) return const Center(child: CircularProgressIndicator());
    if (_failed && _people.isEmpty) {
      return NasErrorState(message: tr('common.error'), onRetry: _load);
    }
    if (_failed && _people.isEmpty && _unnamedTotal <= 0) {
      return NasErrorState(message: tr('common.error'), onRetry: _load);
    }
    if (_people.isEmpty && _unnamedTotal <= 0) {
      return NasEmptyState(
        title: tr('tv.photo.people.empty'),
        message: tr('tv.photo.people.emptyHint'),
        icon: Icons.person_outline_rounded,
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
                tr('tv.photo.people.title'),
                style: TextStyle(
                  fontSize: m.px(20),
                  fontWeight: FontWeight.w800,
                  color: scheme.onSurface,
                ),
              ),
              SizedBox(width: m.px(14)),
              Text(
                tr('tv.photo.people.count', {'count': _people.length}),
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
          child: SingleChildScrollView(
            padding: EdgeInsets.only(bottom: m.px(24), top: m.px(4)),
            child: LayoutBuilder(
              builder: (context, constraints) {
                const gap = 14.0;
                final cols = 9;
                final width = (constraints.maxWidth - m.px(gap) * (cols - 1)) / cols - 1;
                return Wrap(
                  spacing: m.px(gap),
                  runSpacing: m.px(16),
                  children: [
                    for (final person in _people)
                      SizedBox(
                        width: width,
                        child: TvPersonCard(
                          name: (person.name ?? '').trim(),
                          count: person.size,
                          faceId: person.coverFaceId,
                          coverPath: null,
                          width: width,
                          avatarSize: width - m.px(18),
                          focusNode: _nodeOf(person.id),
                          onTap: () => widget.onOpenPerson(person),
                        ),
                      ),
                    if (_unnamedTotal > 0)
                      SizedBox(
                        width: width,
                        child: _TvUnnamedEntryCard(
                          count: _unnamedTotal,
                          focusNode: _nodeOf('__unnamed__'),
                          avatarSize: width - m.px(18),
                          onTap: () => widget.onOpenUnnamed(_unnamedTotal),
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

/// 人物墙行尾的「未命名人物」入口卡（样式对齐 TvPersonCard 的圆头像 + 名称 + 副标题）。
class _TvUnnamedEntryCard extends StatelessWidget {
  const _TvUnnamedEntryCard({
    required this.count,
    required this.focusNode,
    required this.avatarSize,
    required this.onTap,
  });

  final int count;
  final FocusNode focusNode;
  final double avatarSize;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    return TvFocusCard(
      focusNode: focusNode,
      radius: m.px(14),
      onTap: onTap,
      semanticLabel: tr('tv.photo.people.unnamed'),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Container(
            width: avatarSize,
            height: avatarSize,
            decoration: BoxDecoration(
              shape: BoxShape.circle,
              color: Colors.white.withValues(alpha: 0.06),
              border: Border.all(color: Colors.white.withValues(alpha: 0.14)),
            ),
            child: Icon(
              Icons.person_search_outlined,
              size: avatarSize * 0.42,
              color: scheme.primary,
            ),
          ),
          SizedBox(height: m.px(10)),
          Text(
            tr('tv.photo.people.unnamed'),
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              fontSize: m.px(16.5),
              fontWeight: FontWeight.w700,
              color: scheme.onSurface,
            ),
          ),
          SizedBox(height: m.px(4)),
          Text(
            tr('tv.photo.people.unnamedCount', {'count': count}),
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              fontSize: m.px(12.5),
              color: scheme.onSurfaceVariant,
            ),
          ),
        ],
      ),
    );
  }
}

/// 未命名人物簇墙（P2）：只读浏览，电视上不提供命名。
///
/// 数据：`photoFaceClusters(minCount: 1, limit: 120, cursor)` 按 size 倒序分页，
/// 客户端过滤 `name` 为空的簇；行尾「加载更多」继续翻页（最多 20 页）。
class TvUnnamedPeoplePage extends StatefulWidget {
  const TvUnnamedPeoplePage({
    super.key,
    required this.nodes,
    required this.onOpenPerson,
    this.initialTotal,
  });

  final Map<String, FocusNode> nodes;
  final void Function(PhotoFaceClusterItem cluster) onOpenPerson;
  final int? initialTotal;

  @override
  State<TvUnnamedPeoplePage> createState() => _TvUnnamedPeoplePageState();
}

class _TvUnnamedPeoplePageState extends State<TvUnnamedPeoplePage> {
  final List<PhotoFaceClusterItem> _items = <PhotoFaceClusterItem>[];
  final Set<String> _ids = <String>{};
  bool _loading = true;
  bool _failed = false;
  bool _loadingMore = false;
  String? _nextCursor;
  int _pages = 0;

  ApiClient get _client => ApiSession.instance.client;

  @override
  void initState() {
    super.initState();
    _loadMore(first: true);
  }

  FocusNode _nodeOf(String id) => widget.nodes.putIfAbsent(
    id,
    () => FocusNode(debugLabel: 'tv-photo-person-$id'),
  );

  Future<void> _loadMore({bool first = false}) async {
    if (_loadingMore) return;
    if (!first && _nextCursor == null) return;
    if (_pages >= 20) return;
    setState(() {
      if (first) {
        _loading = true;
        _failed = false;
      } else {
        _loadingMore = true;
      }
    });
    try {
      final res = await _client.photoFaceClusters(
        limit: 120,
        minCount: 1,
        cursor: first ? 0 : int.tryParse(_nextCursor ?? ''),
      );
      if (!mounted) return;
      for (final item in res.items) {
        if ((item.name ?? '').trim().isNotEmpty) continue;
        if (_ids.add(item.id)) _items.add(item);
      }
      _pages += 1;
      _nextCursor = res.nextCursor;
      setState(() {
        _loading = false;
        _loadingMore = false;
        _failed = false;
      });
      if (first && _items.isNotEmpty) {
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (!mounted) return;
          final node = _nodeOf(_items.first.id);
          if (node.context?.mounted ?? false) node.requestFocus();
        });
      }
    } catch (_) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _loadingMore = false;
        _failed = first && _items.isEmpty;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    if (_loading) return const Center(child: CircularProgressIndicator());
    if (_failed && _items.isEmpty) {
      return NasErrorState(
        message: tr('common.error'),
        onRetry: () => _loadMore(first: true),
      );
    }
    if (_items.isEmpty) {
      return NasEmptyState(
        title: tr('tv.photo.people.unnamed'),
        message: tr('tv.photo.people.unnamedHint'),
        icon: Icons.person_search_outlined,
      );
    }
    final total = widget.initialTotal ?? _items.length;
    final canMore = _nextCursor != null && _pages < 20;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        SizedBox(
          height: m.px(40),
          child: Row(
            children: [
              Text(
                tr('tv.photo.people.unnamed'),
                style: TextStyle(
                  fontSize: m.px(20),
                  fontWeight: FontWeight.w800,
                  color: scheme.onSurface,
                ),
              ),
              SizedBox(width: m.px(14)),
              Text(
                tr('tv.photo.people.unnamedCount', {'count': total}),
                style: TextStyle(
                  fontSize: m.px(13),
                  color: scheme.onSurfaceVariant,
                ),
              ),
              SizedBox(width: m.px(12)),
              Expanded(
                child: Text(
                  tr('tv.photo.people.unnamedHint'),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: m.px(12.5),
                    color: scheme.onSurfaceVariant.withValues(alpha: 0.85),
                  ),
                ),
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
                final cols = 9;
                final width =
                    (constraints.maxWidth - m.px(gap) * (cols - 1)) / cols - 1;
                return Wrap(
                  spacing: m.px(gap),
                  runSpacing: m.px(16),
                  children: [
                    for (final cluster in _items)
                      SizedBox(
                        width: width,
                        child: TvPersonCard(
                          name: tr('tv.photo.people.unnamedName'),
                          count: cluster.size,
                          faceId: cluster.coverFaceId,
                          coverPath: null,
                          width: width,
                          avatarSize: width - m.px(18),
                          focusNode: _nodeOf(cluster.id),
                          onTap: () => widget.onOpenPerson(cluster),
                        ),
                      ),
                    if (canMore)
                      SizedBox(
                        width: width,
                        child: _TvLoadMoreCard(
                          focusNode: _nodeOf('__unnamed_more__'),
                          loading: _loadingMore,
                          onTap: () => _loadMore(),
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

class _TvLoadMoreCard extends StatelessWidget {
  const _TvLoadMoreCard({
    required this.focusNode,
    required this.loading,
    required this.onTap,
  });

  final FocusNode focusNode;
  final bool loading;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    return TvFocusCard(
      focusNode: focusNode,
      radius: m.px(14),
      onTap: loading ? null : onTap,
      child: Container(
        height: m.px(150),
        decoration: BoxDecoration(
          color: Colors.white.withValues(alpha: 0.05),
          borderRadius: BorderRadius.circular(m.px(14)),
          border: Border.all(color: Colors.white.withValues(alpha: 0.10)),
        ),
        child: Center(
          child: loading
              ? const CircularProgressIndicator(strokeWidth: 2.4)
              : Column(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Icon(
                      Icons.expand_more_rounded,
                      size: m.px(34),
                      color: scheme.primary,
                    ),
                    SizedBox(height: m.px(6)),
                    Text(
                      tr('tv.photo.people.loadMore'),
                      style: TextStyle(
                        fontSize: m.px(14),
                        fontWeight: FontWeight.w700,
                        color: scheme.onSurface,
                      ),
                    ),
                  ],
                ),
        ),
      ),
    );
  }
}

/// 人物详情（设计稿 §5.5）：大头像 + 名字 + 张数 + 按天网格。
///
/// feed = `photoFaces(id, limit: 120, cursor)`；`PhotoFaceItem` 是「人脸行」，
/// 同一张照片多张脸会重复 → 映射成 PhotoItem（id = photoId）后由 TvPhotoFeed
/// 统一按 id 去重。
class TvPersonDetailPage extends StatefulWidget {
  const TvPersonDetailPage({
    super.key,
    required this.personId,
    required this.name,
    required this.initialCount,
    this.faceId,
    this.coverPath,
    required this.onOpenViewer,
  });

  final String personId;
  final String name;
  final int initialCount;
  final String? faceId;
  final String? coverPath;
  final void Function(TvViewerSource source, int index) onOpenViewer;

  @override
  State<TvPersonDetailPage> createState() => _TvPersonDetailPageState();
}

class _TvPersonDetailPageState extends State<TvPersonDetailPage> {
  late final TvPhotoFeed _feed;
  final Map<String, FocusNode> _nodes = <String, FocusNode>{};
  final ScrollController _scroll = ScrollController();

  bool _loading = true;
  bool _failed = false;
  bool _moreFailed = false;
  bool _autoFocused = false;
  int? _total;

  ApiClient get _client => ApiSession.instance.client;

  @override
  void initState() {
    super.initState();
    _feed = TvPhotoFeed(
      title: widget.name,
      loader: (cursor) async {
        final res = await _client.photoFaces(
          id: widget.personId,
          limit: 120,
          cursor: cursor == null ? null : int.tryParse(cursor),
        );
        if (_total == null && res.total != null) _total = res.total;
        return TvPhotoFeedPage(
          items: [for (final face in res.items) _faceToPhoto(face)],
          nextCursor: res.nextCursor,
        );
      },
    );
    _loadMore(first: true);
  }

  @override
  void dispose() {
    _scroll.dispose();
    for (final node in _nodes.values) {
      node.dispose();
    }
    super.dispose();
  }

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

  Future<void> _loadMore({bool first = false}) async {
    if (_feed.loading || !_feed.hasMore) return;
    if (!first && mounted) setState(() => _moreFailed = false);
    try {
      await _feed.loadMore();
      if (!mounted) return;
      setState(() {
        _loading = false;
        _failed = false;
        _moreFailed = false;
      });
      if (first && !_autoFocused && _feed.items.isNotEmpty) {
        _autoFocused = true;
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (!mounted) return;
          final id = _feed.items.first.id;
          final node = _nodes.putIfAbsent(
            id,
            () => FocusNode(debugLabel: 'tv-photo-person-photo-$id'),
          );
          if (node.context != null) node.requestFocus();
        });
      }
    } catch (_) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        if (_feed.items.isEmpty) {
          _failed = true;
        } else {
          _moreFailed = true;
        }
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final m = TvMetricsScope.of(context);
    final scheme = Theme.of(context).colorScheme;
    final count = _total ?? widget.initialCount;
    final title = widget.name;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        SizedBox(
          height: m.px(96),
          child: Row(
            children: [
              TvPersonAvatar(
                name: title,
                faceId: widget.faceId,
                coverPath: widget.coverPath,
                size: m.px(84),
              ),
              SizedBox(width: m.px(18)),
              Expanded(
                child: Column(
                  mainAxisAlignment: MainAxisAlignment.center,
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: m.px(30),
                        fontWeight: FontWeight.w800,
                        color: scheme.onSurface,
                        height: 1.1,
                      ),
                    ),
                    SizedBox(height: m.px(6)),
                    Text(
                      tr('tv.photo.people.photosCount', {'count': count}),
                      style: TextStyle(
                        fontSize: m.px(14),
                        color: scheme.onSurfaceVariant,
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
        SizedBox(height: m.px(8)),
        Expanded(child: _buildBody(context, m)),
      ],
    );
  }

  Widget _buildBody(BuildContext context, TvMetrics m) {
    if (_loading) return const Center(child: CircularProgressIndicator());
    if (_failed && _feed.items.isEmpty) {
      return NasErrorState(
        message: tr('common.error'),
        onRetry: () => _loadMore(first: true),
      );
    }
    if (_feed.items.isEmpty) {
      return NasEmptyState(
        title: tr('tv.photo.common.empty'),
        message: tr('tv.photo.people.emptyHint'),
        icon: Icons.photo_outlined,
      );
    }
    return TvPhotoGrid(
      items: _feed.items,
      columns: 6,
      controller: _scroll,
      focusNodes: _nodes,
      focusNodePrefix: 'tv-photo-person',
      onOpen: (item, index) {
        widget.onOpenViewer(
          TvViewerSource(
            items: _feed.items,
            loadMore: _feed.loadMore,
            title: widget.name,
          ),
          index,
        );
      },
      onLoadMore: _loadMore,
      endThreshold: 20,
      loadingMore: _feed.loading,
      hasMore: _feed.hasMore,
      loadMoreFailed: _moreFailed,
      onRetryLoadMore: () {
        setState(() => _moreFailed = false);
        _loadMore();
      },
    );
  }
}