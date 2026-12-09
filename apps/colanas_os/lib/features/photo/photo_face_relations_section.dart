import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:nas_core/api/face_paging.dart';
import 'package:nas_core/api/models.dart';
import 'package:nas_media/nas_media.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';
import 'photo_locate.dart';
import 'photo_viewer_page.dart';

/// 人物关系（同框共现）模块 —— 现在**嵌在「人物」页人脸墙的下方**。
///
/// 2026-12-09 用户要求：
///   1. 从原来的独立二级菜单挪到「人物」里，直接跟在人脸列表下面；
///   2. 每条关系后面加一个图片按钮，点了能看到这两个人同框的照片列表，
///      还能放大、左右翻页。
///
/// 数据仍来自 `GET /photo/faces/relations`（同框边 + 证据张数）；
/// 同框照片用 `GET /photo/faces?id=A&with=B`，不另开接口。
class PhotoFaceRelationsSection extends StatefulWidget {
  const PhotoFaceRelationsSection({super.key, this.clusters = const {}});

  /// 人脸墙那份簇列表（id → 簇）：拿名字和头像，省一次请求
  final Map<String, PhotoFaceClusterItem> clusters;

  @override
  State<PhotoFaceRelationsSection> createState() =>
      _PhotoFaceRelationsSectionState();
}

class _PhotoFaceRelationsSectionState extends State<PhotoFaceRelationsSection> {
  bool _loading = true;
  String? _error;
  List<_RelNode> _nodes = const [];
  List<_RelEdge> _edges = const [];
  bool _expanded = false;

  /// 折叠时最多显示几条关系（展开后全部）
  static const int _collapsedRows = 6;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final res = await ApiSession.instance.client.photoFaceRelations(
        limit: '400',
      );
      final byId = <String, _RelNode>{};
      for (final raw in ((res['nodes'] as List?) ?? const []).whereType<Map>()) {
        final id = '${raw['id']}';
        final cluster = widget.clusters[id];
        byId[id] = _RelNode(
          id: id,
          name: (cluster?.name ?? '${raw['name'] ?? ''}').trim(),
          size: (raw['size'] as num?)?.toInt() ?? cluster?.size ?? 0,
          faceId: (raw['coverFaceId'] as String?) ?? cluster?.coverFaceId,
        );
      }
      final edges = <_RelEdge>[];
      for (final raw in ((res['edges'] as List?) ?? const []).whereType<Map>()) {
        final a = '${raw['a']}';
        final b = '${raw['b']}';
        if (!byId.containsKey(a) || !byId.containsKey(b)) continue;
        edges.add(
          _RelEdge(
            a: a,
            b: b,
            photos: (raw['photos'] as num?)?.toInt() ?? 0,
          ),
        );
      }
      edges.sort((x, y) => y.photos.compareTo(x.photos));
      if (!mounted) return;
      setState(() {
        _nodes = byId.values.toList(growable: false);
        _edges = edges;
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

  String _label(_RelNode? n) {
    if (n == null) return tr('photo.relations.unnamed');
    if (n.name.isNotEmpty) return n.name;
    return tr('photo.relations.unnamed');
  }

  _RelNode? _node(String id) {
    for (final n in _nodes) {
      if (n.id == id) return n;
    }
    return null;
  }

  /// 同框照片：先给一面缩略图墙，点开大图后能缩放、左右翻（PhotoViewerPage）。
  Future<void> _openPairPhotos(_RelNode a, _RelNode b) async {
    await showDialog<void>(
      context: context,
      builder: (ctx) => _PairPhotosDialog(
        a: a,
        b: b,
        labelA: _label(a),
        labelB: _label(b),
        avatarA: _avatarOf(a, 30),
        avatarB: _avatarOf(b, 30),
      ),
    );
  }

  /// 给 dialog 用的头像（dialog 里不能用外层 state 的 context 取主题）
  Widget _avatarOf(_RelNode? n, double size) => _RelAvatar(node: n, size: size);

  Widget _avatar(_RelNode? n, double size) {
    final scheme = Theme.of(context).colorScheme;
    final faceId = n?.faceId;
    return Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        shape: BoxShape.circle,
        color: scheme.primary.withValues(alpha: 0.14),
        border: Border.all(color: scheme.primary.withValues(alpha: 0.4)),
      ),
      clipBehavior: Clip.antiAlias,
      child: faceId == null || faceId.isEmpty
          ? Icon(
              Icons.person_outline,
              size: size * 0.6,
              color: scheme.primary,
            )
          : NasCoverImage(
              url:
                  '${ApiSession.instance.baseUrl}/api/v1/photo/face/image'
                  '?id=${Uri.encodeComponent(faceId)}&size=${(size * 2).round()}',
              headers: ApiSession.instance.authHeaders,
              cacheWidth: (size * 2).round(),
              icon: Icons.person_outline,
            ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final style = context.nasStyle;
    final rows = _expanded ? _edges : _edges.take(_collapsedRows).toList();
    return Container(
      margin: const EdgeInsets.fromLTRB(
        NasTokens.spaceSm,
        0,
        NasTokens.spaceSm,
        NasTokens.spaceLg,
      ),
      padding: const EdgeInsets.all(NasTokens.spaceMd),
      decoration: BoxDecoration(
        color: style.panelColor,
        borderRadius: BorderRadius.circular(NasTokens.radiusMd),
        border: Border.all(color: style.panelBorderColor),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Icon(
                Icons.hub_outlined,
                size: 18,
                color: Theme.of(context).colorScheme.primary,
              ),
              const SizedBox(width: 6),
              Text(
                tr('photo.relations.title'),
                style: const TextStyle(
                  fontSize: 15,
                  fontWeight: FontWeight.w600,
                ),
              ),
              const SizedBox(width: 8),
              if (!_loading && _error == null)
                Expanded(
                  child: Text(
                    tr('photo.relations.hint', {
                      'nodes': '${_nodes.length}',
                      'edges': '${_edges.length}',
                    }),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: NasTokens.fontCaption,
                      color: context.nasTextSecondary,
                    ),
                  ),
                )
              else
                const Spacer(),
              IconButton(
                tooltip: tr('common.refresh'),
                visualDensity: VisualDensity.compact,
                icon: const Icon(Icons.refresh, size: 18),
                onPressed: _loading ? null : _load,
              ),
            ],
          ),
          if (_loading)
            const Padding(
              padding: EdgeInsets.symmetric(vertical: 20),
              child: Center(
                child: SizedBox(
                  width: 22,
                  height: 22,
                  child: CircularProgressIndicator(strokeWidth: 2),
                ),
              ),
            )
          else if (_error != null)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 12),
              child: Text(
                _error!,
                style: TextStyle(fontSize: 12, color: context.nasDanger),
              ),
            )
          else if (_edges.isEmpty)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 12),
              child: Text(
                tr('photo.relations.emptyHint'),
                style: TextStyle(
                  fontSize: NasTokens.fontCaption,
                  color: context.nasTextSecondary,
                ),
              ),
            )
          else ...[
            SizedBox(height: 220, child: _graph()),
            const Divider(height: 1),
            for (final e in rows)
              _edgeRow(_node(e.a), _node(e.b), e.photos),
            if (_edges.length > _collapsedRows)
              Align(
                alignment: Alignment.center,
                child: TextButton(
                  onPressed: () => setState(() => _expanded = !_expanded),
                  child: Text(
                    _expanded
                        ? tr('photo.relations.showLess')
                        : tr('photo.relations.showAll', {
                            'count': '${_edges.length}',
                          }),
                  ),
                ),
              ),
          ],
        ],
      ),
    );
  }

  Widget _edgeRow(_RelNode? a, _RelNode? b, int photos) {
    final dark = Theme.of(context).brightness == Brightness.dark;
    return InkWell(
      borderRadius: BorderRadius.circular(NasTokens.radiusSm),
      onTap: a == null || b == null ? null : () => _openPairPhotos(a, b),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 6),
        child: Row(
          children: [
            _avatar(a, 30),
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 4),
              child: Icon(
                Icons.link,
                size: 14,
                color: context.nasTextSecondary,
              ),
            ),
            _avatar(b, 30),
            const SizedBox(width: 10),
            Expanded(
              child: Text(
                '${_label(a)} ↔ ${_label(b)}',
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: const TextStyle(fontSize: 13),
              ),
            ),
            Text(
              tr('photo.relations.photos', {'count': '$photos'}),
              style: TextStyle(
                fontSize: NasTokens.fontCaption,
                color: context.nasTextSecondary,
              ),
            ),
            const SizedBox(width: 4),
            // 关系行右边的图片按钮：直接看这两个人的同框照片（可放大 / 翻页）
            IconButton(
              tooltip: tr('photo.relations.pairOpen'),
              visualDensity: VisualDensity.compact,
              icon: Icon(
                Icons.photo_library_outlined,
                size: 18,
                color: dark ? Colors.white70 : Colors.black54,
              ),
              onPressed: a == null || b == null
                  ? null
                  : () => _openPairPhotos(a, b),
            ),
          ],
        ),
      ),
    );
  }

  /// 环形关系图：只画证据最强的一圈人（最多 12 个），避免几百个节点挤成一团。
  Widget _graph() {
    final scheme = Theme.of(context).colorScheme;
    final degree = <String, int>{};
    for (final e in _edges) {
      degree[e.a] = (degree[e.a] ?? 0) + e.photos;
      degree[e.b] = (degree[e.b] ?? 0) + e.photos;
    }
    final keep = degree.keys.toList()
      ..sort((x, y) => (degree[y] ?? 0).compareTo(degree[x] ?? 0));
    final ids = keep.take(12).toSet();
    final nodes = [
      for (final id in keep.where(ids.contains))
        if (_node(id) != null) _node(id)!,
    ];
    final edges = _edges.where((e) => ids.contains(e.a) && ids.contains(e.b)).toList();
    if (nodes.length < 2) return const SizedBox.shrink();
    final maxPhotos = edges.isEmpty
        ? 1
        : edges.map((e) => e.photos).reduce(math.max);
    return LayoutBuilder(
      builder: (context, c) {
        final cx = c.maxWidth / 2;
        final cy = 110.0;
        final radius = math.min(c.maxWidth, 360) * 0.34;
        final positions = <String, Offset>{};
        for (var i = 0; i < nodes.length; i += 1) {
          final angle = -math.pi / 2 + 2 * math.pi * i / nodes.length;
          positions[nodes[i].id] = Offset(
            cx + radius * math.cos(angle),
            cy + radius * math.sin(angle),
          );
        }
        return Stack(
          children: [
            Positioned.fill(
              child: CustomPaint(
                painter: _RelEdgePainter(
                  edges: edges,
                  positions: positions,
                  maxPhotos: maxPhotos,
                  color: scheme.primary,
                ),
              ),
            ),
            for (final node in nodes)
              Positioned(
                left: positions[node.id]!.dx - 26,
                top: positions[node.id]!.dy - 26,
                child: GestureDetector(
                  onTap: () => _openPerson(node),
                  child: Column(
                    children: [
                      _avatar(node, 40),
                      SizedBox(
                        width: 74,
                        child: Text(
                          _label(node),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          textAlign: TextAlign.center,
                          style: TextStyle(
                            fontSize: NasTokens.fontMicro,
                            color: context.nasTextSecondary,
                          ),
                        ),
                      ),
                    ],
                  ),
                ),
              ),
          ],
        );
      },
    );
  }

  Future<void> _openPerson(_RelNode node) async {
    try {
      final faces = await ApiSession.instance.client.photoFacesAll(node.id);
      if (!mounted) return;
      final media = MediaUrls(ApiSession.instance.baseUrl);
      final token = ApiSession.instance.token;
      final headers = token == null
          ? const <String, String>{}
          : {'Authorization': 'Bearer $token'};
      await showDialog<void>(
        context: context,
        builder: (ctx) {
          // 同框照片那份弹窗一样宽：窗口宽 - 200，别挤在 640 里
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
                            _label(node),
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
                                      title: _label(node),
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
                                        url: media.thumbnail(p.path, size: 280),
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
}

class _RelNode {
  const _RelNode({
    required this.id,
    required this.name,
    required this.size,
    this.faceId,
  });

  final String id;
  final String name;
  final int size;
  final String? faceId;
}

class _RelEdge {
  const _RelEdge({required this.a, required this.b, required this.photos});

  final String a;
  final String b;
  final int photos;
}

class _RelEdgePainter extends CustomPainter {
  _RelEdgePainter({
    required this.edges,
    required this.positions,
    required this.maxPhotos,
    required this.color,
  });
  final List<_RelEdge> edges;
  final Map<String, Offset> positions;
  final int maxPhotos;
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    final paint = Paint()..style = PaintingStyle.stroke;
    for (final e in edges) {
      final a = positions[e.a];
      final b = positions[e.b];
      if (a == null || b == null) continue;
      final ratio = maxPhotos == 0 ? 0.2 : e.photos / maxPhotos;
      paint
        ..color = color.withValues(alpha: 0.10 + 0.55 * ratio)
        ..strokeWidth = 1 + 3 * ratio;
      final mid = Offset((a.dx + b.dx) / 2, (a.dy + b.dy) / 2);
      canvas.drawLine(a, mid, paint);
      canvas.drawLine(mid, b, paint);
    }
  }

  @override
  bool shouldRepaint(covariant _RelEdgePainter old) =>
      old.edges != edges || old.positions != positions;
}


/// 两个人同框照片的对话框：缩略图墙 + 翻页 + 点开大图。
///
/// 单独做成 StatefulWidget（而不是 showDialog + StatefulBuilder）：
/// 首帧只请求一次，翻页状态、错误、加载中都在自己身上，不会因为
/// dialog 重建而反复发请求。
class _PairPhotosDialog extends StatefulWidget {
  const _PairPhotosDialog({
    required this.a,
    required this.b,
    required this.labelA,
    required this.labelB,
    required this.avatarA,
    required this.avatarB,
  });

  final _RelNode a;
  final _RelNode b;
  final String labelA;
  final String labelB;
  final Widget avatarA;
  final Widget avatarB;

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
    // 宽度口径与足迹图集一致：窗口宽 - 200（左右各留 100），窄屏至少 360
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
                  widget.avatarA,
                  const SizedBox(width: 4),
                  widget.avatarB,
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
                                style: TextStyle(color: context.nasTextSecondary),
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

/// 关系行 / 图里的圆头像：有 faceId 用裁剪图，没有就一个占位小人
class _RelAvatar extends StatelessWidget {
  const _RelAvatar({required this.node, required this.size});

  final _RelNode? node;
  final double size;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final faceId = node?.faceId;
    return Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        shape: BoxShape.circle,
        color: scheme.primary.withValues(alpha: 0.14),
        border: Border.all(color: scheme.primary.withValues(alpha: 0.4)),
      ),
      clipBehavior: Clip.antiAlias,
      child: faceId == null || faceId.isEmpty
          ? Icon(
              Icons.person_outline,
              size: size * 0.6,
              color: scheme.primary,
            )
          : NasCoverImage(
              url:
                  '${ApiSession.instance.baseUrl}/api/v1/photo/face/image'
                  '?id=${Uri.encodeComponent(faceId)}&size=${(size * 2).round()}',
              headers: ApiSession.instance.authHeaders,
              cacheWidth: (size * 2).round(),
              icon: Icons.person_outline,
            ),
    );
  }
}
