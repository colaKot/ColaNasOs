import 'dart:ui' show lerpDouble;

import 'package:material_ui/material_ui.dart';

/// 图片切换的交叉淡化 + 轻微缩放过渡。
///
/// [switchKey] 变化时触发：旧 child 保留到新 child 入场并自动淡出。
/// 首帧直接显示，不播放动画。
class TvPhotoCrossfade extends StatelessWidget {
  const TvPhotoCrossfade({
    super.key,
    required this.child,
    required this.switchKey,
    this.duration = const Duration(milliseconds: 220),
    this.scaleBegin = 0.985,
  });

  final Widget child;
  final Key switchKey;
  final Duration duration;
  final double scaleBegin;

  @override
  Widget build(BuildContext context) {
    return AnimatedSwitcher(
      duration: duration,
      switchInCurve: Curves.easeOutCubic,
      switchOutCurve: Curves.easeInCubic,
      layoutBuilder: (current, previous) => Stack(
        fit: StackFit.expand,
        alignment: Alignment.center,
        children: [...previous, ?current],
      ),
      transitionBuilder: (child, animation) {
        final curved = CurvedAnimation(
          parent: animation,
          curve: Curves.easeOutCubic,
        );
        return FadeTransition(
          opacity: curved,
          child: ScaleTransition(
            scale: Tween<double>(begin: scaleBegin, end: 1.0).animate(curved),
            child: child,
          ),
        );
      },
      child: KeyedSubtree(key: switchKey, child: child),
    );
  }
}

/// 每张照片停留期间的缓慢推近 / 轻移（Ken Burns）。
///
/// - 控制器按 [duration] 从 0 走到 1，完成时回调一次 [onCompleted]；
/// - [running] 为 false 时停住（暂停），恢复时从停住处继续；
/// - [animate] 为 false 时不做任何 transform，但仍走计时并在完成时回调
///   （屏保关闭 Ken Burns 时仍然按时换图）；
/// - [childKey] 变化时回到动画起点，供换到下一张时重置。
class TvPhotoKenBurns extends StatefulWidget {
  const TvPhotoKenBurns({
    super.key,
    this.childKey,
    required this.child,
    required this.duration,
    required this.running,
    this.animate = true,
    this.variantSeed = 0,
    this.onCompleted,
  });

  final Key? childKey;
  final Widget child;
  final Duration duration;
  final bool running;
  final bool animate;
  final int variantSeed;
  final VoidCallback? onCompleted;

  @override
  State<TvPhotoKenBurns> createState() => _TvPhotoKenBurnsState();
}

class _TvPhotoKenBurnsState extends State<TvPhotoKenBurns>
    with SingleTickerProviderStateMixin {
  late final AnimationController _controller;
  bool _notified = false;

  @override
  void initState() {
    super.initState();
    _controller = AnimationController(vsync: this, duration: widget.duration)
      ..addStatusListener(_onStatus);
    if (widget.running) _controller.forward();
  }

  @override
  void didUpdateWidget(covariant TvPhotoKenBurns oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.duration != oldWidget.duration) {
      _controller.duration = widget.duration;
    }
    if (widget.childKey != oldWidget.childKey) {
      _notified = false;
      _controller.value = 0;
      if (widget.running) {
        _controller.forward();
      } else {
        _controller.stop();
      }
      return;
    }
    if (widget.running != oldWidget.running) {
      if (widget.running) {
        if (!_controller.isAnimating && _controller.value < 1.0) {
          _notified = false;
          _controller.forward();
        }
      } else {
        _controller.stop();
      }
    }
  }

  void _onStatus(AnimationStatus status) {
    if (status == AnimationStatus.completed && !_notified) {
      _notified = true;
      widget.onCompleted?.call();
    }
  }

  // (s0, s1, x0, y0, x1, y1)
  static const List<List<double>> _variants = <List<double>>[
    <double>[1.0, 1.060, 0, 0, -0.008, 0.006],
    <double>[1.0, 1.055, 0, 0, 0.008, -0.005],
    <double>[1.060, 1.0, -0.010, 0.008, 0, 0],
    <double>[1.050, 1.0, 0.010, -0.008, 0, 0],
  ];

  @override
  void dispose() {
    _controller
      ..removeStatusListener(_onStatus)
      ..dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    if (!widget.animate) {
      return ClipRect(child: widget.child);
    }
    final v = _variants[widget.variantSeed & 3];
    return AnimatedBuilder(
      animation: _controller,
      child: widget.child,
      builder: (context, child) {
        final double t = Curves.easeInOutSine.transform(
          _controller.value.clamp(0.0, 1.0),
        );
        final double scale = lerpDouble(v[0], v[1], t)!;
        final double dx = lerpDouble(v[2], v[4], t)!;
        final double dy = lerpDouble(v[3], v[5], t)!;
        return ClipRect(
          child: Transform.scale(
            scale: scale,
            child: FractionalTranslation(
              translation: Offset(dx, dy),
              child: child,
            ),
          ),
        );
      },
    );
  }
}