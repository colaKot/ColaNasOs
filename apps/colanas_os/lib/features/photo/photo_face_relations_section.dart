import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';
import 'package:nas_core/api/face_paging.dart';
import 'package:nas_core/api/models.dart';
import 'package:nas_media/nas_media.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';
import 'photo_face_relation_graph.dart';
import 'photo_locate.dart';
import 'photo_viewer_page.dart';

/// 人物关系工作区（同框共现）。
///
/// 现在与人物墙并列放在「人物」页右侧（窄屏为独立分段页签），不再埋在人脸墙下方。
/// 图与列表共用同一份完整数据：分页拉完服务端全部同框边，不截断节点，也不折叠列表。
class PhotoFaceRelationsSection extends StatefulWidget {
  const PhotoFaceRelationsSection({
    super.key,
    this.clusters = const {},
    this.standalone = false,
    this.onPeopleCount,
  });

  /// 人脸墙那份簇列表（id → 簇）：拿名字和头像，并用于「人物墙」范围筛选。
  final Map<String, PhotoFaceClusterItem> clusters;

  /// 旧独立页兜底时自己撑满页面高度。
  final bool standalone;

  /// 数据加载完把总人数回报给外层（窄屏页签显示计数用）。
  final ValueChanged<int>? onPeopleCount;

  @override
  State<PhotoFaceRelationsSection> createState() =>
      _PhotoFaceRelationsSectionState();
}

enum _RelationScope { all, wall }

class _PhotoFaceRelationsSectionState extends State<PhotoFaceRelationsSection> {
  static const int _pageSize = 1000;

  bool _loading = true;
  bool _loadingMore = false;
  String? _error;
  List<PhotoRelationNode> _nodes = const [];
  List<PhotoRelationEdge> _edges = const [];
  int _serverTotal = 0;
  int _loadedCount = 0;

  _RelationScope _scope = _RelationScope.all;
  String? _selectedId;
  bool _onlySelected = false;
  final TextEditingController _searchCtrl = TextEditingController();
  String _query = '';

  PhotoRelationLayout _layout = const PhotoRelationLayout(
    positions: {},
    degree: {},
  );
  String _layoutKey = '';

  @override
  void initState() {
    super.initState();
    _searchCtrl.addListener(_onSearchChanged);
    _load();
  }

  @override
  void didUpdateWidget(covariant PhotoFaceRelationsSection oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (!identical(oldWidget.clusters, widget.clusters)) {
      // 人名 / 头像可能刚被重命名或合并，计数与布局不用重算，但需要重绘文案。
      if (mounted) setState(() {});
    }
  }

  @override
  void dispose() {
    _searchCtrl.removeListener(_onSearchChanged);
    _searchCtrl.dispose();
    super.dispose();
  }

  void _onSearchChanged() {
    final next = _searchCtrl.text.trim();
    if (next == _query) return;
    setState(() => _query = next);
  }

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _loadingMore = false;
      _error = null;
      _nodes = const [];
      _edges = const [];
      _serverTotal = 0;
      _loadedCount = 0;
    });
    try {
      final byId = <String, PhotoRelationNode>{};
      final edges = <String, PhotoRelationEdge>{};
      var offset = 0;
      var total = 0;
      for (var pageNo = 0; pageNo < 30; pageNo += 1) {
        final res = await ApiSession.instance.client.photoFaceRelations(
          limit: '$_pageSize',
          offset: '$offset',
        );
        final rawNodes = ((res['nodes'] as List?) ?? const []).whereType<Map>();
        final rawEdges = ((res['edges'] as List?) ?? const []).whereType<Map>();
        var added = 0;
        for (final raw in rawNodes) {
          final id = '${raw['id']}';
          final cluster = widget.clusters[id];
          final rawName = '${raw['name'] ?? ''}'.trim();
          final clusterName = (cluster?.name ?? '').trim();
          final faceId =
              (raw['coverFaceId'] as String?) ?? cluster?.coverFaceId;
          byId[id] = PhotoRelationNode(
            id: id,
            name: clusterName.isNotEmpty ? clusterName : rawName,
            size: (raw['size'] as num?)?.toInt() ?? cluster?.size ?? 0,
            faceId: faceId,
          );
        }
        for (final raw in rawEdges) {
          final a = '${raw['a']}';
          final b = '${raw['b']}';
          if (!byId.containsKey(a) || !byId.containsKey(b)) continue;
          final edge = PhotoRelationEdge(
            a: a,
            b: b,
            photos: (raw['photos'] as num?)?.toInt() ?? 0,
          );
          if (!edges.containsKey(edge.key)) added += 1;
          edges[edge.key] = edge;
        }
        final pageEdges = rawEdges.length;
        final reportedTotal = (res['total'] as num?)?.toInt();
        if (reportedTotal != null) {
          total = reportedTotal;
        } else if (total < edges.length) {
          total = edges.length;
        }
        offset += pageEdges;
        final allLoaded = reportedTotal != null
            ? offset >= reportedTotal
            : pageEdges < _pageSize;
        if (mounted) {
          setState(() {
            _nodes = byId.values.toList(growable: false);
            _edges = edges.values.toList(growable: false)
              ..sort((x, y) {
                final c = y.photos.compareTo(x.photos);
                if (c != 0) return c;
                final ca = x.a.compareTo(y.a);
                return ca != 0 ? ca : x.b.compareTo(y.b);
              });
            _serverTotal = total;
            _loadedCount = offset;
            _loadingMore = !allLoaded;
            _rebuildLayout();
          });
        }
        if (allLoaded || pageEdges == 0 || added == 0) break;
      }
      if (!mounted) return;
      setState(() {
        _loading = false;
        _loadingMore = false;
        if (_selectedId != null && !_nodes.any((n) => n.id == _selectedId)) {
          _selectedId = null;
          _onlySelected = false;
        }
      });
      if (_nodes.isNotEmpty) widget.onPeopleCount?.call(_nodes.length);
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = '$e';
        _loading = false;
        _loadingMore = false;
      });
    }
  }

  List<PhotoRelationNode> get _scopedNodes {
    if (_scope == _RelationScope.all) return _nodes;
    final wall = widget.clusters;
    return _nodes.where((n) => wall.containsKey(n.id)).toList(growable: false);
  }

  List<PhotoRelationEdge> get _scopedEdges {
    if (_scope == _RelationScope.all) return _edges;
    final wall = widget.clusters;
    return _edges
        .where((e) => wall.containsKey(e.a) && wall.containsKey(e.b))
        .toList(growable: false);
  }

  void _rebuildLayout() {
    final nodes = _scopedNodes;
    final edges = _scopedEdges;
    var sig = 0;
    for (final n in nodes) {
      sig = Object.hash(sig, n.id);
    }
    for (final e in edges) {
      sig = Object.hash(sig, e.key, e.photos);
    }
    final key = '${_scope.name}:${nodes.length}:${edges.length}:$sig';
    if (key == _layoutKey) return;
    _layoutKey = key;
    _layout = PhotoRelationLayout.compute(nodes: nodes, edges: edges);
  }

  void _setScope(_RelationScope scope) {
    if (scope == _scope) return;
    setState(() {
      _scope = scope;
      _selectedId = null;
      _onlySelected = false;
      _layoutKey = '';
      _rebuildLayout();
    });
  }

  String _label(PhotoRelationNode? n) {
    if (n == null) return tr('photo.relations.unnamed');
    final cluster = widget.clusters[n.id];
    final clusterName = (cluster?.name ?? '').trim();
    if (clusterName.isNotEmpty) return clusterName;
    if (n.name.trim().isNotEmpty) return n.name.trim();
    return tr('photo.relations.unnamed');
  }

  PhotoRelationNode? _nodeById(String id) {
    for (final n in _nodes) {
      if (n.id == id) return n;
    }
    return null;
  }

  PhotoRelationNode? get _selectedNode =>
      _selectedId == null ? null : _nodeById(_selectedId!);

  List<PhotoRelationEdge> get _visibleEdges {
    var rows = _scopedEdges;
    if (_onlySelected && _selectedId != null) {
      rows = rows
          .where((e) => e.a == _selectedId || e.b == _selectedId)
          .toList(growable: false);
    }
    final q = _query.trim().toLowerCase();
    if (q.isEmpty) return rows;
    return rows
        .where((e) {
          final a = _label(_nodeById(e.a)).toLowerCase();
          final b = _label(_nodeById(e.b)).toLowerCase();
          return a.contains(q) || b.contains(q);
        })
        .toList(growable: false);
  }

  void _selectNode(PhotoRelationNode? n) {
    if (n == null || n.id == _selectedId) {
      setState(() {
        _selectedId = null;
        _onlySelected = false;
      });
      return;
    }
    setState(() {
      _selectedId = n.id;
      _onlySelected = false;
    });
  }

  /// 同框照片：先给一面缩略图墙，点开大图后能缩放、左右翻（PhotoViewerPage）。
  Future<void> _openPairPhotos(PhotoRelationNode a, PhotoRelationNode b) async {
    await showDialog<void>(
      context: context,
      builder: (ctx) =>
          _PairPhotosDialog(a: a, b: b, labelA: _label(a), labelB: _label(b)),
    );
  }

  Future<void> _openPerson(PhotoRelationNode node) async {
    try {
      final faces = await ApiSession.instance.client.photoFacesAll(node.id);
      if (!mounted) return;
      final media = MediaUrls(ApiSession.instance.baseUrl);
      final token = ApiSession.instance.token;
      final headers = token == null
          ? const <String, String>{}
          : {'Authorization': 'Bearer $token'};
      final title = _label(node);
      await showDialog<void>(
        context: context,
        builder: (ctx) {
          final screen = MediaQuery.sizeOf(ctx);
          return Dialog(
            insetPadding: const EdgeInsets.symmetric(
              horizontal: 100,
              vertical: 48,
            ),
            child: SizedBox(
              width: math.max(360.0, screen.width - 200),
              height: math.max(320.0, screen.height - 140),
              child: Padding(
                padding: const EdgeInsets.all(NasTokens.spaceMd),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Row(
                      children: [
                        Expanded(
                          child: Text(
                            title,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: const TextStyle(
                              fontSize: 15,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                        ),
                        IconButton(
                          tooltip: tr('common.close'),
                          icon: const Icon(Icons.close),
                          onPressed: () => Navigator.pop(ctx),
                        ),
                      ],
                    ),
                    const SizedBox(height: NasTokens.spaceSm),
                    Expanded(
                      child: faces.isEmpty
                          ? Center(child: Text(tr('photo.relations.noPhotos')))
                          : GridView.builder(
                              gridDelegate:
                                  const SliverGridDelegateWithMaxCrossAxisExtent(
                                    maxCrossAxisExtent: 160,
                                    mainAxisSpacing: NasTokens.spaceXs,
                                    crossAxisSpacing: NasTokens.spaceXs,
                                  ),
                              itemCount: faces.length,
                              itemBuilder: (c, i) {
                                final p = faces[i];
                                void open() => openPhotoViewer(
                                  ctx,
                                  photos: [
                                    for (final q in faces)
                                      ViewerPhoto(
                                        id: q.photoId,
                                        path: q.path,
                                        takenAt: q.takenAt,
                                      ),
                                  ],
                                  initialIndex: i,
                                  title: title,
                                );
                                return NasContextMenuRegion(
                                  longPressSheet: true,
                                  entries: [
                                    NasMenuEntry(
                                      label: tr('photo.longPress.open'),
                                      icon: Icons.open_in_full,
                                      onSelected: open,
                                    ),
                                    photoLocateMenuEntryFor(
                                      ctx,
                                      id: p.photoId,
                                      takenAt: p.takenAt,
                                    ),
                                  ],
                                  child: InkWell(
                                    borderRadius: BorderRadius.circular(
                                      NasTokens.radiusSm,
                                    ),
                                    onTap: open,
                                    child: ClipRRect(
                                      borderRadius: BorderRadius.circular(
                                        NasTokens.radiusSm,
                                      ),
                                      child: NasCoverImage(
                                        url: media.thumbnail(p.path, size: 320),
                                        headers: headers,
                                        cacheWidth: 280,
                                        icon: Icons.photo_outlined,
                                      ),
                                    ),
                                  ),
                                );
                              },
                            ),
                    ),
                  ],
                ),
              ),
            ),
          );
        },
      );
    } catch (e) {
      if (!mounted) return;
      NasSnack.show(context, '$e');
    }
  }

  Future<void> _openFullscreen() async {
    final nodes = _scopedNodes;
    final edges = _scopedEdges;
    if (nodes.isEmpty || edges.isEmpty) return;
    await showDialog<void>(
      context: context,
      builder: (ctx) => _RelationFullscreenDialog(
        nodes: nodes,
        edges: edges,
        layout: _layout,
        selectedId: _selectedId,
        labelOf: _label,
        edgeLabelOf: (e) {
          final a = _nodeById(e.a);
          final b = _nodeById(e.b);
          return '${_label(a)} ↔ ${_label(b)} · ${tr('photo.relations.photos', {'count': '${e.photos}'})}';
        },
        onEdgeTap: (e) {
          final a = _nodeById(e.a);
          final b = _nodeById(e.b);
          if (a != null && b != null) _openPairPhotos(a, b);
        },
        onOpenPerson: _openPerson,
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return LayoutBuilder(
      builder: (context, constraints) {
        final width = constraints.maxWidth;
        final height = constraints.maxHeight.isFinite
            ? constraints.maxHeight
            : 720.0;
        final compact = width < 620;
        final graphHeight = compact
            ? (height * 0.36).clamp(210.0, 320.0)
            : (height * 0.44).clamp(250.0, 410.0);
        final scopedNodes = _scopedNodes;
        final scopedEdges = _scopedEdges;
        final visibleEdges = _visibleEdges;
        final selectedNode = _selectedNode;

        final content = Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            _header(context, scopedNodes.length, scopedEdges.length),
            const SizedBox(height: 6),
            _tools(context, compact),
            if (selectedNode != null) ...[
              const SizedBox(height: 4),
              _selectedStrip(context, selectedNode, scopedEdges),
            ],
            const SizedBox(height: 6),
            if (_loading)
              Expanded(
                child: Center(
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      const SizedBox(
                        width: 22,
                        height: 22,
                        child: CircularProgressIndicator(strokeWidth: 2),
                      ),
                      const SizedBox(height: 8),
                      Text(
                        tr('photo.relations.loading'),
                        style: TextStyle(
                          fontSize: NasTokens.fontCaption,
                          color: context.nasTextSecondary,
                        ),
                      ),
                    ],
                  ),
                ),
              )
            else if (_error != null)
              Expanded(
                child: Center(
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Text(
                        _error!,
                        textAlign: TextAlign.center,
                        style: TextStyle(
                          fontSize: NasTokens.fontCaption,
                          color: context.nasDanger,
                        ),
                      ),
                      const SizedBox(height: 8),
                      OutlinedButton(
                        onPressed: _load,
                        child: Text(tr('common.retry')),
                      ),
                    ],
                  ),
                ),
              )
            else if (scopedEdges.isEmpty)
              Expanded(
                child: Center(
                  child: Padding(
                    padding: const EdgeInsets.all(NasTokens.spaceLg),
                    child: Text(
                      _scope == _RelationScope.wall && _edges.isNotEmpty
                          ? tr('photo.relations.emptyWall')
                          : tr('photo.relations.emptyHint'),
                      textAlign: TextAlign.center,
                      style: TextStyle(
                        fontSize: NasTokens.fontCaption,
                        color: context.nasTextSecondary,
                      ),
                    ),
                  ),
                ),
              )
            else ...[
              SizedBox(
                height: graphHeight,
                child: _graphPane(context, scopedNodes, scopedEdges),
              ),
              const SizedBox(height: 6),
              Expanded(child: _listPane(context, visibleEdges)),
            ],
          ],
        );

        if (widget.standalone) {
          return Padding(
            padding: const EdgeInsets.all(NasTokens.spaceMd),
            child: content,
          );
        }
        return Padding(
          padding: const EdgeInsets.fromLTRB(
            NasTokens.spaceMd,
            NasTokens.spaceSm,
            NasTokens.spaceMd,
            NasTokens.spaceSm,
          ),
          child: content,
        );
      },
    );
  }

  Widget _header(BuildContext context, int nodeCount, int edgeCount) {
    final scheme = Theme.of(context).colorScheme;
    return Row(
      children: [
        Icon(Icons.hub_outlined, size: 18, color: scheme.primary),
        const SizedBox(width: 6),
        Text(
          tr('photo.relations.title'),
          style: const TextStyle(fontSize: 16, fontWeight: FontWeight.w700),
        ),
        const SizedBox(width: 8),
        Expanded(
          child: Text(
            _loading
                ? (_serverTotal > 0
                      ? tr('photo.relations.loadingProgress', {
                          'loaded': '$_loadedCount',
                          'total': '$_serverTotal',
                        })
                      : tr('photo.relations.loading'))
                : _scope == _RelationScope.wall
                ? tr('photo.relations.hintWall', {
                    'nodes': '$nodeCount',
                    'total': '${widget.clusters.length}',
                    'edges': '$edgeCount',
                  })
                : tr('photo.relations.hint', {
                    'nodes': '$nodeCount',
                    'edges': '$edgeCount',
                  }),
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              fontSize: NasTokens.fontCaption,
              color: context.nasTextSecondary,
            ),
          ),
        ),
        if (_loadingMore)
          const Padding(
            padding: EdgeInsets.only(right: 4),
            child: SizedBox(
              width: 14,
              height: 14,
              child: CircularProgressIndicator(strokeWidth: 1.6),
            ),
          ),
        IconButton(
          tooltip: tr('common.refresh'),
          visualDensity: VisualDensity.compact,
          icon: const Icon(Icons.refresh, size: 18),
          onPressed: _loading ? null : _load,
        ),
        IconButton(
          tooltip: tr('photo.relations.fullscreen'),
          visualDensity: VisualDensity.compact,
          icon: const Icon(Icons.open_in_full, size: 17),
          onPressed: _loading || _edges.isEmpty ? null : _openFullscreen,
        ),
      ],
    );
  }

  Widget _tools(BuildContext context, bool compact) {
    final scope = _ScopeToggle(
      scope: _scope,
      allCount: _nodes.length,
      wallCount: widget.clusters.length,
      onChanged: _setScope,
    );
    final search = NasSearchField(
      controller: _searchCtrl,
      hintText: tr('photo.relations.searchHint'),
    );
    if (compact) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Align(alignment: Alignment.centerLeft, child: scope),
          const SizedBox(height: 6),
          search,
        ],
      );
    }
    return Row(
      children: [
        scope,
        const SizedBox(width: 10),
        Expanded(child: search),
      ],
    );
  }

  Widget _selectedStrip(
    BuildContext context,
    PhotoRelationNode node,
    List<PhotoRelationEdge> scopedEdges,
  ) {
    final scheme = Theme.of(context).colorScheme;
    final neighborCount = <String>{};
    for (final e in scopedEdges) {
      if (e.a == node.id) neighborCount.add(e.b);
      if (e.b == node.id) neighborCount.add(e.a);
    }
    return Container(
      padding: const EdgeInsets.fromLTRB(6, 6, 4, 6),
      decoration: BoxDecoration(
        color: scheme.primary.withValues(alpha: 0.075),
        borderRadius: BorderRadius.circular(NasTokens.radiusMd),
      ),
      child: Row(
        children: [
          _avatar(node, 30),
          const SizedBox(width: 8),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: [
                Text(
                  _label(node),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    fontSize: 13,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                Text(
                  '${tr('photo.count', {'count': '${node.size}'})} · ${tr('photo.relations.neighbors', {'count': '${neighborCount.length}'})}',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: NasTokens.fontMicro,
                    color: context.nasTextSecondary,
                  ),
                ),
              ],
            ),
          ),
          TextButton(
            onPressed: () => setState(() => _onlySelected = !_onlySelected),
            style: TextButton.styleFrom(
              visualDensity: VisualDensity.compact,
              padding: const EdgeInsets.symmetric(horizontal: 8),
            ),
            child: Text(
              tr(
                _onlySelected
                    ? 'photo.relations.showAllEdges'
                    : 'photo.relations.onlyThis',
              ),
            ),
          ),
          IconButton(
            tooltip: tr('photo.relations.openPerson'),
            visualDensity: VisualDensity.compact,
            icon: const Icon(Icons.photo_library_outlined, size: 18),
            onPressed: () => _openPerson(node),
          ),
          IconButton(
            tooltip: tr('photo.relations.clearSelection'),
            visualDensity: VisualDensity.compact,
            icon: const Icon(Icons.close, size: 17),
            onPressed: () {
              setState(() {
                _selectedId = null;
                _onlySelected = false;
              });
            },
          ),
        ],
      ),
    );
  }

  Widget _graphPane(
    BuildContext context,
    List<PhotoRelationNode> nodes,
    List<PhotoRelationEdge> edges,
  ) {
    final style = context.nasStyle;
    final scheme = Theme.of(context).colorScheme;
    return Container(
      decoration: BoxDecoration(
        color: scheme.surfaceContainerHighest.withValues(alpha: 0.34),
        borderRadius: BorderRadius.circular(NasTokens.radiusMd),
        border: Border.all(color: style.panelBorderColor),
      ),
      clipBehavior: Clip.antiAlias,
      child: Stack(
        children: [
          Positioned.fill(
            child: PhotoFaceRelationGraph(
              nodes: nodes,
              edges: edges,
              layout: _layout,
              selectedId: _selectedId,
              labelOf: _label,
              edgeLabelOf: (e) {
                final a = _nodeById(e.a);
                final b = _nodeById(e.b);
                return '${_label(a)} ↔ ${_label(b)} · ${tr('photo.relations.photos', {'count': '${e.photos}'})}';
              },
              onNodeTap: _selectNode,
              onEdgeTap: (e) {
                final a = _nodeById(e.a);
                final b = _nodeById(e.b);
                if (a != null && b != null) _openPairPhotos(a, b);
              },
              backgroundOnTap: _selectedId == null
                  ? null
                  : () {
                      setState(() {
                        _selectedId = null;
                        _onlySelected = false;
                      });
                    },
            ),
          ),
          Positioned(
            left: 10,
            top: 8,
            child: IgnorePointer(
              child: Text(
                tr('photo.relations.graphHint'),
                style: TextStyle(
                  fontSize: NasTokens.fontMicro,
                  color: context.nasTextSecondary,
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }

  Widget _listPane(BuildContext context, List<PhotoRelationEdge> edges) {
    if (edges.isEmpty) {
      return Center(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Text(
              _query.isNotEmpty
                  ? tr('photo.relations.searchEmpty', {'query': _query})
                  : tr('photo.relations.emptyFilter'),
              textAlign: TextAlign.center,
              style: TextStyle(
                fontSize: NasTokens.fontCaption,
                color: context.nasTextSecondary,
              ),
            ),
            if (_query.isNotEmpty)
              TextButton(
                onPressed: () {
                  _searchCtrl.clear();
                  setState(() => _query = '');
                },
                child: Text(tr('photo.relations.clearSearch')),
              ),
          ],
        ),
      );
    }
    final selected = _selectedNode;
    final String listLabel;
    if (_query.isNotEmpty) {
      listLabel = tr('photo.relations.searchListCount', {
        'query': _query,
        'count': '${edges.length}',
      });
    } else if (_onlySelected && selected != null) {
      listLabel = tr('photo.relations.filteredListCount', {
        'name': _label(selected),
        'count': '${edges.length}',
      });
    } else {
      listLabel = tr('photo.relations.listCount', {'count': '${edges.length}'});
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(2, 0, 2, 4),
          child: Text(
            listLabel,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              fontSize: NasTokens.fontMicro,
              fontWeight: FontWeight.w600,
              color: context.nasTextSecondary,
            ),
          ),
        ),
        Expanded(
          child: ListView.builder(
            padding: EdgeInsets.zero,
            itemExtent: 52,
            itemCount: edges.length,
            itemBuilder: (context, i) => _edgeRow(context, edges[i]),
          ),
        ),
      ],
    );
  }

  Widget _edgeRow(BuildContext context, PhotoRelationEdge e) {
    final a = _nodeById(e.a);
    final b = _nodeById(e.b);
    final scheme = Theme.of(context).colorScheme;
    final involved =
        _selectedId != null && (e.a == _selectedId || e.b == _selectedId);
    return Material(
      color: involved
          ? scheme.primary.withValues(alpha: 0.06)
          : Colors.transparent,
      child: InkWell(
        borderRadius: BorderRadius.circular(NasTokens.radiusSm),
        onTap: a == null || b == null ? null : () => _openPairPhotos(a, b),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 4),
          child: Row(
            children: [
              _avatar(a, 28),
              const SizedBox(width: 4),
              _avatar(b, 28),
              const SizedBox(width: 10),
              Expanded(
                child: Text(
                  '${_label(a)} ↔ ${_label(b)}',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: 13,
                    fontWeight: involved ? FontWeight.w600 : FontWeight.w400,
                  ),
                ),
              ),
              Text(
                tr('photo.relations.photos', {'count': '${e.photos}'}),
                style: TextStyle(
                  fontSize: NasTokens.fontCaption,
                  color: context.nasTextSecondary,
                ),
              ),
              const SizedBox(width: 4),
              IconButton(
                tooltip: tr('photo.relations.pairOpen'),
                visualDensity: VisualDensity.compact,
                icon: Icon(
                  Icons.photo_library_outlined,
                  size: 18,
                  color: involved ? scheme.primary : context.nasTextSecondary,
                ),
                onPressed: a == null || b == null
                    ? null
                    : () => _openPairPhotos(a, b),
              ),
            ],
          ),
        ),
      ),
    );
  }

  /// 无框圆头像：有 faceId 用裁剪图，没有就一个占位小人。
  Widget _avatar(PhotoRelationNode? n, double size) {
    final scheme = Theme.of(context).colorScheme;
    final cluster = n == null ? null : widget.clusters[n.id];
    final faceId = n?.faceId ?? cluster?.coverFaceId;
    return SizedBox(
      width: size,
      height: size,
      child: ClipOval(
        child: faceId == null || faceId.isEmpty
            ? ColoredBox(
                color: scheme.surfaceContainerHighest,
                child: Icon(
                  Icons.person_outline,
                  size: size * 0.62,
                  color: scheme.onSurfaceVariant,
                ),
              )
            : NasCoverImage(
                url:
                    '${ApiSession.instance.baseUrl}/api/v1/photo/face/image'
                    '?id=${Uri.encodeComponent(faceId)}&size=160',
                headers: ApiSession.instance.authHeaders,
                cacheWidth: (size * 3).round(),
                icon: Icons.person_outline,
                borderRadius: 99,
              ),
      ),
    );
  }
}

class _ScopeToggle extends StatelessWidget {
  const _ScopeToggle({
    required this.scope,
    required this.allCount,
    required this.wallCount,
    required this.onChanged,
  });

  final _RelationScope scope;
  final int allCount;
  final int wallCount;
  final ValueChanged<_RelationScope> onChanged;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final style = context.nasStyle;
    Widget pill(_RelationScope value, String label) {
      final active = value == scope;
      return InkWell(
        borderRadius: BorderRadius.circular(99),
        onTap: () => onChanged(value),
        child: AnimatedContainer(
          duration: const Duration(milliseconds: 160),
          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
          decoration: BoxDecoration(
            color: active
                ? scheme.primary.withValues(alpha: 0.14)
                : Colors.transparent,
            borderRadius: BorderRadius.circular(99),
          ),
          child: Text(
            label,
            style: TextStyle(
              fontSize: NasTokens.fontCaption,
              fontWeight: active ? FontWeight.w700 : FontWeight.w500,
              color: active ? scheme.primary : context.nasTextSecondary,
            ),
          ),
        ),
      );
    }

    return Container(
      padding: const EdgeInsets.all(2),
      decoration: BoxDecoration(
        color: Color.alphaBlend(style.panelColor, style.baseColor),
        borderRadius: BorderRadius.circular(99),
        border: Border.all(color: style.panelBorderColor),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          pill(
            _RelationScope.all,
            tr('photo.relations.scopeAll', {'count': '$allCount'}),
          ),
          pill(
            _RelationScope.wall,
            tr('photo.relations.scopeWall', {'count': '$wallCount'}),
          ),
        ],
      ),
    );
  }
}

class _RelationFullscreenDialog extends StatefulWidget {
  const _RelationFullscreenDialog({
    required this.nodes,
    required this.edges,
    required this.layout,
    required this.selectedId,
    required this.labelOf,
    required this.edgeLabelOf,
    required this.onEdgeTap,
    required this.onOpenPerson,
  });

  final List<PhotoRelationNode> nodes;
  final List<PhotoRelationEdge> edges;
  final PhotoRelationLayout layout;
  final String? selectedId;
  final String Function(PhotoRelationNode node) labelOf;
  final String Function(PhotoRelationEdge edge) edgeLabelOf;
  final ValueChanged<PhotoRelationEdge> onEdgeTap;
  final ValueChanged<PhotoRelationNode> onOpenPerson;

  @override
  State<_RelationFullscreenDialog> createState() =>
      _RelationFullscreenDialogState();
}

class _RelationFullscreenDialogState extends State<_RelationFullscreenDialog> {
  String? _selectedId;

  @override
  void initState() {
    super.initState();
    _selectedId = widget.selectedId;
  }

  PhotoRelationNode? get _selected {
    if (_selectedId == null) return null;
    for (final n in widget.nodes) {
      if (n.id == _selectedId) return n;
    }
    return null;
  }

  @override
  Widget build(BuildContext context) {
    final screen = MediaQuery.sizeOf(context);
    final scheme = Theme.of(context).colorScheme;
    final selected = _selected;
    final pad = screen.width > 1200 ? 40.0 : 14.0;
    return Dialog(
      insetPadding: EdgeInsets.all(pad),
      child: SizedBox(
        width: math.max(320.0, screen.width - pad * 2),
        height: math.max(300.0, screen.height - pad * 2),
        child: Padding(
          padding: const EdgeInsets.all(NasTokens.spaceMd),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Row(
                children: [
                  Icon(Icons.hub_outlined, size: 18, color: scheme.primary),
                  const SizedBox(width: 6),
                  Expanded(
                    child: Text(
                      tr('photo.relations.fullscreenTitle', {
                        'nodes': '${widget.nodes.length}',
                        'edges': '${widget.edges.length}',
                      }),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: const TextStyle(
                        fontSize: 15,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                  ),
                  IconButton(
                    tooltip: tr('common.close'),
                    icon: const Icon(Icons.close),
                    onPressed: () => Navigator.pop(context),
                  ),
                ],
              ),
              const SizedBox(height: 4),
              Expanded(
                child: ClipRRect(
                  borderRadius: BorderRadius.circular(NasTokens.radiusMd),
                  child: ColoredBox(
                    color: scheme.surfaceContainerHighest.withValues(
                      alpha: 0.34,
                    ),
                    child: PhotoFaceRelationGraph(
                      nodes: widget.nodes,
                      edges: widget.edges,
                      layout: widget.layout,
                      selectedId: _selectedId,
                      labelOf: widget.labelOf,
                      edgeLabelOf: widget.edgeLabelOf,
                      onNodeTap: (n) {
                        setState(() {
                          _selectedId = n == null || n.id == _selectedId
                              ? null
                              : n.id;
                        });
                      },
                      onEdgeTap: widget.onEdgeTap,
                      backgroundOnTap: _selectedId == null
                          ? null
                          : () => setState(() => _selectedId = null),
                    ),
                  ),
                ),
              ),
              if (selected != null) ...[
                const SizedBox(height: 8),
                Row(
                  children: [
                    Expanded(
                      child: Text(
                        widget.labelOf(selected),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: const TextStyle(
                          fontSize: 13,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ),
                    TextButton.icon(
                      onPressed: () => widget.onOpenPerson(selected),
                      icon: const Icon(Icons.photo_library_outlined, size: 17),
                      label: Text(tr('photo.relations.openPerson')),
                    ),
                  ],
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

/// 两个人同框照片的对话框：缩略图墙 + 翻页 + 点开大图。
class _PairPhotosDialog extends StatefulWidget {
  const _PairPhotosDialog({
    required this.a,
    required this.b,
    required this.labelA,
    required this.labelB,
  });

  final PhotoRelationNode a;
  final PhotoRelationNode b;
  final String labelA;
  final String labelB;

  @override
  State<_PairPhotosDialog> createState() => _PairPhotosDialogState();
}

class _PairPhotosDialogState extends State<_PairPhotosDialog> {
  static const int _pageSize = 60;

  final List<PhotoFaceItem> _items = [];
  String? _cursor;
  bool _loading = true;
  String? _error;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load({bool more = false}) async {
    if (more && _cursor == null) return;
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final page = await ApiSession.instance.client.photoFaces(
        id: widget.a.id,
        togetherWith: widget.b.id,
        limit: _pageSize,
        cursor: more ? int.tryParse(_cursor ?? '') : null,
      );
      if (!mounted) return;
      setState(() {
        if (!more) _items.clear();
        _items.addAll(page.items);
        _cursor = page.nextCursor;
        _loading = false;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = '$e';
        _loading = false;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final media = MediaUrls(ApiSession.instance.baseUrl);
    final headers = ApiSession.instance.authHeaders;
    final title = tr('photo.relations.pairTitle', {
      'a': widget.labelA,
      'b': widget.labelB,
    });
    final screen = MediaQuery.sizeOf(context);
    final width = math.max(360.0, screen.width - 200);
    final height = math.max(320.0, screen.height - 140);
    return Dialog(
      insetPadding: const EdgeInsets.symmetric(horizontal: 100, vertical: 48),
      child: SizedBox(
        width: width,
        height: height,
        child: Padding(
          padding: const EdgeInsets.all(NasTokens.spaceMd),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  _PairAvatar(node: widget.a, size: 30),
                  const SizedBox(width: 4),
                  _PairAvatar(node: widget.b, size: 30),
                  const SizedBox(width: 10),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          title,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: const TextStyle(fontWeight: FontWeight.w600),
                        ),
                        Text(
                          tr('photo.relations.photos', {
                            'count': '${_items.length}',
                          }),
                          style: TextStyle(
                            fontSize: NasTokens.fontCaption,
                            color: context.nasTextSecondary,
                          ),
                        ),
                      ],
                    ),
                  ),
                  IconButton(
                    tooltip: tr('common.close'),
                    icon: const Icon(Icons.close),
                    onPressed: () => Navigator.pop(context),
                  ),
                ],
              ),
              const SizedBox(height: NasTokens.spaceSm),
              Expanded(
                child: _error != null
                    ? NasErrorState(message: _error!, onRetry: _load)
                    : _items.isEmpty
                    ? Center(
                        child: _loading
                            ? const CircularProgressIndicator()
                            : Text(
                                tr('photo.relations.pairEmpty'),
                                style: TextStyle(
                                  color: context.nasTextSecondary,
                                ),
                              ),
                      )
                    : GridView.builder(
                        gridDelegate:
                            const SliverGridDelegateWithMaxCrossAxisExtent(
                              maxCrossAxisExtent: 160,
                              mainAxisSpacing: NasTokens.spaceXs,
                              crossAxisSpacing: NasTokens.spaceXs,
                            ),
                        itemCount: _items.length,
                        itemBuilder: (c, i) {
                          final p = _items[i];
                          void open() => openPhotoViewer(
                            context,
                            photos: [
                              for (final q in _items)
                                ViewerPhoto(
                                  id: q.photoId,
                                  path: q.path,
                                  takenAt: q.takenAt,
                                ),
                            ],
                            initialIndex: i,
                            title: title,
                          );
                          return NasContextMenuRegion(
                            longPressSheet: true,
                            entries: [
                              NasMenuEntry(
                                label: tr('photo.longPress.open'),
                                icon: Icons.open_in_full,
                                onSelected: open,
                              ),
                              photoLocateMenuEntryFor(
                                context,
                                id: p.photoId,
                                takenAt: p.takenAt,
                              ),
                            ],
                            child: InkWell(
                              borderRadius: BorderRadius.circular(
                                NasTokens.radiusSm,
                              ),
                              onTap: open,
                              child: ClipRRect(
                                borderRadius: BorderRadius.circular(
                                  NasTokens.radiusSm,
                                ),
                                child: NasCoverImage(
                                  url: media.thumbnail(p.path, size: 320),
                                  headers: headers,
                                  cacheWidth: 320,
                                  icon: Icons.photo_outlined,
                                ),
                              ),
                            ),
                          );
                        },
                      ),
              ),
              if (_cursor != null)
                Align(
                  alignment: Alignment.center,
                  child: TextButton(
                    onPressed: _loading ? null : () => _load(more: true),
                    child: Text(
                      _loading ? tr('common.loading') : tr('ui.photo.025'),
                    ),
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }
}

class _PairAvatar extends StatelessWidget {
  const _PairAvatar({required this.node, required this.size});

  final PhotoRelationNode node;
  final double size;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final faceId = node.faceId;
    return SizedBox(
      width: size,
      height: size,
      child: ClipOval(
        child: faceId == null || faceId.isEmpty
            ? ColoredBox(
                color: scheme.surfaceContainerHighest,
                child: Icon(
                  Icons.person_outline,
                  size: size * 0.6,
                  color: scheme.onSurfaceVariant,
                ),
              )
            : NasCoverImage(
                url:
                    '${ApiSession.instance.baseUrl}/api/v1/photo/face/image'
                    '?id=${Uri.encodeComponent(faceId)}&size=160',
                headers: ApiSession.instance.authHeaders,
                cacheWidth: (size * 3).round(),
                icon: Icons.person_outline,
                borderRadius: 99,
              ),
      ),
    );
  }
}
