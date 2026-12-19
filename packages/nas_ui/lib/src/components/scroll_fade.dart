import 'package:material_ui/material_ui.dart';

/// 横向可滚动的“还有内容”提示容器。
///
/// 背景：`SingleChildScrollView(horizontal)` 在桌面上没有滚动条、没有渐隐、
/// 没有箭头，屏幕外的条目（相册 24 个二级项、发现页 14 个筛选 chip、下载页 3 个
/// 状态 chip）**看起来就是被裁掉了**（2026-12-18 实测）。
///
/// 这里统一补上：两端渐隐 + 可点箭头，滚动到端点时对应提示自动消失。
/// 不改变子树的构建方式（所有条目仍在语义树里，导航遍历测试不受影响）。
class NasScrollFade extends StatefulWidget {
  const NasScrollFade({
    super.key,
    required this.child,
    this.padding = EdgeInsets.zero,
    this.fadeWidth = 24,
    this.arrows = true,
    this.arrowInset = 2,
  });

  /// 一般传一个 `Row(mainAxisSize: MainAxisSize.min, ...)`
  final Widget child;
  final EdgeInsetsGeometry padding;
  final double fadeWidth;

  /// 是否显示左右箭头（小屏或极窄容器可以关掉）
  final bool arrows;
  final double arrowInset;

  @override
  State<NasScrollFade> createState() => _NasScrollFadeState();
}

class _NasScrollFadeState extends State<NasScrollFade> {
  final ScrollController _controller = ScrollController();
  bool _canLeft = false;
  bool _canRight = false;

  @override
  void initState() {
    super.initState();
    _controller.addListener(_sync);
    WidgetsBinding.instance.addPostFrameCallback((_) => _sync());
  }

  @override
  void dispose() {
    _controller.removeListener(_sync);
    _controller.dispose();
    super.dispose();
  }

  void _sync() {
    if (!mounted || !_controller.hasClients) return;
    final pos = _controller.position;
    final canLeft = pos.pixels > pos.minScrollExtent + 0.5;
    final canRight = pos.pixels < pos.maxScrollExtent - 0.5;
    if (canLeft == _canLeft && canRight == _canRight) return;
    setState(() {
      _canLeft = canLeft;
      _canRight = canRight;
    });
  }

  void _nudge(double dx) {
    if (!_controller.hasClients) return;
    final target = (_controller.offset + dx).clamp(
        _controller.position.minScrollExtent,
        _controller.position.maxScrollExtent);
    _controller.animateTo(target,
        duration: const Duration(milliseconds: 180), curve: Curves.easeOut);
  }

  @override
  Widget build(BuildContext context) {
    final scroller = ScrollConfiguration(
      behavior: ScrollConfiguration.of(context).copyWith(scrollbars: false),
      child: SingleChildScrollView(
        controller: _controller,
        scrollDirection: Axis.horizontal,
        padding: widget.padding,
        child: widget.child,
      ),
    );
    return LayoutBuilder(
      builder: (context, constraints) {
        // 首帧后才知道是否真的溢出（maxScrollExtent），这里用 postFrame 再同步一次
        WidgetsBinding.instance.addPostFrameCallback((_) => _sync());
        final overflowing = _canLeft || _canRight;
        final fade = widget.fadeWidth;
        final width = constraints.maxWidth;
        final showFade = overflowing && width.isFinite && width > fade * 3;
        // 给箭头留出「走廊」，避免箭头压住最后一个条目（648 宽下曾盖住「每日一帧」）
        final gutter =
            widget.arrows && width.isFinite && width > 260 ? 24.0 : 0.0;
        return Stack(
          alignment: Alignment.centerLeft,
          children: [
            Padding(
              padding: EdgeInsets.symmetric(horizontal: gutter),
              child: showFade
                  ? ShaderMask(
                      blendMode: BlendMode.dstIn,
                      shaderCallback: (rect) => LinearGradient(
                        colors: [
                          if (_canLeft) Colors.transparent else Colors.black,
                          Colors.black,
                          Colors.black,
                          if (_canRight) Colors.transparent else Colors.black,
                        ],
                        stops: const [0, 0.06, 0.94, 1],
                      ).createShader(rect),
                      child: scroller,
                    )
                  : scroller,
            ),
            if (overflowing && widget.arrows && width.isFinite) ...[
              if (_canLeft)
                _FadeArrow(
                  icon: Icons.chevron_left,
                  alignment: Alignment.centerLeft,
                  inset: widget.arrowInset,
                  onTap: () => _nudge(-220),
                ),
              if (_canRight)
                _FadeArrow(
                  icon: Icons.chevron_right,
                  alignment: Alignment.centerRight,
                  inset: widget.arrowInset,
                  onTap: () => _nudge(220),
                ),
            ],
          ],
        );
      },
    );
  }
}

class _FadeArrow extends StatelessWidget {
  const _FadeArrow({
    required this.icon,
    required this.alignment,
    required this.inset,
    required this.onTap,
  });

  final IconData icon;
  final Alignment alignment;
  final double inset;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Align(
      alignment: alignment,
      child: Padding(
        padding: EdgeInsets.only(
          left: alignment == Alignment.centerLeft ? inset : 0,
          right: alignment == Alignment.centerRight ? inset : 0,
        ),
        child: Material(
          color: scheme.surface,
          elevation: 2,
          shape: const CircleBorder(),
          child: InkWell(
            customBorder: const CircleBorder(),
            onTap: onTap,
            child: Padding(
              padding: const EdgeInsets.all(3),
              child: Icon(
                icon,
                size: 16,
                color: scheme.onSurface.withValues(alpha: 0.7),
              ),
            ),
          ),
        ),
      ),
    );
  }
}
