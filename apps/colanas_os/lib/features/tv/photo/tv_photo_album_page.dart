import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../../core/session.dart';
import '../tv_focus.dart';
import 'tv_photo_feed.dart';
import 'tv_photo_grid.dart';
import 'tv_photo_viewer_page.dart';

/// 相册详情（P2）：只读浏览某个手工 / 条件相册里的照片。
///
/// 首页「相册」排只在账号有相册时出现；进入后按天 6 列网格 + 分页续翻，
/// OK 打开全屏查看器，返回由分区状态栈退回相册排原卡。
class TvAlbumPage extends StatefulWidget {
  const TvAlbumPage({
    super.key,
    required this.album,
    required this.onOpenViewer,
  });

  final PhotoAlbum album;
  final void Function(TvViewerSource source, int index) onOpenViewer;

  @override
  State<TvAlbumPage> createState() => _TvAlbumPageState();
}

class _TvAlbumPageState extends State<TvAlbumPage> {
  static const int _columns = 6;

  late final TvPhotoFeed _feed;
  final Map<String, FocusNode> _nodes = <String, FocusNode>{};
  final ScrollController _scroll = ScrollController();
  bool _loading = true;
  bool _failed = false;
  bool _moreFailed = false;
  bool _autoFocused = false;

  ApiClient get _client => ApiSession.instance.client;

  @override
  void initState() {
    super.initState();
    _feed = TvPhotoFeed(
      title: widget.album.name,
      loader: (cursor) async {
        final res = await _client.photoAlbumItems(
          albumId: widget.album.id,
          cursor: cursor,
          limit: 120,
        );
        return TvPhotoFeedPage(items: res.items, nextCursor: res.nextCursor);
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
            () => FocusNode(debugLabel: 'tv-photo-album-$id'),
          );
          if (node.context?.mounted ?? false) node.requestFocus();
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
    final album = widget.album;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        SizedBox(
          height: m.px(92),
          child: Row(
            children: [
              Container(
                width: m.px(80),
                height: m.px(80),
                decoration: BoxDecoration(
                  borderRadius: BorderRadius.circular(m.px(16)),
                  color: scheme.primary.withValues(alpha: 0.18),
                ),
                child: Icon(
                  Icons.photo_album_outlined,
                  size: m.px(38),
                  color: scheme.primary,
                ),
              ),
              SizedBox(width: m.px(18)),
              Expanded(
                child: Column(
                  mainAxisAlignment: MainAxisAlignment.center,
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      album.name,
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
                      tr('tv.photo.people.photosCount', {'count': album.items}),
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
        title: widget.album.name,
        message: tr('tv.photo.home.emptyHint'),
        icon: Icons.photo_album_outlined,
      );
    }
    final endLabel = _feed.hasMore
        ? null
        : (_moreFailed ? null : tr('tv.photo.timeline.earliest'));
    return TvPhotoGrid(
      items: _feed.items,
      columns: _columns,
      controller: _scroll,
      focusNodes: _nodes,
      focusNodePrefix: 'tv-photo-album',
      onOpen: (item, index) {
        widget.onOpenViewer(
          TvViewerSource(
            items: _feed.items,
            loadMore: _feed.loadMore,
            title: widget.album.name,
          ),
          index,
        );
      },
      onLoadMore: _loadMore,
      loadingMore: _feed.loading,
      hasMore: _feed.hasMore,
      loadMoreFailed: _moreFailed,
      onRetryLoadMore: () {
        setState(() => _moreFailed = false);
        _loadMore();
      },
      endLabel: endLabel,
    );
  }
}