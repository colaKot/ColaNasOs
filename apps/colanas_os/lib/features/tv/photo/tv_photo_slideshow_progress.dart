import 'package:material_ui/material_ui.dart';

/// 查看器幻灯片顶部进度条（不可聚焦）。
///
/// - `total <= segmentedMax`：每张一段，已播满段、当前段按 [progress] 填充、后续段暗；
/// - `total > segmentedMax`：单条进度 `(index + progress) / total`，避免几百段挤成细线。
class TvSlideshowProgress extends StatelessWidget {
  const TvSlideshowProgress({
    super.key,
    required this.index,
    required this.total,
    required this.progress,
    this.segmentedMax = 24,
  });

  final int index;
  final int total;
  final Animation<double> progress;
  final int segmentedMax;

  @override
  Widget build(BuildContext context) {
    if (total <= 0) return const SizedBox.shrink();
    final int safeIndex = index.clamp(0, total - 1);
    final bool segmented = total <= segmentedMax;
    return Semantics(
      label: '幻灯片进度 ${safeIndex + 1}/$total',
      child: SizedBox(
        height: 4,
        child: AnimatedBuilder(
          animation: progress,
          builder: (context, _) {
            final double p = progress.value.clamp(0.0, 1.0);
            if (segmented) {
              final children = <Widget>[];
              for (var i = 0; i < total; i += 1) {
                if (i > 0) children.add(const SizedBox(width: 3));
                final double factor = i < safeIndex
                    ? 1.0
                    : (i == safeIndex ? p : 0.0);
                children.add(
                  Expanded(
                    child: ClipRRect(
                      borderRadius: BorderRadius.circular(2),
                      child: Stack(
                        fit: StackFit.expand,
                        children: [
                          ColoredBox(
                            color: Colors.white.withValues(alpha: 0.30),
                          ),
                          Align(
                            alignment: Alignment.centerLeft,
                            child: FractionallySizedBox(
                              widthFactor: factor.clamp(0.0, 1.0),
                              heightFactor: 1,
                              child: ColoredBox(
                                color: Colors.white.withValues(alpha: 0.92),
                              ),
                            ),
                          ),
                        ],
                      ),
                    ),
                  ),
                );
              }
              return Row(children: children);
            }
            final double factor =
                ((safeIndex + p) / total).clamp(0.0, 1.0);
            return ClipRRect(
              borderRadius: BorderRadius.circular(2),
              child: Stack(
                fit: StackFit.expand,
                children: [
                  ColoredBox(color: Colors.white.withValues(alpha: 0.24)),
                  Align(
                    alignment: Alignment.centerLeft,
                    child: FractionallySizedBox(
                      widthFactor: factor,
                      heightFactor: 1,
                      child: ColoredBox(
                        color: Colors.white.withValues(alpha: 0.92),
                      ),
                    ),
                  ),
                ],
              ),
            );
          },
        ),
      ),
    );
  }
}