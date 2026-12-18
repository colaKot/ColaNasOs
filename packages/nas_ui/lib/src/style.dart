import 'package:material_ui/material_ui.dart';

import 'dart:math' as math;
import 'dart:ui' as ui;

import 'tokens.dart';

/// 三套**视觉风格**（X-04 三期）：与「配色」「皮肤」「明暗」正交。
///
/// - 配色决定主色，皮肤决定圆角/密度/投影刻度；
/// - 风格决定**背景、面板材质、选中态与卡片形态**，是「看起来像不像产品」的那一层。
///
/// 页面只通过 `context.nasStyle` 取规格，不直接写死模糊半径或背景色。
enum NasUiStyle {
  /// 极光玻璃（经典）：深色渐变壁纸 + 半透明模糊面板 + 柔和光晕
  aurora,

  /// 卡片白板（经典）：纯色底 + 大圆角卡片 + 彩色图标块（贴近设计稿）
  card,

  /// Fluent 云母（经典）：低饱和底 + Mica 面板 + 细描边 + 左侧强调竖条
  fluent,

  /// 汽水（新默认）：墨蓝黑 / 霜白底 + 大圆角 + 柔和单团光晕
  soda,

  /// 墨白：纸黑 / 米白纸 + 细线 + 编辑感排版
  mono,

  /// 夜航：深空 / 雾白 + 蓝紫光晕 + 磨砂玻璃
  night,

  /// 书卷：暖白纸 / 深纸底 + 墨字 + 细描边，编辑感、安静
  folio,
}

class NasStyleOption {
  const NasStyleOption(this.id, this.label, this.blurb);

  final String id;
  final String label;

  /// 一句话说明，设置页与预览页直接展示
  final String blurb;
}

class NasStyles {
  const NasStyles._();

  static const options = <NasStyleOption>[
    NasStyleOption('aurora', '极光玻璃', '深色渐变壁纸 + 半透明模糊面板，适合影音与相册'),
    NasStyleOption('card', '卡片白板', '纯色底 + 大圆角卡片 + 彩色图标块，信息密度适中'),
    NasStyleOption('fluent', '云母', '低饱和底色 + 细描边 + 强调竖条，最接近桌面系统'),
  ];

  static NasUiStyle parse(String id) => switch (id) {
        'card' => NasUiStyle.card,
        'fluent' => NasUiStyle.fluent,
        'soda' => NasUiStyle.soda,
        'mono' => NasUiStyle.mono,
        'night' => NasUiStyle.night,
        'folio' => NasUiStyle.folio,
        _ => NasUiStyle.aurora,
      };

  static String idOf(NasUiStyle style) => style.name;

  static NasStyleOption optionOf(String id) {
    for (final option in options) {
      if (option.id == id) return option;
    }
    return options.first;
  }

  /// 规格工厂：按风格 × 明暗 × 主色生成 [NasStyleSpec]。
  ///
  /// 用 `ColorScheme` 而不是固定色值，保证 25 套配色都能套同一套材质；
  /// 只有「壁纸光斑」用固定的品牌色（极光用青/紫，云母用中性灰）。
  static NasStyleSpec spec(
          NasUiStyle style, Brightness brightness, ColorScheme scheme) =>
      nasStyleSpec(style, brightness, scheme);
}

/// 一套风格的**具体规格**。所有数值都在这里，组件不要自己算。
class NasStyleSpec {
  const NasStyleSpec({
    required this.style,
    required this.brightness,
    required this.radius,
    required this.panelColor,
    required this.panelBorderColor,
    required this.panelBlur,
    required this.panelShadow,
    required this.navWidth,
    required this.navItemHeight,
    required this.navIndicator,
    required this.navAccentBar,
    required this.contentPadding,
    required this.cardRadius,
    required this.cardShadow,
    required this.background,
    required this.baseColor,
  });

  final NasUiStyle style;
  final Brightness brightness;

  final double radius;
  final Color panelColor;
  final Color panelBorderColor;

  /// 面板背后模糊强度（0 = 不模糊，纯色半透明）
  final double panelBlur;
  final List<BoxShadow> panelShadow;

  final double navWidth;
  final double navItemHeight;

  /// 侧栏选中态：`indicator` 为胶囊填充，`accentBar` 为左侧竖条宽度（0 = 不画）
  final Color navIndicator;
  final double navAccentBar;

  final EdgeInsets contentPadding;
  final double cardRadius;
  final List<BoxShadow> cardShadow;

  /// 背景层（铺满整个 App，页面本身透明）
  final Widget background;

  /// 背景的**基色**（渐变背后那一层纯色）。
  ///
  /// 用途：把半透明的 `panelColor` 合成成不透明的等价色，让卡片 / 弹窗 / 列表底色
  /// 既跟背景同色系、又绝不透明。以前用 `colorScheme.surface` 合成，深色主题下那里
  /// 是纯黑 —— 于是所有卡片都是「黑洞」（2026-11-09 用户反馈）。
  final Color baseColor;

  /// 小面积控件（chip、头像兜底、图标底）用的「亮一档」玻璃色。
  ///
  /// `panelColor` 在深色主题下只有 8% 白，铺在卡片上还行；缩成胶囊或圆形头像后
  /// 面积太小，观感仍是一块黑（2026-11-14 反馈）。这里再叠一档白，让这类控件
  /// 和底层背景明确分层，同时保留玻璃感。
  Color get chipColor => Color.alphaBlend(const Color(0x1AFFFFFF), panelColor);
}

/// 取当前上下文的风格规格；未包裹时退回极光玻璃。
class NasStyleScope extends InheritedWidget {
  const NasStyleScope({super.key, required this.spec, required super.child});

  final NasStyleSpec spec;

  @override
  bool updateShouldNotify(NasStyleScope oldWidget) => oldWidget.spec != spec;
}

extension NasStyleContext on BuildContext {
  NasStyleSpec get nasStyle =>
      dependOnInheritedWidgetOfExactType<NasStyleScope>()?.spec ??
      NasStyles.spec(NasUiStyle.aurora, Theme.of(this).brightness,
          Theme.of(this).colorScheme);
}

/// 规格工厂实现：`NasStyles.spec` 的独立函数体（[NasStyleSpec] 需要先定义）。
NasStyleSpec nasStyleSpec(
    NasUiStyle style, Brightness brightness, ColorScheme scheme) {
  final dark = brightness == Brightness.dark;
  final primary = scheme.primary;

  switch (style) {
    case NasUiStyle.aurora:
      return NasStyleSpec(
        style: style,
        brightness: brightness,
        radius: 20,
        panelColor: dark ? const Color(0x14FFFFFF) : const Color(0xB3FFFFFF),
        panelBorderColor:
            dark ? const Color(0x1FFFFFFF) : const Color(0x14000000),
        panelBlur: dark ? 22 : 16,
        panelShadow: const [
          BoxShadow(
              color: Color(0x33000000), blurRadius: 24, offset: Offset(0, 12)),
        ],
        navWidth: 128,
        navItemHeight: 44,
        navIndicator: primary.withValues(alpha: dark ? 0.22 : 0.14),
        navAccentBar: 0,
        contentPadding: const EdgeInsets.all(NasTokens.spaceLg),
        cardRadius: 18,
        cardShadow: [
          BoxShadow(
              color: primary.withValues(alpha: dark ? 0.18 : 0.10),
              blurRadius: 28,
              offset: const Offset(0, 14)),
        ],
        background: _AuroraBackground(dark: dark, primary: primary),
        baseColor: dark ? const Color(0xFF0A0E17) : const Color(0xFFEEF2FB),
      );
    case NasUiStyle.card:
      return NasStyleSpec(
        style: style,
        brightness: brightness,
        radius: 16,
        panelColor: dark ? const Color(0xFF191E25) : const Color(0xFFFFFFFF),
        panelBorderColor:
            dark ? const Color(0x14FFFFFF) : const Color(0x0F000000),
        panelBlur: 0,
        panelShadow: [
          BoxShadow(
              color: Colors.black.withValues(alpha: dark ? 0.35 : 0.06),
              blurRadius: 18,
              offset: const Offset(0, 8)),
        ],
        navWidth: 128,
        navItemHeight: 42,
        navIndicator: primary.withValues(alpha: dark ? 0.20 : 0.12),
        navAccentBar: 0,
        contentPadding: const EdgeInsets.all(NasTokens.spaceLg),
        cardRadius: 16,
        cardShadow: [
          BoxShadow(
              color: Colors.black.withValues(alpha: dark ? 0.30 : 0.05),
              blurRadius: 16,
              offset: const Offset(0, 6)),
        ],
        background: _FlatBackground(dark: dark, primary: primary),
        baseColor: dark ? const Color(0xFF0E1218) : const Color(0xFFF4F6FA),
      );
    case NasUiStyle.fluent:
      return NasStyleSpec(
        style: style,
        brightness: brightness,
        radius: 8,
        panelColor: dark ? const Color(0xCC1F1F1F) : const Color(0xCCF6F6F6),
        panelBorderColor:
            dark ? const Color(0x1AFFFFFF) : const Color(0x11000000),
        panelBlur: 30,
        panelShadow: [
          BoxShadow(
              color: Colors.black.withValues(alpha: dark ? 0.25 : 0.04),
              blurRadius: 12,
              offset: const Offset(0, 4)),
        ],
        navWidth: 128,
        navItemHeight: 38,
        navIndicator: primary.withValues(alpha: dark ? 0.26 : 0.16),
        navAccentBar: 3,
        contentPadding: const EdgeInsets.all(NasTokens.spaceMd),
        cardRadius: 10,
        cardShadow: [
          BoxShadow(
              color: Colors.black.withValues(alpha: dark ? 0.24 : 0.04),
              blurRadius: 8,
              offset: const Offset(0, 2)),
        ],
        background: _MicaBackground(dark: dark, primary: primary),
        baseColor: dark ? const Color(0xFF1B1B1B) : const Color(0xFFF2F2F2),
      );
    case NasUiStyle.soda:
      // 汽水：年轻圆润，实色浮卡 + 单团柔光（无模糊，性能友好）
      return NasStyleSpec(
        style: style,
        brightness: brightness,
        radius: 20,
        panelColor: dark ? const Color(0xFF151A22) : const Color(0xFFFFFFFF),
        panelBorderColor:
            dark ? const Color(0x1FFFFFFF) : const Color(0x0F000000),
        panelBlur: 0,
        panelShadow: [
          BoxShadow(
              color: Colors.black.withValues(alpha: dark ? 0.34 : 0.06),
              blurRadius: 24,
              offset: const Offset(0, 10)),
        ],
        navWidth: 48,
        navItemHeight: 40,
        navIndicator: primary.withValues(alpha: dark ? 0.24 : 0.14),
        navAccentBar: 0,
        contentPadding: const EdgeInsets.all(20),
        cardRadius: 20,
        cardShadow: [
          BoxShadow(
              color: Colors.black.withValues(alpha: dark ? 0.28 : 0.05),
              blurRadius: 18,
              offset: const Offset(0, 8)),
        ],
        background: _GlowBackground(
          dark: dark,
          primary: primary,
          base: dark ? const Color(0xFF0B0D12) : const Color(0xFFF6F7FB),
          glows: [
            _GlowSpec(const Alignment(-0.9, -0.92), 1.15,
                primary.withValues(alpha: dark ? 0.30 : 0.10)),
            _GlowSpec(const Alignment(0.95, 1.0), 0.95,
                const Color(0xFF06B6D4).withValues(alpha: dark ? 0.12 : 0.06)),
          ],
        ),
        baseColor: dark ? const Color(0xFF0B0D12) : const Color(0xFFF6F7FB),
      );
    case NasUiStyle.mono:
      // 墨白：纸感底色 + 细描边 + 几乎无阴影，靠排版与留白
      return NasStyleSpec(
        style: style,
        brightness: brightness,
        radius: 12,
        panelColor: dark ? const Color(0xFF141416) : const Color(0xFFFAF9F6),
        panelBorderColor:
            dark ? const Color(0x24EBEAE4) : const Color(0x1A141416),
        panelBlur: 0,
        panelShadow: [
          BoxShadow(
              color: Colors.black.withValues(alpha: dark ? 0.22 : 0.04),
              blurRadius: 12,
              offset: const Offset(0, 4)),
        ],
        navWidth: 48,
        navItemHeight: 38,
        navIndicator: primary.withValues(alpha: dark ? 0.22 : 0.12),
        navAccentBar: 0,
        contentPadding: const EdgeInsets.all(20),
        cardRadius: 10,
        cardShadow: [
          BoxShadow(
              color: Colors.black.withValues(alpha: dark ? 0.20 : 0.03),
              blurRadius: 10,
              offset: const Offset(0, 3)),
        ],
        background: _PaperBackground(dark: dark),
        baseColor: dark ? const Color(0xFF0A0A0B) : const Color(0xFFF3F1EC),
      );
    case NasUiStyle.night:
      // 夜航：深空底色 + 蓝紫光晕 + 磨砂玻璃面板
      return NasStyleSpec(
        style: style,
        brightness: brightness,
        radius: 24,
        panelColor: dark ? const Color(0xB3101626) : const Color(0xCCFFFFFF),
        panelBorderColor:
            dark ? const Color(0x26FFFFFF) : const Color(0x14000000),
        panelBlur: dark ? 18 : 14,
        panelShadow: [
          BoxShadow(
              color: Colors.black.withValues(alpha: dark ? 0.38 : 0.06),
              blurRadius: 26,
              offset: const Offset(0, 12)),
        ],
        navWidth: 48,
        navItemHeight: 40,
        navIndicator: primary.withValues(alpha: dark ? 0.28 : 0.14),
        navAccentBar: 0,
        contentPadding: const EdgeInsets.all(20),
        cardRadius: 18,
        cardShadow: [
          BoxShadow(
              color: primary.withValues(alpha: dark ? 0.18 : 0.08),
              blurRadius: 28,
              offset: const Offset(0, 14)),
        ],
        background: _GlowBackground(
          dark: dark,
          primary: primary,
          base: dark ? const Color(0xFF070A12) : const Color(0xFFF4F6FB),
          glows: [
            _GlowSpec(const Alignment(0.75, 0.28), 1.25,
                primary.withValues(alpha: dark ? 0.42 : 0.12)),
            _GlowSpec(const Alignment(-0.95, -0.85), 1.0,
                const Color(0xFF8B5CF6).withValues(alpha: dark ? 0.34 : 0.10)),
            _GlowSpec(const Alignment(0.05, 1.05), 0.9,
                const Color(0xFF22D3EE).withValues(alpha: dark ? 0.18 : 0.06)),
          ],
        ),
        baseColor: dark ? const Color(0xFF070A12) : const Color(0xFFF4F6FB),
      );
    case NasUiStyle.folio:
      // 书卷：暖白纸 / 深纸底，细描边、低阴影、排版主导
      return NasStyleSpec(
        style: style,
        brightness: brightness,
        radius: 12,
        panelColor: dark ? const Color(0xFF1F1E1B) : const Color(0xFFFAF9F6),
        panelBorderColor:
            dark ? const Color(0x26EBEAE4) : const Color(0x1A141416),
        panelBlur: 0,
        panelShadow: [
          BoxShadow(
              color: Colors.black.withValues(alpha: dark ? 0.20 : 0.04),
              blurRadius: 10,
              offset: const Offset(0, 3)),
        ],
        navWidth: 48,
        navItemHeight: 38,
        navIndicator: primary.withValues(alpha: dark ? 0.22 : 0.10),
        navAccentBar: 0,
        contentPadding: const EdgeInsets.all(20),
        cardRadius: 12,
        cardShadow: [
          BoxShadow(
              color: Colors.black.withValues(alpha: dark ? 0.18 : 0.03),
              blurRadius: 8,
              offset: const Offset(0, 2)),
        ],
        background: _FolioBackground(dark: dark),
        baseColor: dark ? const Color(0xFF171614) : const Color(0xFFF4F1EA),
      );
  }
}

/// 书卷：暖白纸 / 深纸底（纯色，无渐变无光效）
class _FolioBackground extends StatelessWidget {
  const _FolioBackground({required this.dark});

  final bool dark;

  @override
  Widget build(BuildContext context) {
    return ColoredBox(
      color: dark ? const Color(0xFF171614) : const Color(0xFFF4F1EA),
      child: const SizedBox.expand(),
    );
  }
}

/// 墨白：纯纸感底色（无渐变、无光效），把注意力留给排版与内容。
class _PaperBackground extends StatelessWidget {
  const _PaperBackground({required this.dark});

  final bool dark;

  @override
  Widget build(BuildContext context) {
    return ColoredBox(
      color: dark ? const Color(0xFF0A0A0B) : const Color(0xFFF3F1EC),
      child: const SizedBox.expand(),
    );
  }
}

/// 一团柔光：中心位置（Alignment）、半径（相对短边）与颜色。
class _GlowSpec {
  const _GlowSpec(this.center, this.radius, this.color);
  final Alignment center;
  final double radius;
  final Color color;
}

/// 通用柔光底图（汽水 / 夜航共用）：单层烘焙位图，避免每帧重跑渐变。
class _GlowBackground extends StatefulWidget {
  const _GlowBackground({
    required this.dark,
    required this.primary,
    required this.base,
    required this.glows,
  });

  final bool dark;
  final Color primary;
  final Color base;
  final List<_GlowSpec> glows;

  @override
  State<_GlowBackground> createState() => _GlowBackgroundState();
}

class _GlowBackgroundState extends State<_GlowBackground> {
  ui.Image? _baked;
  Size _bakedAt = Size.zero;
  bool _baking = false;
  static const double _maxPx = 1920;

  @override
  void didUpdateWidget(covariant _GlowBackground oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.dark != widget.dark ||
        oldWidget.primary != widget.primary ||
        oldWidget.base != widget.base) {
      _bakedAt = Size.zero;
    }
  }

  @override
  void dispose() {
    _baked?.dispose();
    super.dispose();
  }

  Future<void> _bake(Size size, double dpr) async {
    if (_baking || size.isEmpty) return;
    _baking = true;
    ui.Image? img;
    try {
      final scale = math.min(1.0, _maxPx / math.max(1.0, size.width * dpr));
      final w = math.max(1, (size.width * dpr * scale).round());
      final h = math.max(1, (size.height * dpr * scale).round());
      final recorder = ui.PictureRecorder();
      final canvas = Canvas(recorder);
      canvas.scale(w / size.width, h / size.height);
      _paintGlow(canvas, size, widget.base, widget.glows);
      final pic = recorder.endRecording();
      img = await pic.toImage(w, h);
      pic.dispose();
    } catch (_) {
      img = null;
    }
    _baking = false;
    if (!mounted) {
      img?.dispose();
      return;
    }
    if (img == null) return;
    setState(() {
      final old = _baked;
      _baked = img;
      _bakedAt = size;
      if (old != null) {
        Future<void>.delayed(const Duration(seconds: 1), old.dispose);
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    final dpr = MediaQuery.devicePixelRatioOf(context);
    return LayoutBuilder(
      builder: (context, constraints) {
        final size = Size(constraints.maxWidth, constraints.maxHeight);
        final needsBake = _baked == null ||
            (size.width - _bakedAt.width).abs() > 4 ||
            (size.height - _bakedAt.height).abs() > 4;
        if (needsBake && !_baking) {
          WidgetsBinding.instance.addPostFrameCallback((_) => _bake(size, dpr));
        }
        final img = _baked;
        if (img == null) {
          return CustomPaint(
            painter: _GlowPainter(
                base: widget.base, glows: widget.glows),
            size: Size.infinite,
          );
        }
        return RawImage(
          image: img,
          fit: BoxFit.fill,
          filterQuality: FilterQuality.low,
        );
      },
    );
  }
}

void _paintGlow(Canvas canvas, Size size, Color base, List<_GlowSpec> glows) {
  final rect = Offset.zero & size;
  canvas.drawRect(rect, Paint()..color = base);
  for (final g in glows) {
    canvas.drawRect(
      rect,
      Paint()
        ..shader = RadialGradient(
          center: g.center,
          radius: g.radius,
          colors: [g.color, base.withValues(alpha: 0)],
        ).createShader(rect),
    );
  }
}

class _GlowPainter extends CustomPainter {
  const _GlowPainter({required this.base, required this.glows});
  final Color base;
  final List<_GlowSpec> glows;

  @override
  void paint(Canvas canvas, Size size) => _paintGlow(canvas, size, base, glows);

  @override
  bool shouldRepaint(_GlowPainter old) =>
      old.base != base || old.glows != glows;
}

/// 极光：深底 + 三团光斑 + 轻微暗角
///
/// **性能**：3 层全屏 `RadialGradient` 每帧重算非常贵。实测（AMD 780M、
/// 2560×1369、60Hz）：同样是满屏动画的自绘 UI，纯色底 raster 0.9ms，
/// 换成这 3 层渐变后 20.4ms —— 一帧就吃掉 60Hz 预算的三分之一；
/// 再叠加页面内容（图片、阴影、毛玻璃）后实测 40~60ms（约 16fps）。
///
/// 关键点：`RepaintBoundary` 只省「构建/记录绘制命令」，**不省光栅化** ——
/// 每帧仍然要把渐变 shader 重跑一遍。所以这里在尺寸/配色变化时把渐变
/// **烘焙成一张位图**（半分辨率，渐变很平滑，看不出差别），之后每帧只剩
/// 一次纹理拷贝：同条件实测 raster p50 降到 1.0ms（约 1/20）。
class _AuroraBackground extends StatefulWidget {
  const _AuroraBackground({required this.dark, required this.primary});

  final bool dark;
  final Color primary;

  @override
  State<_AuroraBackground> createState() => _AuroraBackgroundState();
}

class _AuroraBackgroundState extends State<_AuroraBackground> {
  /// 烘焙后的位图；null 时退回实时渐变（首帧几毫秒，肉眼无感）
  ui.Image? _baked;
  Size _bakedAt = Size.zero;
  bool _baking = false;

  /// 烘焙分辨率上限：渐变是超平滑的低频画面，半分辨率足够
  static const double _maxPx = 1920;

  @override
  void didUpdateWidget(covariant _AuroraBackground oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.dark != widget.dark || oldWidget.primary != widget.primary) {
      _bakedAt = Size.zero; // 明暗/主色变了，下一帧重新烘焙
    }
  }

  @override
  void dispose() {
    _baked?.dispose();
    super.dispose();
  }

  Future<void> _bake(Size size, double dpr) async {
    if (_baking || size.isEmpty) return;
    _baking = true;
    ui.Image? img;
    try {
      final scale = math.min(1.0, _maxPx / math.max(1.0, size.width * dpr));
      final w = math.max(1, (size.width * dpr * scale).round());
      final h = math.max(1, (size.height * dpr * scale).round());
      final recorder = ui.PictureRecorder();
      final canvas = Canvas(recorder);
      canvas.scale(w / size.width, h / size.height);
      _paintAurora(canvas, size, widget.dark, widget.primary);
      final pic = recorder.endRecording();
      img = await pic.toImage(w, h);
      pic.dispose();
    } catch (_) {
      img = null;
    }
    _baking = false;
    if (!mounted) {
      img?.dispose();
      return;
    }
    if (img == null) return;
    setState(() {
      final old = _baked;
      _baked = img;
      _bakedAt = size;
      // 旧图延迟释放：这一帧的图层树可能还引用着它
      if (old != null) {
        Future<void>.delayed(const Duration(seconds: 1), old.dispose);
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    final dpr = MediaQuery.devicePixelRatioOf(context);
    return LayoutBuilder(
      builder: (context, constraints) {
        final size = Size(constraints.maxWidth, constraints.maxHeight);
        final needsBake = _baked == null ||
            (size.width - _bakedAt.width).abs() > 4 ||
            (size.height - _bakedAt.height).abs() > 4;
        if (needsBake && !_baking) {
          WidgetsBinding.instance.addPostFrameCallback((_) => _bake(size, dpr));
        }
        final img = _baked;
        if (img == null) {
          // 首帧兜底：直接画渐变（只发生一次）
          return CustomPaint(
            painter: _AuroraPainter(
              dark: widget.dark,
              primary: widget.primary,
            ),
            size: Size.infinite,
          );
        }
        return RawImage(
          image: img,
          fit: BoxFit.fill,
          filterQuality: FilterQuality.low,
        );
      },
    );
  }
}

void _paintAurora(Canvas canvas, Size size, bool dark, Color primary) {
  final base = dark ? const Color(0xFF0A0E17) : const Color(0xFFEEF2FB);
  final rect = Offset.zero & size;
  canvas.drawRect(rect, Paint()..color = base);

  void radial(Alignment center, double radius, Color color) {
    canvas.drawRect(
      rect,
      Paint()
        ..shader = RadialGradient(
          center: center,
          radius: radius,
          colors: [color, base.withValues(alpha: 0)],
        ).createShader(rect),
    );
  }

  radial(const Alignment(-0.95, -0.9), 1.1,
      primary.withValues(alpha: dark ? 0.55 : 0.35));
  radial(const Alignment(0.95, -0.6), 0.95,
      const Color(0xFF8B5CF6).withValues(alpha: dark ? 0.40 : 0.28));
  radial(const Alignment(-0.3, 1.1), 1.0,
      const Color(0xFF06B6D4).withValues(alpha: dark ? 0.32 : 0.22));
}

class _AuroraPainter extends CustomPainter {
  const _AuroraPainter({required this.dark, required this.primary});

  final bool dark;
  final Color primary;

  @override
  void paint(Canvas canvas, Size size) =>
      _paintAurora(canvas, size, dark, primary);

  @override
  bool shouldRepaint(_AuroraPainter old) =>
      old.dark != dark || old.primary != primary;
}

/// 卡片白板：纯色底 + 顶部一条极淡的主色渐变，避免大面积死板
class _FlatBackground extends StatelessWidget {
  const _FlatBackground({required this.dark, required this.primary});

  final bool dark;
  final Color primary;

  @override
  Widget build(BuildContext context) {
    return DecoratedBox(
      decoration: BoxDecoration(
        color: dark ? const Color(0xFF0E1218) : const Color(0xFFF4F6FA),
        gradient: LinearGradient(
          begin: Alignment.topCenter,
          end: Alignment.bottomCenter,
          colors: [
            primary.withValues(alpha: dark ? 0.14 : 0.08),
            (dark ? const Color(0xFF0E1218) : const Color(0xFFF4F6FA))
                .withValues(alpha: 0),
          ],
        ),
      ),
    );
  }
}

/// 云母：中性底色 + 斜向细纹（用极淡的线性渐变模拟，不引入位图）
class _MicaBackground extends StatelessWidget {
  const _MicaBackground({required this.dark, required this.primary});

  final bool dark;
  final Color primary;

  @override
  Widget build(BuildContext context) {
    return DecoratedBox(
      decoration: BoxDecoration(
        color: dark ? const Color(0xFF1B1B1B) : const Color(0xFFF2F2F2),
        gradient: LinearGradient(
          begin: Alignment.topLeft,
          end: Alignment.bottomRight,
          colors: [
            primary.withValues(alpha: dark ? 0.10 : 0.06),
            Colors.transparent,
            primary.withValues(alpha: dark ? 0.05 : 0.03),
          ],
          stops: const [0, 0.55, 1],
        ),
      ),
    );
  }
}
