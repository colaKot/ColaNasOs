import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';

/// 人物关系里的一位人物（来自 /photo/faces/relations 的 nodes）。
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

/// 以某个人为中心时，他的一位同框对象及同框张数。
class PhotoRelationNeighbor {
  const PhotoRelationNeighbor({required this.node, required this.photos});

  final PhotoRelationNode node;
  final int photos;
}

/// 取某个人的全部同框对象：按同框张数从高到低，一人只保留最重的一条边。
List<PhotoRelationNeighbor> relationNeighborsOf({
  required String centerId,
  required List<PhotoRelationEdge> edges,
  required PhotoRelationNode? Function(String id) nodeOf,
}) {
  final bestPhotos = <String, int>{};
  for (final e in edges) {
    String? other;
    if (e.a == centerId) other = e.b;
    if (e.b == centerId) other = e.a;
    if (other == null || other == centerId) continue;
    final prev = bestPhotos[other] ?? 0;
    if (e.photos > prev) bestPhotos[other] = e.photos;
  }
  final rows = <PhotoRelationNeighbor>[];
  for (final entry in bestPhotos.entries) {
    final node = nodeOf(entry.key);
    if (node == null) continue;
    rows.add(PhotoRelationNeighbor(node: node, photos: entry.value));
  }
  rows.sort((x, y) {
    final c = y.photos.compareTo(x.photos);
    if (c != 0) return c;
    final an = x.node.name.trim().isNotEmpty ? 0 : 1;
    final bn = y.node.name.trim().isNotEmpty ? 0 : 1;
    if (an != bn) return an.compareTo(bn);
    final ca = x.node.id.compareTo(y.node.id);
    return ca;
  });
  return rows;
}

/// 默认关系中心：同框证据总张数最高的人；同分时已命名的人优先。
String? defaultRelationCenterId({
  required List<PhotoRelationNode> nodes,
  required List<PhotoRelationEdge> edges,
}) {
  if (nodes.isEmpty) return null;
  final score = <String, int>{};
  final byId = {for (final n in nodes) n.id: n};
  for (final e in edges) {
    if (!byId.containsKey(e.a) || !byId.containsKey(e.b)) continue;
    score[e.a] = (score[e.a] ?? 0) + e.photos;
    score[e.b] = (score[e.b] ?? 0) + e.photos;
  }
  final ranked = [...nodes]..sort((a, b) {
    final sc = (score[b.id] ?? 0).compareTo(score[a.id] ?? 0);
    if (sc != 0) return sc;
    final an = a.name.trim().isNotEmpty ? 0 : 1;
    final bn = b.name.trim().isNotEmpty ? 0 : 1;
    if (an != bn) return an.compareTo(bn);
    final sz = b.size.compareTo(a.size);
    if (sz != 0) return sz;
    return a.id.compareTo(b.id);
  });
  return ranked.first.id;
}

/// 以一个人为中心的「关系圈」。
///
/// 414 人 / 2475 条边画成全局力导向图必然糊成一团毛线球；
/// 这里只画当前中心 + 同框最紧密的几位（最多 8 位，全屏最多 16 位），
/// 每人独立一行、互不遮挡，其余同框对象在下方完整列表和「只看 TA 的关系」里查看。
class PhotoFaceRelationFocusChart extends StatefulWidget {
  const PhotoFaceRelationFocusChart({
    super.key,
    required this.center,
    required this.neighbors,
    required this.labelOf,
    required this.onNeighborTap,
    this.onCenterTap,
    this.dense = false,
    this.maxRows,
  });

  final PhotoRelationNode center;

  /// 已经按同框张数排好序的全部同框对象。
  final List<PhotoRelationNeighbor> neighbors;
  final String Function(PhotoRelationNode node) labelOf;
  final ValueChanged<PhotoRelationNode> onNeighborTap;
  final ValueChanged<PhotoRelationNode>? onCenterTap;

  /// 全屏时使用大画布，最多每侧 8 行（共 16 位）。
  final bool dense;
  final int? maxRows;

  @override
  State<PhotoFaceRelationFocusChart> createState() =>
      _PhotoFaceRelationFocusChartState();
}

class _PhotoFaceRelationFocusChartState
    extends State<PhotoFaceRelationFocusChart> {
  String? _hoverId;

  int _rowsCap(Size size) {
    if (widget.maxRows != null) return widget.maxRows!;
    if (widget.dense) {
      return ((size.height - 78) / 56).floor().clamp(3, 8);
    }
    if (size.height >= 330) return 4;
    if (size.height >= 265) return 3;
    return 2;
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final style = context.nasStyle;
    final panel = Color.alphaBlend(style.panelColor, style.baseColor);
    return LayoutBuilder(
      builder: (context, c) {
        final w = c.maxWidth;
        final h = c.maxHeight;
        final compact = w < 430 && !widget.dense;
        final rowsCap = _rowsCap(Size(w, h));
        final maxShown = rowsCap * 2;
        final shown = widget.neighbors.take(maxShown).toList(growable: false);
        final leftItems = <PhotoRelationNeighbor>[];
        final rightItems = <PhotoRelationNeighbor>[];
        for (var i = 0; i < shown.length; i += 1) {
          if (i.isEven) {
            leftItems.add(shown[i]);
          } else {
            rightItems.add(shown[i]);
          }
        }

        final centerSize = widget.dense ? 82.0 : (compact ? 54.0 : 66.0);
        final sideWidth = widget.dense
            ? math.min(230.0, (w - centerSize - 80) / 2)
            : math.min(
                compact ? 132.0 : 170.0,
                math.max(96.0, (w - centerSize - 44) / 2),
              );
        final centerX = w / 2;
        final centerY = h / 2 - (widget.dense ? 6 : 4);
        final maxRows = math.max(leftItems.length, rightItems.length);
        final rowGap = maxRows <= 1
            ? 0.0
            : math.min(
                widget.dense ? 64.0 : 60.0,
                math.max(44.0, (h - 64 - 48) / (maxRows - 1)),
              );
        final maxPhotos = shown.isEmpty
            ? 1
            : shown.map((n) => n.photos).reduce(math.max);

        Offset itemCenter(int row, int count, bool left) {
          final y = centerY + (row - (count - 1) / 2) * rowGap;
          final x = left ? 12 + 17.0 : w - 12 - 17.0;
          return Offset(x, y);
        }

        final lines = <_FocusLine>[];
        for (var i = 0; i < leftItems.length; i += 1) {
          lines.add(
            _FocusLine(
              end: itemCenter(i, leftItems.length, true),
              photos: leftItems[i].photos,
              hovered: _hoverId == leftItems[i].node.id,
            ),
          );
        }
        for (var i = 0; i < rightItems.length; i += 1) {
          lines.add(
            _FocusLine(
              end: itemCenter(i, rightItems.length, false),
              photos: rightItems[i].photos,
              hovered: _hoverId == rightItems[i].node.id,
            ),
          );
        }

        Widget neighborAt(
          PhotoRelationNeighbor item,
          int row,
          int count,
          bool left,
        ) {
          final pos = itemCenter(row, count, left);
          return Positioned(
            left: left ? 10 : w - sideWidth - 10,
            top: pos.dy - 24,
            width: sideWidth,
            height: 48,
            child: _NeighborRow(
              neighbor: item,
              left: left,
              label: widget.labelOf(item.node),
              photosLabel: tr('photo.relations.photos', {
                'count': '${item.photos}',
              }),
              onEnter: () => setState(() => _hoverId = item.node.id),
              onExit: () {
                if (_hoverId == item.node.id) {
                  setState(() => _hoverId = null);
                }
              },
              onTap: () => widget.onNeighborTap(item.node),
            ),
          );
        }

        final remaining = widget.neighbors.length - shown.length;
        final moreText = widget.neighbors.isEmpty
            ? tr('photo.relations.noEdges')
            : remaining > 0
            ? tr(
                widget.dense
                    ? 'photo.relations.focusMoreFull'
                    : 'photo.relations.focusMore',
                {'shown': '${shown.length}', 'rest': '$remaining'},
              )
            : tr('photo.relations.focusAll', {
                'count': '${widget.neighbors.length}',
              });

        return Stack(
          clipBehavior: Clip.hardEdge,
          children: [
            Positioned.fill(
              child: CustomPaint(
                painter: _FocusLinesPainter(
                  center: Offset(centerX, centerY),
                  lines: lines,
                  maxPhotos: maxPhotos,
                  color: scheme.primary,
                ),
              ),
            ),
            Positioned(
              left: centerX - 95,
              top: centerY - centerSize / 2 - (widget.dense ? 8 : 6),
              width: 190,
              child: Column(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Tooltip(
                    message: tr('photo.relations.openPerson'),
                    child: MouseRegion(
                      cursor: widget.onCenterTap == null
                          ? MouseCursor.defer
                          : SystemMouseCursors.click,
                      child: GestureDetector(
                        behavior: HitTestBehavior.opaque,
                        onTap: widget.onCenterTap == null
                            ? null
                            : () => widget.onCenterTap!(widget.center),
                        child: Container(
                          padding: const EdgeInsets.all(5),
                          decoration: BoxDecoration(
                            shape: BoxShape.circle,
                            color: scheme.primary.withValues(alpha: 0.10),
                          ),
                          child: Container(
                            width: centerSize,
                            height: centerSize,
                            decoration: BoxDecoration(
                              shape: BoxShape.circle,
                              color: panel,
                              border: Border.all(color: panel, width: 3),
                              boxShadow: [
                                BoxShadow(
                                  color: scheme.shadow.withValues(alpha: 0.16),
                                  blurRadius: 12,
                                  offset: const Offset(0, 3),
                                ),
                              ],
                            ),
                            child: ClipOval(
                              child: _FaceAvatar(node: widget.center),
                            ),
                          ),
                        ),
                      ),
                    ),
                  ),
                  const SizedBox(height: 6),
                  Text(
                    widget.labelOf(widget.center),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    textAlign: TextAlign.center,
                    style: TextStyle(
                      fontSize: widget.dense ? 15 : 13.5,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                  const SizedBox(height: 1),
                  Text(
                    tr('photo.relations.neighbors', {
                      'count': '${widget.neighbors.length}',
                    }),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    textAlign: TextAlign.center,
                    style: TextStyle(
                      fontSize: NasTokens.fontMicro,
                      color: context.nasTextSecondary,
                    ),
                  ),
                ],
              ),
            ),
            for (var i = 0; i < leftItems.length; i += 1)
              neighborAt(leftItems[i], i, leftItems.length, true),
            for (var i = 0; i < rightItems.length; i += 1)
              neighborAt(rightItems[i], i, rightItems.length, false),
            Positioned(
              left: 10,
              top: 6,
              child: IgnorePointer(
                child: Text(
                  tr('photo.relations.focusHint'),
                  style: TextStyle(
                    fontSize: 10.5,
                    color: context.nasTextSecondary,
                  ),
                ),
              ),
            ),
            Positioned(
              left: 8,
              right: 8,
              bottom: 6,
              child: IgnorePointer(
                child: Text(
                  moreText,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  textAlign: TextAlign.center,
                  style: TextStyle(
                    fontSize: 10.5,
                    color: context.nasTextSecondary,
                  ),
                ),
              ),
            ),
          ],
        );
      },
    );
  }
}

class _NeighborRow extends StatelessWidget {
  const _NeighborRow({
    required this.neighbor,
    required this.left,
    required this.label,
    required this.photosLabel,
    required this.onEnter,
    required this.onExit,
    required this.onTap,
  });

  final PhotoRelationNeighbor neighbor;
  final bool left;
  final String label;
  final String photosLabel;
  final VoidCallback onEnter;
  final VoidCallback onExit;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final style = context.nasStyle;
    final avatar = Container(
      width: 34,
      height: 34,
      decoration: BoxDecoration(
        shape: BoxShape.circle,
        color: Color.alphaBlend(style.panelColor, style.baseColor),
        border: Border.all(color: style.panelBorderColor),
      ),
      padding: const EdgeInsets.all(1.5),
      child: ClipOval(child: _FaceAvatar(node: neighbor.node)),
    );
    final text = Expanded(
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: left
            ? CrossAxisAlignment.start
            : CrossAxisAlignment.end,
        children: [
          Text(
            label,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            textAlign: left ? TextAlign.left : TextAlign.right,
            style: const TextStyle(
              fontSize: 12.5,
              fontWeight: FontWeight.w600,
            ),
          ),
          const SizedBox(height: 1),
          Text(
            photosLabel,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            textAlign: left ? TextAlign.left : TextAlign.right,
            style: TextStyle(fontSize: 10.5, color: context.nasTextSecondary),
          ),
        ],
      ),
    );
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      onEnter: (_) => onEnter(),
      onExit: (_) => onExit(),
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: onTap,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 4),
          child: Row(
            children: left
                ? [avatar, const SizedBox(width: 7), text]
                : [text, const SizedBox(width: 7), avatar],
          ),
        ),
      ),
    );
  }
}

class _FaceAvatar extends StatelessWidget {
  const _FaceAvatar({required this.node});

  final PhotoRelationNode node;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final faceId = node.faceId;
    if (faceId == null || faceId.isEmpty) {
      return ColoredBox(
        color: scheme.surfaceContainerHighest,
        child: Icon(
          Icons.person_outline,
          size: 18,
          color: scheme.onSurfaceVariant,
        ),
      );
    }
    return NasCoverImage(
      url:
          '${ApiSession.instance.baseUrl}/api/v1/photo/face/image'
          '?id=${Uri.encodeComponent(faceId)}&size=160',
      headers: ApiSession.instance.authHeaders,
      cacheWidth: 128,
      icon: Icons.person_outline,
      borderRadius: 99,
    );
  }
}

class _FocusLine {
  const _FocusLine({
    required this.end,
    required this.photos,
    required this.hovered,
  });

  final Offset end;
  final int photos;
  final bool hovered;
}

class _FocusLinesPainter extends CustomPainter {
  _FocusLinesPainter({
    required this.center,
    required this.lines,
    required this.maxPhotos,
    required this.color,
  });

  final Offset center;
  final List<_FocusLine> lines;
  final int maxPhotos;
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    final paint = Paint()
      ..style = PaintingStyle.stroke
      ..strokeCap = StrokeCap.round;
    for (final line in lines) {
      final ratio = maxPhotos <= 0
          ? 0.2
          : (line.photos / maxPhotos).clamp(0.0, 1.0);
      paint
        ..color = color.withValues(
          alpha: line.hovered ? 0.72 : 0.13 + 0.34 * ratio,
        )
        ..strokeWidth = line.hovered ? 2.2 + 1.4 * ratio : 0.8 + 2.0 * ratio;
      final end = line.end;
      final c1 = Offset(center.dx + (end.dx - center.dx) * 0.35, center.dy);
      final c2 = Offset(end.dx, end.dy + (center.dy - end.dy) * 0.12);
      final path = Path()
        ..moveTo(center.dx, center.dy)
        ..cubicTo(c1.dx, c1.dy, c2.dx, c2.dy, end.dx, end.dy);
      canvas.drawPath(path, paint);
    }
  }

  @override
  bool shouldRepaint(covariant _FocusLinesPainter old) {
    return old.center != center ||
        old.maxPhotos != maxPhotos ||
        old.color != color ||
        old.lines.length != lines.length ||
        old.lines.asMap().entries.any(
          (e) => e.value.end != lines[e.key].end,
        ) ||
        old.lines.asMap().entries.any(
          (e) =>
              e.value.photos != lines[e.key].photos ||
              e.value.hovered != lines[e.key].hovered,
        );
  }
}