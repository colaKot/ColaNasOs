import 'package:material_ui/material_ui.dart';
import 'package:nas_ui/nas_ui.dart';

/// 「当前布局 + 指定风格」的缩略预览：
/// 用真实组件/材质画一张迷你界面，导航骨架按 [layoutId] 的布局画
/// （细轨+二级栏 / 顶部通栏 / 浮层块 / 单列缩进树 / 底部 Dock），
/// 配色与材质取 [styleId] 对应的风格包（用被预览风格自己的黑白语义色渲染）。
class StyleThumb extends StatelessWidget {
  const StyleThumb({
    super.key,
    required this.styleId,
    this.layoutId = NasLayoutRegistry.defaultId,
  });

  final String styleId;
  final String layoutId;

  @override
  Widget build(BuildContext context) {
    final brightness = Theme.of(context).brightness;
    final scheme = Theme.of(context).colorScheme;
    final spec = NasStyleRegistry.resolve(styleId, brightness, scheme);
    final pack = NasStyleRegistry.find(styleId);
    final pal = pack.palette(brightness);
    final solid = Color.alphaBlend(spec.panelColor, spec.baseColor);
    final previewScheme = scheme.copyWith(
      surface: pal.base,
      onSurface: pal.ink,
      onSurfaceVariant: pal.inkMuted,
      surfaceContainer: solid,
      surfaceContainerLow: solid,
      surfaceContainerHigh: solid,
      surfaceContainerHighest: solid,
    );
    final kind = NasLayoutRegistry.kindOf(layoutId);
    return ClipRRect(
      borderRadius: BorderRadius.circular(10),
      child: Theme(
        data: Theme.of(context).copyWith(colorScheme: previewScheme),
        child: NasStyleScope(
          spec: spec,
          child: Builder(
            builder: (context) => Stack(
              fit: StackFit.expand,
              children: [
                spec.background,
                Padding(
                  padding: const EdgeInsets.all(7),
                  child: _LayoutSkeleton(kind: kind, scheme: previewScheme),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _LayoutSkeleton extends StatelessWidget {
  const _LayoutSkeleton({required this.kind, required this.scheme});

  final NasLayoutKind kind;
  final ColorScheme scheme;

  Color get _line => scheme.onSurface.withValues(alpha: 0.22);
  Color get _strong => scheme.onSurface.withValues(alpha: 0.5);
  Color get _panel => scheme.surfaceContainerHighest;
  Color get _primary => scheme.primary;

  Widget _bar({double w = 24, double h = 4, Color? color, double r = 2}) =>
      Container(
        width: w,
        height: h,
        decoration: BoxDecoration(
          color: color ?? _line,
          borderRadius: BorderRadius.circular(r),
        ),
      );

  Widget _panelBox({double? w, double? h, double r = 5, Color? color}) =>
      Container(
        width: w,
        height: h,
        decoration: BoxDecoration(
          color: color ?? _panel,
          borderRadius: BorderRadius.circular(r),
        ),
      );

  Widget _rail({double w = 12}) => Container(
        width: w,
        decoration: BoxDecoration(
          color: _panel,
          borderRadius: BorderRadius.circular(4),
        ),
        child: Column(
          children: [
            const SizedBox(height: 4),
            Container(
              width: 6,
              height: 6,
              decoration: BoxDecoration(
                color: _primary,
                borderRadius: BorderRadius.circular(2),
              ),
            ),
            const SizedBox(height: 4),
            for (var i = 0; i < 4; i++)
              Container(
                width: 5,
                height: 5,
                margin: const EdgeInsets.only(bottom: 3),
                decoration: BoxDecoration(
                  color: i == 0 ? _primary.withValues(alpha: 0.65) : _line,
                  borderRadius: BorderRadius.circular(2),
                ),
              ),
          ],
        ),
      );

  Widget _contentBlock({bool compact = false}) => Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (compact)
            Row(
              children: [_bar(w: 18, h: 5, color: _strong), const Spacer(), _panelBox(w: 20, h: 7, r: 4)],
            )
          else
            _panelBox(w: double.infinity, h: 9, r: 4),
          const SizedBox(height: 5),
          Expanded(
            child: Row(
              children: [
                Expanded(child: _panelBox(r: 4)),
                const SizedBox(width: 4),
                Expanded(child: _panelBox(r: 4)),
              ],
            ),
          ),
        ],
      );

  @override
  Widget build(BuildContext context) {
    switch (kind) {
      case NasLayoutKind.sideDouble:
        return Row(
          children: [
            _rail(),
            const SizedBox(width: 4),
            // 二级左侧快捷栏（5 行，第一行选中）
            SizedBox(
              width: 22,
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  const SizedBox(height: 2),
                  _bar(w: 14, h: 4, color: _strong),
                  const SizedBox(height: 5),
                  for (var i = 0; i < 5; i++)
                    Container(
                      width: 22,
                      height: 6,
                      margin: const EdgeInsets.only(bottom: 3),
                      decoration: BoxDecoration(
                        color: i == 1 ? _primary.withValues(alpha: 0.55) : _line,
                        borderRadius: BorderRadius.circular(2),
                      ),
                    ),
                ],
              ),
            ),
            const SizedBox(width: 4),
            Expanded(child: _contentBlock()),
          ],
        );
      case NasLayoutKind.topBar:
        return Column(
          children: [
            // 顶部通栏：logo + 一级 + 二级胶囊
            Container(
              height: 13,
              padding: const EdgeInsets.symmetric(horizontal: 4),
              decoration: BoxDecoration(
                color: _panel,
                borderRadius: BorderRadius.circular(4),
              ),
              child: Row(
                children: [
                  Container(
                    width: 6,
                    height: 6,
                    decoration: BoxDecoration(
                      color: _primary,
                      borderRadius: BorderRadius.circular(2),
                    ),
                  ),
                  const SizedBox(width: 4),
                  for (var i = 0; i < 4; i++) ...[
                    _bar(w: 6, h: 3, color: _line),
                    const SizedBox(width: 3),
                  ],
                  Container(
                    width: 16,
                    height: 6,
                    decoration: BoxDecoration(
                      color: _primary.withValues(alpha: 0.6),
                      borderRadius: BorderRadius.circular(3),
                    ),
                  ),
                ],
              ),
            ),
            const SizedBox(height: 4),
            Expanded(child: _contentBlock(compact: true)),
          ],
        );
      case NasLayoutKind.sideFlyout:
        return Stack(
          children: [
            Row(
              children: [
                _rail(w: 10),
                const SizedBox(width: 4),
                Expanded(child: _contentBlock()),
              ],
            ),
            // 悬浮二级面板（不占内容宽度，盖在内容上方）
            Positioned(
              left: 16,
              top: 8,
              child: Container(
                width: 34,
                padding: const EdgeInsets.all(4),
                decoration: BoxDecoration(
                  color: Color.alphaBlend(
                    scheme.onSurface.withValues(alpha: 0.08),
                    _panel,
                  ),
                  borderRadius: BorderRadius.circular(5),
                  border: Border.all(color: _line.withValues(alpha: 0.6)),
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    _bar(w: 12, h: 3, color: _strong),
                    const SizedBox(height: 3),
                    for (var i = 0; i < 4; i++)
                      Container(
                        width: 24,
                        height: 4.5,
                        margin: const EdgeInsets.only(bottom: 2.5),
                        decoration: BoxDecoration(
                          color: i == 0 ? _primary.withValues(alpha: 0.6) : _line,
                          borderRadius: BorderRadius.circular(2),
                        ),
                      ),
                  ],
                ),
              ),
            ),
          ],
        );
      case NasLayoutKind.singleSidebar:
        return Row(
          children: [
            // 单列树形侧栏：一级 + 缩进二级
            SizedBox(
              width: 46,
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Row(
                    children: [
                      Container(
                        width: 6,
                        height: 6,
                        decoration: BoxDecoration(
                          color: _primary,
                          borderRadius: BorderRadius.circular(2),
                        ),
                      ),
                      const SizedBox(width: 3),
                      _bar(w: 20, h: 4, color: _strong),
                    ],
                  ),
                  const SizedBox(height: 5),
                  _bar(w: 16, h: 4, color: _strong),
                  const SizedBox(height: 3),
                  for (var i = 0; i < 3; i++)
                    Padding(
                      padding: const EdgeInsets.only(left: 6, bottom: 2.5),
                      child: Container(
                        width: 28,
                        height: 4.5,
                        decoration: BoxDecoration(
                          color: i == 0 ? _primary.withValues(alpha: 0.55) : _line,
                          borderRadius: BorderRadius.circular(2),
                        ),
                      ),
                    ),
                  const SizedBox(height: 2),
                  _bar(w: 18, h: 4, color: _strong),
                  const SizedBox(height: 3),
                  _bar(w: 24, h: 4, color: _line),
                  const SizedBox(height: 3),
                  _bar(w: 20, h: 4, color: _line),
                ],
              ),
            ),
            const SizedBox(width: 5),
            Expanded(child: _contentBlock()),
          ],
        );
      case NasLayoutKind.dock:
        return Stack(
          children: [
            Column(
              children: [
                // 顶部细图标条
                Container(
                  height: 11,
                  padding: const EdgeInsets.symmetric(horizontal: 8),
                  decoration: BoxDecoration(
                    color: _panel,
                    borderRadius: BorderRadius.circular(6),
                  ),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      for (var i = 0; i < 5; i++)
                        Container(
                          width: 5,
                          height: 5,
                          margin: const EdgeInsets.symmetric(horizontal: 2),
                          decoration: BoxDecoration(
                            color: i == 1 ? _primary : _line,
                            borderRadius: BorderRadius.circular(2),
                          ),
                        ),
                    ],
                  ),
                ),
                const SizedBox(height: 4),
                Expanded(child: _contentBlock(compact: true)),
              ],
            ),
            // 底部悬浮 Dock
            Positioned(
              left: 0,
              right: 0,
              bottom: 2,
              child: Center(
                child: Container(
                  padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 3),
                  decoration: BoxDecoration(
                    color: Color.alphaBlend(
                      scheme.onSurface.withValues(alpha: 0.08),
                      _panel,
                    ),
                    borderRadius: BorderRadius.circular(6),
                    border: Border.all(color: _line.withValues(alpha: 0.5)),
                  ),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      for (var i = 0; i < 5; i++)
                        Container(
                          width: 6,
                          height: 6,
                          margin: const EdgeInsets.symmetric(horizontal: 2),
                          decoration: BoxDecoration(
                            color: i == 1 ? _primary : _line,
                            borderRadius: BorderRadius.circular(2),
                          ),
                        ),
                    ],
                  ),
                ),
              ),
            ),
          ],
        );
    }
  }
}