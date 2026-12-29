import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../tv_focus.dart';
import 'tv_photo_feed.dart';
import 'tv_photo_widgets.dart';

typedef TvPhotoGridOpenCallback = void Function(PhotoItem item, int index);
typedef TvPhotoGridFocusCallback = void Function(PhotoItem item, int index);
typedef TvPhotoGridHeaderBuilder =
    String Function(BuildContext context, TvPhotoDayGroup group);

/// 按天分组的虚拟化照片网格（时间轴 / 人物详情 / 旅程详情共用）。
///
/// 为什么不用 `GridView.builder`：TV 外壳的 `_moveContentRow` 只扫已挂到焦点树
/// 的 `traversalDescendants`，GridView 默认只建视口附近 → 下一行不存在，焦点会
/// 卡住。这里用 `ListView.builder + itemExtentBuilder`，行高固定 + `cacheExtent`
/// 2 屏，保证上下各多建 4~5 行。
class TvPhotoGrid extends StatefulWidget {
  const TvPhotoGrid({
    super.key,
    required this.items,
    this.columns = 6,
    this.controller,
    this.focusNodes,
    this.focusNodePrefix = 'tv-photo',
    this.onOpen,
    this.onFocused,
    this.onLoadMore,
    this.endThreshold = 24,
    this.loadingMore = false,
    this.hasMore = true,
    this.loadMoreFailed = false,
    this.onRetryLoadMore,
    this.retryFocusNode,
    this.endLabel,
    this.topLoading = false,
    this.topLoadingLabel,
    this.onReachTop,
    this.topThreshold = 12,
    this.headerBuilder,
    this.tileHeightBuilder,
    this.thumbnailSize = 320,
    this.rowGap = 12,
    this.dayGap = 16,
    this.headerHeight = 26,
    this.padding,
  });

  final List<PhotoItem> items;
  final int columns;

  /// 外部传入的滚动控制器（时间轴页要用它做 prepend 偏移补偿）。
  final ScrollController? controller;

  /// 外部传入的焦点节点池（按 `item.id`）；时间轴页需要跨重建保住焦点。
  final Map<String, FocusNode>? focusNodes;
  final String focusNodePrefix;

  final TvPhotoGridOpenCallback? onOpen;
  final TvPhotoGridFocusCallback? onFocused;

  /// 焦点接近尾部（距尾 ≤ endThreshold）或滚动接近底部时触发。
  final VoidCallback? onLoadMore;
  final int endThreshold;

  final bool loadingMore;
  final bool hasMore;
  final bool loadMoreFailed;
  final VoidCallback? onRetryLoadMore;

  /// 底部「加载失败，按 OK 重试」行的焦点节点（时间轴页自管方向键时用）。
  final FocusNode? retryFocusNode;
  final String? endLabel;

  /// 顶部「正在加载更新的照片…」行（时间轴向上续翻用）。
  final bool topLoading;
  final String? topLoadingLabel;

  /// 滚动接近顶部（offset ≤ 2 行高）或焦点在开头时触发。
  final VoidCallback? onReachTop;
  final int topThreshold;

  final TvPhotoGridHeaderBuilder? headerBuilder;

  /// 自定义瓦片高度（旅程详情右栏要更高/更扁时用）；默认 4:3。
  final double Function(double tileWidth)? tileHeightBuilder;

  final int thumbnailSize;
  final double rowGap;
  final double dayGap;
  final double headerHeight;
  final EdgeInsets? padding;

  @override
  State<TvPhotoGrid> createState() => TvPhotoGridState();
}

class _GridRowSpec {
  _GridRowSpec({
    required this.group,
    required this.items,
    required this.startIndex,
    required this.isFirstRow,
  });

  /// 非空表示这一行需要显示日期头（该组第一行）。
  final TvPhotoDayGroup? group;
  final List<PhotoItem> items;
  final int startIndex;
  final bool isFirstRow;
}

class TvPhotoGridState extends State<TvPhotoGrid> {
  ScrollController? _ownedController;
  final Map<String, FocusNode> _ownedNodes = <String, FocusNode>{};
  final FocusNode _retryNode = FocusNode(debugLabel: 'tv-photo-load-retry');
  TvMetrics _metrics = const TvMetrics(1);

  ScrollController get _controller =>
      widget.controller ?? (_ownedController ??= ScrollController());

  FocusNode _nodeFor(PhotoItem item) {
    final external = widget.focusNodes;
    if (external != null) {
      return external.putIfAbsent(
        item.id,
        () => FocusNode(debugLabel: '${widget.focusNodePrefix}-${item.id}'),
      );
    }
    return _ownedNodes.putIfAbsent(
      item.id,
      () => FocusNode(debugLabel: '${widget.focusNodePrefix}-${item.id}'),
    );
  }

  @override
  void initState() {
    super.initState();
    _attachController();
  }

  @override
  void didUpdateWidget(covariant TvPhotoGrid oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.controller != widget.controller) {
      _detachController(oldWidget.controller ?? _ownedController);
      _attachController();
    }
  }

  void _attachController() {
    final c = _controller;
    c.addListener(_onScroll);
  }

  void _detachController(ScrollController? c) {
    c?.removeListener(_onScroll);
  }

  @override
  void dispose() {
    _detachController(widget.controller ?? _ownedController);
    _ownedController?.dispose();
    for (final node in _ownedNodes.values) {
      node.dispose();
    }
    _retryNode.dispose();
    super.dispose();
  }

  bool _checkingEnd = false;

  void _onScroll() {
    if (_checkingEnd || !mounted) return;
    final c = widget.controller ?? _ownedController;
    if (c == null || !c.hasClients) return;
    final pos = c.position;
    if (!pos.hasContentDimensions || !pos.hasViewportDimension) return;
    final m = _metrics;
    _checkingEnd = true;
    try {
      if (widget.hasMore &&
          pos.maxScrollExtent > 0 &&
          pos.pixels >= pos.maxScrollExtent - m.px(420)) {
        widget.onLoadMore?.call();
      }
      if (widget.onReachTop != null && pos.pixels <= m.px(64)) {
        widget.onReachTop?.call();
      }
    } finally {
      _checkingEnd = false;
    }
  }

  void _handleFocused(PhotoItem item, int index) {
    widget.onFocused?.call(item, index);
    if (index >= widget.items.length - widget.endThreshold) {
      widget.onLoadMore?.call();
    }
    if (widget.onReachTop != null && index < widget.topThreshold) {
      widget.onReachTop?.call();
    }
  }

  @override
  Widget build(BuildContext context) {
    _metrics = TvMetricsScope.of(context);
    if (widget.items.isEmpty) {
      if (widget.loadingMore || widget.topLoading) {
        return Center(
          child: SizedBox(
            width: TvMetricsScope.of(context).px(26),
            height: TvMetricsScope.of(context).px(26),
            child: const CircularProgressIndicator(strokeWidth: 2.6),
          ),
        );
      }
      return const SizedBox.shrink();
    }

    final m = TvMetricsScope.of(context);
    final basePadding =
        widget.padding ?? EdgeInsets.only(top: m.px(4), bottom: m.px(24));

    return LayoutBuilder(
      builder: (context, constraints) {
        final padH = m.px(6);
        final gap = m.px(12);
        final cols = widget.columns.clamp(1, 10);
        final innerW = (constraints.maxWidth - padH * 2).clamp(1.0, double.infinity);
        final tileW = (innerW - gap * (cols - 1)) / cols - 0.5;
        final tileH = widget.tileHeightBuilder?.call(tileW) ?? tileW * 3 / 4;
        final rowGap = m.px(widget.rowGap);
        final headerH = m.px(widget.headerHeight) + m.px(8);
        final dayGap = m.px(widget.dayGap);
        final topRowH = m.px(40);
        final footerH = m.px(52);

        // 摊平行列表。
        final rows = <_GridRowSpec>[];
        final groups = tvGroupPhotosByDay(widget.items);
        var flatIndex = 0;
        var firstRowOfAll = true;
        for (final group in groups) {
          for (var start = 0; start < group.items.length; start += cols) {
            final end = (start + cols).clamp(0, group.items.length);
            rows.add(
              _GridRowSpec(
                group: start == 0 ? group : null,
                items: group.items.sublist(start, end),
                startIndex: flatIndex,
                isFirstRow: firstRowOfAll,
              ),
            );
            flatIndex += end - start;
            firstRowOfAll = false;
          }
        }

        final hasTopRow = widget.topLoading;
        final hasFooterRow =
            widget.loadingMore ||
            widget.loadMoreFailed ||
            (!widget.hasMore &&
                widget.endLabel != null &&
                widget.items.isNotEmpty);
        final topCount = hasTopRow ? 1 : 0;
        final baseCount = rows.length;
        final total = topCount + baseCount + (hasFooterRow ? 1 : 0);
        final heights = List<double>.filled(total, 0);
        for (var i = 0; i < total; i += 1) {
          if (hasTopRow && i == 0) {
            heights[i] = topRowH;
          } else if (i < topCount + baseCount) {
            final row = rows[i - topCount];
            var h = tileH + rowGap;
            if (row.group != null) {
              h += headerH + (row.isFirstRow ? 0 : dayGap);
            }
            heights[i] = h;
          } else {
            heights[i] = footerH;
          }
        }

        return ListView.builder(
          controller: _controller,
          padding: basePadding,
          itemExtentBuilder: (index, _) => heights[index],
          scrollCacheExtent: const ScrollCacheExtent.viewport(2),
          itemCount: total,
          itemBuilder: (context, i) {
            if (hasTopRow && i == 0) {
              return Center(
                child: Text(
                  widget.topLoadingLabel ?? tr('tv.photo.timeline.loadingNewer'),
                  style: TextStyle(
                    fontSize: m.px(13),
                    color: Theme.of(context).colorScheme.onSurfaceVariant,
                  ),
                ),
              );
            }
            final rowIndex = i - topCount;
            if (rowIndex < baseCount) {
              return _buildRow(
                context,
                m,
                rows[rowIndex],
                tileW,
                tileH,
                gap,
                padH,
                rowGap,
                headerH,
                dayGap,
              );
            }
            return _buildFooter(context, m);
          },
        );
      },
    );
  }

  Widget _buildRow(
    BuildContext context,
    TvMetrics m,
    _GridRowSpec row,
    double tileW,
    double tileH,
    double gap,
    double padH,
    double rowGap,
    double headerH,
    double dayGap,
  ) {
    final scheme = Theme.of(context).colorScheme;
    final group = row.group;
    final headerLabel = group == null
        ? ''
        : (widget.headerBuilder?.call(context, group) ??
              tvDayHeaderLabel(group.date, group.items.length));
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (group != null)
          Padding(
            padding: EdgeInsets.only(top: row.isFirstRow ? 0 : dayGap),
            child: SizedBox(
              height: headerH,
              child: Padding(
                padding: EdgeInsets.symmetric(horizontal: m.px(6)),
                child: Align(
                  alignment: Alignment.centerLeft,
                  child: Text(
                    headerLabel,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: m.px(14),
                      fontWeight: FontWeight.w600,
                      color: scheme.onSurfaceVariant,
                    ),
                  ),
                ),
              ),
            ),
          ),
        SizedBox(
          height: tileH,
          child: Padding(
            padding: EdgeInsets.symmetric(horizontal: padH),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                for (var j = 0; j < row.items.length; j += 1) ...[
                  if (j > 0) SizedBox(width: gap),
                  _buildTile(context, m, row.items[j], row.startIndex + j, tileW, tileH),
                ],
              ],
            ),
          ),
        ),
        SizedBox(height: rowGap),
      ],
    );
  }

  Widget _buildTile(
    BuildContext context,
    TvMetrics m,
    PhotoItem item,
    int index,
    double tileW,
    double tileH,
  ) {
    final node = _nodeFor(item);
    return SizedBox(
      width: tileW,
      height: tileH,
      child: TvFocusCard(
        key: ValueKey<String>('tv-photo-tile-${item.id}'),
        focusNode: node,
        radius: m.px(14),
        onTap: widget.onOpen == null
            ? null
            : () => widget.onOpen!(item, index),
        onFocused: () => _handleFocused(item, index),
        child: TvPhotoTileView(
          item: item,
          width: tileW,
          height: tileH,
          thumbSize: widget.thumbnailSize,
        ),
      ),
    );
  }

  Widget _buildFooter(BuildContext context, TvMetrics m) {
    final scheme = Theme.of(context).colorScheme;
    if (widget.loadMoreFailed) {
      return Center(
        child: TvPhotoRetryRow(
          focusNode: widget.retryFocusNode ?? _retryNode,
          label: tr('tv.photo.timeline.loadFailed'),
          onRetry: () => widget.onRetryLoadMore?.call(),
        ),
      );
    }
    final text = widget.loadingMore
        ? tr('tv.photo.timeline.loadingOlder')
        : (widget.endLabel ?? '');
    return Center(
      child: Text(
        text,
        style: TextStyle(fontSize: m.px(13), color: scheme.onSurfaceVariant),
      ),
    );
  }
}