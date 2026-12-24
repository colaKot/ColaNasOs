import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';

/// 人物关系图里的一位人物（来自 /photo/faces/relations 的 nodes）。
class PhotoRelationNode {
  const PhotoRelationNode({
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

/// 一条同框关系（来自 /photo/faces/relations 的 edges）。
class PhotoRelationEdge {
  const PhotoRelationEdge({
    required this.a,
    required this.b,
    required this.photos,
  });

  final String a;
  final String b;
  final int photos;

  String get key => a.compareTo(b) <= 0 ? '$a|$b' : '$b|$a';
}

/// 关系图的布局结果：标签页、全屏弹层共用同一份位置，不随宽度变化重算。
///
/// 布局固定在 1000×640 的世界坐标里，画布只负责缩放和平移；
/// 这样从右栏展开到全屏时，人物之间的相对位置不会跳。
class PhotoRelationLayout {
  const PhotoRelationLayout({required this.positions, required this.degree});

  static const Size worldSize = Size(1000, 640);

  final Map<String, Offset> positions;

  /// 每个人直连的关系数（只用于节点大小 / 重点人物判断）。
  final Map<String, int> degree;

  /// 确定性力导向布局：初始位置由 id 决定，不依赖随机数；
  /// 只在节点 / 边变化时算一次，不在每帧跑物理模拟。
  static PhotoRelationLayout compute({
    required List<PhotoRelationNode> nodes,
    required List<PhotoRelationEdge> edges,
  }) {
    final sorted = [...nodes]..sort((a, b) => a.id.compareTo(b.id));
    final n = sorted.length;
    if (n == 0) {
      return const PhotoRelationLayout(positions: {}, degree: {});
    }
    final index = <String, int>{for (var i = 0; i < n; i += 1) sorted[i].id: i};
    final validEdges = edges
        .where((e) => index.containsKey(e.a) && index.containsKey(e.b))
        .toList(growable: false);

    final degree = <String, int>{};
    final maxPhotos = validEdges.isEmpty
        ? 1
        : validEdges.map((e) => e.photos).reduce(math.max);
    for (final e in validEdges) {
      degree[e.a] = (degree[e.a] ?? 0) + 1;
      degree[e.b] = (degree[e.b] ?? 0) + 1;
    }

    final center = Offset(worldSize.width / 2, worldSize.height / 2);
    final k =
        math.sqrt(worldSize.width * worldSize.height / math.max(1, n)) * 0.78;

    // 黄金角螺旋铺开初始点，避免一上来全部叠在原点。
    final pos = List<Offset>.generate(n, (i) {
      final seed = _seedOf(sorted[i].id);
      final r = k * math.sqrt(i + 0.5) * 1.65;
      final angle = i * 2.399963229728653 + seed * 0.35;
      return center + Offset(math.cos(angle) * r, math.sin(angle) * r);
    });

    final iterations = n <= 220 ? 160 : 90;
    var temperature = k * 0.9;
    for (var step = 0; step < iterations; step += 1) {
      final disp = List<Offset>.filled(n, Offset.zero);
      // 所有节点两两排斥，保证分散且不重叠；关系多的人互相让得更开，
      // 避免核心家庭一圈叠成一团。
      for (var i = 0; i < n; i += 1) {
        final di = 1 + math.min(6, degree[sorted[i].id] ?? 1) * 0.10;
        for (var j = i + 1; j < n; j += 1) {
          final dj = 1 + math.min(6, degree[sorted[j].id] ?? 1) * 0.10;
          final dx = pos[i].dx - pos[j].dx;
          final dy = pos[i].dy - pos[j].dy;
          final d2 = math.max(1.0, dx * dx + dy * dy);
          final d = math.sqrt(d2);
          final force = k * k / d * 0.040 * di * dj;
          final fx = dx / d * force;
          final fy = dy / d * force;
          disp[i] += Offset(fx, fy);
          disp[j] -= Offset(fx, fy);
        }
      }
      // 同框证据越多，两人被拉得越近。
      for (final e in validEdges) {
        final ia = index[e.a]!;
        final ib = index[e.b]!;
        final dx = pos[ia].dx - pos[ib].dx;
        final dy = pos[ia].dy - pos[ib].dy;
        final d = math.max(1.0, math.sqrt(dx * dx + dy * dy));
        final ratio = maxPhotos == 0
            ? 0.2
            : (e.photos / maxPhotos).clamp(0.0, 1.0);
        final target = k * (0.56 + 0.44 * (1 - ratio));
        final force = (d - target) * 0.038 * (0.42 + 0.58 * ratio);
        final fx = dx / d * force;
        final fy = dy / d * force;
        disp[ia] -= Offset(fx, fy);
        disp[ib] += Offset(fx, fy);
      }
      // 很弱的向心力，防止小连通分量飘到画面外。
      for (var i = 0; i < n; i += 1) {
        disp[i] += Offset(
          (center.dx - pos[i].dx) * 0.0026,
          (center.dy - pos[i].dy) * 0.0026,
        );
        final len = disp[i].distance;
        if (len > 0.0001) {
          final move = math.min(len, temperature);
          pos[i] += disp[i] / len * move;
        }
      }
      temperature = math.max(1.0, temperature * 0.982);
    }

    // 缩放进世界坐标，留出头像 / 姓名的边距。
    var minX = double.infinity, maxX = double.negativeInfinity;
    var minY = double.infinity, maxY = double.negativeInfinity;
    for (final p in pos) {
      minX = math.min(minX, p.dx);
      maxX = math.max(maxX, p.dx);
      minY = math.min(minY, p.dy);
      maxY = math.max(maxY, p.dy);
    }
    final spanX = math.max(1.0, maxX - minX);
    final spanY = math.max(1.0, maxY - minY);
    // 人多时允许横向铺开一点，适配右栏宽而矮的画布；
    // 人少时保持等比例，避免两三个点被拉成一条线。
    final fitX0 = worldSize.width * 0.86 / spanX;
    final fitY0 = worldSize.height * 0.80 / spanY;
    final uniform = math.min(fitX0, fitY0);
    final fitX = n >= 12
        ? fitX0.clamp(uniform * 0.65, uniform * 1.55)
        : uniform;
    final fitY = n >= 12
        ? fitY0.clamp(uniform * 0.65, uniform * 1.55)
        : uniform;
    final offsetX = (worldSize.width - spanX * fitX) / 2 - minX * fitX;
    final offsetY = (worldSize.height - spanY * fitY) / 2 - minY * fitY;
    final positions = <String, Offset>{};
    for (var i = 0; i < n; i += 1) {
      positions[sorted[i].id] = Offset(
        pos[i].dx * fitX + offsetX,
        pos[i].dy * fitY + offsetY,
      );
    }

    // 核心人物（度数最高的一小撮）在归一化后可能仍挤在同一处：
    // 做一轮保底间距松弛，保证大头像互相不盖住；其余节点保持原布局。
    if (n >= 4) {
      final hubs = [...sorted]
        ..sort((a, b) => (degree[b.id] ?? 0).compareTo(degree[a.id] ?? 0));
      final hubIds = hubs.take(6).map((h) => h.id).toList(growable: false);
      const minGap = 66.0;
      for (var step = 0; step < 28; step += 1) {
        for (var i = 0; i < hubIds.length; i += 1) {
          for (var j = i + 1; j < hubIds.length; j += 1) {
            final a = positions[hubIds[i]]!;
            final b = positions[hubIds[j]]!;
            var dx = a.dx - b.dx;
            var dy = a.dy - b.dy;
            var d = math.sqrt(dx * dx + dy * dy);
            if (d >= minGap) continue;
            if (d < 0.01) {
              dx = (i.isEven ? 1 : -1).toDouble();
              dy = (j.isEven ? 1 : -1).toDouble();
              d = math.sqrt(2);
            }
            final push = (minGap - d) * 0.5;
            final ux = dx / d;
            final uy = dy / d;
            positions[hubIds[i]] = Offset(
              (a.dx + ux * push).clamp(70.0, worldSize.width - 70),
              (a.dy + uy * push).clamp(48.0, worldSize.height - 48),
            );
            positions[hubIds[j]] = Offset(
              (b.dx - ux * push).clamp(70.0, worldSize.width - 70),
              (b.dy - uy * push).clamp(48.0, worldSize.height - 48),
            );
          }
        }
      }
    }
    return PhotoRelationLayout(positions: positions, degree: degree);
  }

  static double _seedOf(String id) {
    var h = 0;
    for (final c in id.codeUnits) {
      h = (h * 31 + c) & 0x7fffffff;
    }
    return (h % 10000) / 10000;
  }
}

/// 给外层标题栏用的缩放 / 全览控制器。
class PhotoRelationGraphController {
  _PhotoFaceRelationGraphState? _state;

  void fit() => _state?.fit();
  void zoomBy(double factor) => _state?.zoomBy(factor);

  void _attach(_PhotoFaceRelationGraphState state) => _state = state;
  void _detach(_PhotoFaceRelationGraphState state) {
    if (identical(_state, state)) _state = null;
  }
}

/// 可缩放、可拖动、可点选的完整关系图。
///
/// 低倍率时用圆点保持全景清晰；中等倍率切真实头像；放大后才显示全部姓名。
/// 选中一个人会高亮他的全部直连关系，其余边退到背景里。
class PhotoFaceRelationGraph extends StatefulWidget {
  const PhotoFaceRelationGraph({
    super.key,
    required this.nodes,
    required this.edges,
    required this.layout,
    required this.labelOf,
    required this.edgeLabelOf,
    required this.onNodeTap,
    required this.onEdgeTap,
    this.selectedId,
    this.controller,
    this.backgroundOnTap,
    this.autoFit = true,
  });

  final List<PhotoRelationNode> nodes;
  final List<PhotoRelationEdge> edges;
  final PhotoRelationLayout layout;
  final String Function(PhotoRelationNode node) labelOf;
  final String Function(PhotoRelationEdge edge) edgeLabelOf;
  final ValueChanged<PhotoRelationNode?> onNodeTap;
  final ValueChanged<PhotoRelationEdge> onEdgeTap;
  final String? selectedId;
  final PhotoRelationGraphController? controller;
  final VoidCallback? backgroundOnTap;
  final bool autoFit;

  @override
  State<PhotoFaceRelationGraph> createState() => _PhotoFaceRelationGraphState();
}

class _PhotoFaceRelationGraphState extends State<PhotoFaceRelationGraph> {
  final TransformationController _tc = TransformationController();
  Size? _viewport;
  double _scale = 1;
  String? _hoverNodeId;
  String? _hoverEdgeKey;
  bool _fittedOnce = false;
  Offset? _downViewportPos;

  @override
  void initState() {
    super.initState();
    widget.controller?._attach(this);
    _tc.addListener(_onTransform);
  }

  @override
  void didUpdateWidget(covariant PhotoFaceRelationGraph oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.controller != widget.controller) {
      oldWidget.controller?._detach(this);
      widget.controller?._attach(this);
    }
    if (!identical(oldWidget.layout, widget.layout) ||
        oldWidget.nodes.length != widget.nodes.length ||
        oldWidget.edges.length != widget.edges.length) {
      _fittedOnce = false;
      if (widget.autoFit) {
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted) fit();
        });
      }
    }
  }

  @override
  void dispose() {
    _tc.removeListener(_onTransform);
    widget.controller?._detach(this);
    _tc.dispose();
    super.dispose();
  }

  void _onTransform() {
    final next = _tc.value.getMaxScaleOnAxis();
    if ((next - _scale).abs() < 0.025) return;
    if (!mounted) return;
    setState(() => _scale = next);
  }

  void fit() {
    final viewport = _viewport;
    if (viewport == null || viewport.isEmpty) return;
    final world = PhotoRelationLayout.worldSize;
    final scale =
        math.min(viewport.width / world.width, viewport.height / world.height) *
        0.94;
    final tx = (viewport.width - world.width * scale) / 2;
    final ty = (viewport.height - world.height * scale) / 2;
    _tc.value = Matrix4.identity()
      ..translateByDouble(tx, ty, 0, 1)
      ..scaleByDouble(scale, scale, 1, 1);
    _scale = scale;
    _fittedOnce = true;
    if (mounted) setState(() {});
  }

  void zoomBy(double factor) {
    final viewport = _viewport;
    if (viewport == null) return;
    final focal = Offset(viewport.width / 2, viewport.height / 2);
    final current = _tc.value.getMaxScaleOnAxis();
    final next = (current * factor).clamp(0.16, 5.0);
    final actual = next / current;
    final matrix = _tc.value.clone()
      ..translateByDouble(focal.dx, focal.dy, 0, 1)
      ..scaleByDouble(actual, actual, 1, 1)
      ..translateByDouble(-focal.dx, -focal.dy, 0, 1);
    _tc.value = matrix;
  }

  PhotoRelationNode? _nodeAt(Offset worldPoint, double radius) {
    PhotoRelationNode? best;
    var bestDist = radius;
    for (final n in widget.nodes) {
      final p = widget.layout.positions[n.id];
      if (p == null) continue;
      final d = (p - worldPoint).distance;
      if (d <= bestDist) {
        bestDist = d;
        best = n;
      }
    }
    return best;
  }

  PhotoRelationEdge? _edgeAt(Offset worldPoint) {
    final positions = widget.layout.positions;
    PhotoRelationEdge? best;
    var bestDist = 20.0;
    for (final e in widget.edges) {
      final a = positions[e.a];
      final b = positions[e.b];
      if (a == null || b == null) continue;
      final d = _distToSegment(worldPoint, a, b);
      if (d < bestDist) {
        bestDist = d;
        best = e;
      }
    }
    return best;
  }

  static double _distToSegment(Offset p, Offset a, Offset b) {
    final ab = b - a;
    final len2 = ab.dx * ab.dx + ab.dy * ab.dy;
    if (len2 <= 0.0001) return (p - a).distance;
    final t = (((p.dx - a.dx) * ab.dx + (p.dy - a.dy) * ab.dy) / len2).clamp(
      0.0,
      1.0,
    );
    final proj = Offset(a.dx + ab.dx * t, a.dy + ab.dy * t);
    return (p - proj).distance;
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final positions = widget.layout.positions;
    final validNodes = widget.nodes
        .where((n) => positions.containsKey(n.id))
        .toList(growable: false);
    final byId = <String, PhotoRelationNode>{
      for (final n in validNodes) n.id: n,
    };
    final validEdges = widget.edges
        .where((e) => positions.containsKey(e.a) && positions.containsKey(e.b))
        .toList(growable: false);
    final maxPhotos = validEdges.isEmpty
        ? 1
        : validEdges.map((e) => e.photos).reduce(math.max);
    final selectedId = widget.selectedId;
    final neighbors = <String>{};
    if (selectedId != null) {
      for (final e in validEdges) {
        if (e.a == selectedId) neighbors.add(e.b);
        if (e.b == selectedId) neighbors.add(e.a);
      }
    }
    final important = [...validNodes]
      ..sort(
        (a, b) => (widget.layout.degree[b.id] ?? 0).compareTo(
          widget.layout.degree[a.id] ?? 0,
        ),
      );
    final importantIds = important.take(4).map((n) => n.id).toSet();
    final largeGraph = validNodes.length > 120;
    final avatarIds = important
        .take(largeGraph ? 6 : validNodes.length)
        .map((n) => n.id)
        .toSet();
    final zoomAvatarIds = important.take(40).map((n) => n.id).toSet();
    int rank(PhotoRelationNode n) {
      if (n.id == selectedId) return 3;
      if (n.id == _hoverNodeId) return 2;
      if (importantIds.contains(n.id)) return 1;
      return 0;
    }

    final drawNodes = [...validNodes]
      ..sort((a, b) => rank(a).compareTo(rank(b)));

    final showAvatars = _scale >= (largeGraph ? 1.0 : 0.72);
    final showLabels = _scale >= (largeGraph ? 2.0 : 1.35);

    final canvas = LayoutBuilder(
      builder: (context, c) {
        _viewport = Size(c.maxWidth, c.maxHeight);
        if (!_fittedOnce && widget.autoFit && c.maxWidth > 20) {
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (mounted) fit();
          });
        }
        return Listener(
          onPointerDown: (e) => _downViewportPos = e.localPosition,
          onPointerUp: (e) {
            final down = _downViewportPos;
            _downViewportPos = null;
            if (down == null) return;
            if ((e.localPosition - down).distance > 6) return;
            final matrix = _tc.value;
            final scale = matrix.getMaxScaleOnAxis();
            if (scale <= 0) return;
            final t = matrix.getTranslation();
            final world = (e.localPosition - Offset(t.x, t.y)) / scale;
            if (_nodeAt(world, 26) != null) return;
            final edge = _edgeAt(world);
            if (edge != null) {
              widget.onEdgeTap(edge);
            } else {
              widget.backgroundOnTap?.call();
            }
          },
          child: ClipRect(
            child: InteractiveViewer(
              transformationController: _tc,
              constrained: false,
              minScale: 0.16,
              maxScale: 5,
              boundaryMargin: const EdgeInsets.all(300),
              panEnabled: true,
              scaleEnabled: true,
              child: MouseRegion(
                onHover: (event) {
                  if (_hoverNodeId != null) return;
                  final edge = _edgeAt(event.localPosition);
                  if (edge?.key != _hoverEdgeKey) {
                    setState(() => _hoverEdgeKey = edge?.key);
                  }
                },
                onExit: (_) {
                  if (_hoverEdgeKey != null) {
                    setState(() => _hoverEdgeKey = null);
                  }
                },
                child: SizedBox(
                  width: PhotoRelationLayout.worldSize.width,
                  height: PhotoRelationLayout.worldSize.height,
                  child: Stack(
                    clipBehavior: Clip.none,
                    children: [
                      Positioned.fill(
                        child: CustomPaint(
                          painter: _RelationEdgePainter(
                            edges: validEdges,
                            positions: positions,
                            maxPhotos: maxPhotos,
                            baseColor: scheme.onSurface,
                            accentColor: scheme.primary,
                            selectedId: selectedId,
                            hoverEdgeKey: _hoverEdgeKey,
                          ),
                        ),
                      ),
                      for (final node in drawNodes)
                        _buildNode(
                          context,
                          node,
                          byId,
                          selectedId,
                          neighbors,
                          importantIds,
                          avatarIds,
                          zoomAvatarIds,
                          largeGraph,
                          showAvatars,
                          showLabels,
                        ),
                    ],
                  ),
                ),
              ),
            ),
          ),
        );
      },
    );

    final hoverNode = _hoverNodeId == null ? null : byId[_hoverNodeId];
    PhotoRelationEdge? hoverEdge;
    if (_hoverEdgeKey != null) {
      for (final e in validEdges) {
        if (e.key == _hoverEdgeKey) {
          hoverEdge = e;
          break;
        }
      }
    }

    return Stack(
      children: [
        Positioned.fill(child: canvas),
        if (hoverNode != null)
          _graphHint(
            context,
            '${widget.labelOf(hoverNode)} · ${tr('photo.count', {'count': '${hoverNode.size}'})}',
          )
        else if (hoverEdge != null)
          _graphHint(context, widget.edgeLabelOf(hoverEdge)),
        Positioned(
          right: 10,
          bottom: 10,
          child: _GraphControls(
            onZoomOut: () => zoomBy(0.82),
            onFit: fit,
            onZoomIn: () => zoomBy(1.22),
          ),
        ),
      ],
    );
  }

  Widget _graphHint(BuildContext context, String text) {
    final style = context.nasStyle;
    return Positioned(
      left: 12,
      bottom: 12,
      child: IgnorePointer(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 320),
          child: Container(
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
            decoration: BoxDecoration(
              color: Color.alphaBlend(style.panelColor, style.baseColor),
              borderRadius: BorderRadius.circular(99),
              border: Border.all(color: style.panelBorderColor),
            ),
            child: Text(
              text,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: const TextStyle(
                fontSize: NasTokens.fontCaption,
                fontWeight: FontWeight.w600,
              ),
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildNode(
    BuildContext context,
    PhotoRelationNode node,
    Map<String, PhotoRelationNode> byId,
    String? selectedId,
    Set<String> neighbors,
    Set<String> importantIds,
    Set<String> avatarIds,
    Set<String> zoomAvatarIds,
    bool largeGraph,
    bool showAvatars,
    bool showLabels,
  ) {
    final scheme = Theme.of(context).colorScheme;
    final style = context.nasStyle;
    final pos = widget.layout.positions[node.id]!;
    final selected = node.id == selectedId;
    final hovered = node.id == _hoverNodeId;
    final connected = selectedId == null || neighbors.contains(node.id);
    final dimmed = selectedId != null && !selected && !connected;
    final degree = widget.layout.degree[node.id] ?? 0;
    final important = importantIds.contains(node.id);
    // 大图全览时只给度数最高的一批人加载头像，避免一次打 400+ 张图片；
    // 放大到 1.6 倍以上再逐张显示其余头像。
    final avatarWanted =
        important ||
        (showAvatars &&
            (!largeGraph ||
                avatarIds.contains(node.id) ||
                (_scale >= 1.35 && zoomAvatarIds.contains(node.id)) ||
                _scale >= 2.4));
    final wantAvatar =
        node.faceId != null &&
        node.faceId!.isNotEmpty &&
        (selected || hovered || avatarWanted);
    final radius = selected
        ? 24.0
        : important
        ? 20.5
        : (hovered ? 20.0 : 18.0);
    final dot = 6.5 + math.min(5.5, degree * 0.55);
    final namedNode = node.name.trim().isNotEmpty;
    // 全览时不铺满姓名，避免核心人物标签叠在一起；悬停 / 点击 / 放大后再显示。
    // 超大图里未命名人物即使放大也不逐个铺「未命名」，只给已命名和当前选中的人。
    final showName =
        selected || hovered || (showLabels && (namedNode || !largeGraph));
    final label = widget.labelOf(node);
    final hit = math.max(selected ? 48.0 : 38.0, dot + 16);
    // 标签留在缩放层里，但按当前倍率反向缩放，保证任何缩放下都是约 11px 的可读字号。
    final inv = 1 / _scale.clamp(0.35, 2.2);
    final labelWidth = 118 * inv;

    final panel = Color.alphaBlend(style.panelColor, style.baseColor);
    final visual = Container(
      width: radius * 2,
      height: radius * 2,
      padding: EdgeInsets.all(
        selected ? 3 : (hovered || important ? 2.2 : 1.4),
      ),
      decoration: BoxDecoration(
        shape: BoxShape.circle,
        color: selected
            ? scheme.primary.withValues(alpha: 0.26)
            : hovered
            ? scheme.primary.withValues(alpha: 0.18)
            : panel,
        border: selected || hovered
            ? Border.all(
                color: scheme.primary.withValues(alpha: selected ? 0.9 : 0.55),
                width: selected ? 2 : 1.4,
              )
            : null,
        boxShadow: important || selected
            ? [
                BoxShadow(
                  color: scheme.shadow.withValues(alpha: 0.16),
                  blurRadius: selected ? 8 : 5,
                ),
              ]
            : null,
      ),
      child: wantAvatar
          ? ClipOval(
              child: NasCoverImage(
                url:
                    '${ApiSession.instance.baseUrl}/api/v1/photo/face/image'
                    '?id=${Uri.encodeComponent(node.faceId!)}&size=160',
                headers: ApiSession.instance.authHeaders,
                cacheWidth: 128,
                icon: Icons.person_outline,
                borderRadius: 99,
              ),
            )
          : Container(
              width: radius * 2,
              height: radius * 2,
              decoration: BoxDecoration(
                shape: BoxShape.circle,
                color: node.name.trim().isNotEmpty
                    ? scheme.primary.withValues(alpha: 0.78)
                    : scheme.onSurfaceVariant.withValues(alpha: 0.45),
              ),
              alignment: Alignment.center,
              child: null,
            ),
    );

    final scaledDot = !wantAvatar ? dot : radius * 2;
    return Positioned(
      left: pos.dx - hit / 2,
      top: pos.dy - hit / 2,
      width: hit,
      height: hit,
      child: MouseRegion(
        cursor: SystemMouseCursors.click,
        onEnter: (_) => setState(() {
          _hoverNodeId = node.id;
          _hoverEdgeKey = null;
        }),
        onExit: (_) {
          if (_hoverNodeId == node.id) {
            setState(() => _hoverNodeId = null);
          }
        },
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTap: () => widget.onNodeTap(node),
          child: Stack(
            clipBehavior: Clip.none,
            alignment: Alignment.center,
            children: [
              Opacity(
                opacity: dimmed ? 0.24 : 1,
                child: SizedBox(
                  width: scaledDot,
                  height: scaledDot,
                  child: Center(
                    child: wantAvatar
                        ? visual
                        : Container(
                            width: dot,
                            height: dot,
                            decoration: BoxDecoration(
                              shape: BoxShape.circle,
                              color: node.name.trim().isNotEmpty
                                  ? scheme.primary.withValues(alpha: 0.8)
                                  : scheme.onSurfaceVariant.withValues(
                                      alpha: 0.4,
                                    ),
                              border: Border.all(color: panel, width: 1.0),
                            ),
                          ),
                  ),
                ),
              ),
              if (showName)
                Positioned(
                  top: hit + 1.5,
                  left: (hit - labelWidth) / 2,
                  width: labelWidth,
                  child: IgnorePointer(
                    child: Opacity(
                      opacity: dimmed ? 0.3 : 1,
                      child: Text(
                        label,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        textAlign: TextAlign.center,
                        style: TextStyle(
                          fontSize: 11.2 * inv,
                          fontWeight: selected || hovered || important
                              ? FontWeight.w700
                              : FontWeight.w500,
                          color: selected
                              ? scheme.primary
                              : important
                              ? scheme.onSurface
                              : context.nasTextSecondary,
                          shadows: [
                            Shadow(
                              color: style.baseColor.withValues(alpha: 0.95),
                              blurRadius: 3 * inv,
                            ),
                          ],
                        ),
                      ),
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

class _GraphControls extends StatelessWidget {
  const _GraphControls({
    required this.onZoomOut,
    required this.onFit,
    required this.onZoomIn,
  });

  final VoidCallback onZoomOut;
  final VoidCallback onFit;
  final VoidCallback onZoomIn;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final style = context.nasStyle;
    Widget button(IconData icon, String tip, VoidCallback onTap) => IconButton(
      tooltip: tip,
      visualDensity: VisualDensity.compact,
      padding: EdgeInsets.zero,
      constraints: const BoxConstraints.tightFor(width: 30, height: 30),
      iconSize: 17,
      color: scheme.onSurfaceVariant,
      icon: Icon(icon),
      onPressed: onTap,
    );
    return Container(
      decoration: BoxDecoration(
        color: Color.alphaBlend(style.panelColor, style.baseColor),
        borderRadius: BorderRadius.circular(99),
        border: Border.all(color: style.panelBorderColor),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          button(Icons.remove, tr('photo.relations.zoomOut'), onZoomOut),
          button(Icons.fit_screen_outlined, tr('photo.relations.fit'), onFit),
          button(Icons.add, tr('photo.relations.zoomIn'), onZoomIn),
        ],
      ),
    );
  }
}

class _RelationEdgePainter extends CustomPainter {
  _RelationEdgePainter({
    required this.edges,
    required this.positions,
    required this.maxPhotos,
    required this.baseColor,
    required this.accentColor,
    required this.selectedId,
    required this.hoverEdgeKey,
  });

  final List<PhotoRelationEdge> edges;
  final Map<String, Offset> positions;
  final int maxPhotos;
  final Color baseColor;
  final Color accentColor;
  final String? selectedId;
  final String? hoverEdgeKey;

  @override
  void paint(Canvas canvas, Size size) {
    final paint = Paint()
      ..style = PaintingStyle.stroke
      ..strokeCap = StrokeCap.round;
    for (final e in edges) {
      final a = positions[e.a];
      final b = positions[e.b];
      if (a == null || b == null) continue;
      final ratio = maxPhotos == 0
          ? 0.2
          : (e.photos / maxPhotos).clamp(0.0, 1.0);
      final incident =
          selectedId == null || e.a == selectedId || e.b == selectedId;
      final hovered = e.key == hoverEdgeKey;
      if (hovered && incident) {
        paint
          ..color = accentColor.withValues(alpha: 0.95)
          ..strokeWidth = 2.6;
      } else if (selectedId != null && incident) {
        paint
          ..color = accentColor.withValues(alpha: 0.78)
          ..strokeWidth = 1.2 + 2.4 * ratio;
      } else if (selectedId != null) {
        paint
          ..color = baseColor.withValues(alpha: 0.045)
          ..strokeWidth = 0.8;
      } else {
        paint
          ..color = baseColor.withValues(alpha: 0.035 + 0.12 * ratio)
          ..strokeWidth = 0.6 + 0.9 * ratio;
      }
      canvas.drawLine(a, b, paint);
    }
  }

  @override
  bool shouldRepaint(covariant _RelationEdgePainter old) {
    return old.edges != edges ||
        old.positions != positions ||
        old.maxPhotos != maxPhotos ||
        old.baseColor != baseColor ||
        old.accentColor != accentColor ||
        old.selectedId != selectedId ||
        old.hoverEdgeKey != hoverEdgeKey;
  }
}
