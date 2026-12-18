import 'package:material_ui/material_ui.dart';

import 'style.dart';

/// 一套风格的**配色语义**（黑底 / 白底各一份）。
///
/// 页面永远不直接取这里的值 —— 它们由 `NasTheme.styled` 写进 `ColorScheme`，
/// 页面照旧用 `context.nas*` / `Theme.of(context).colorScheme`，
/// 这样切换风格时全站自动跟着变。
class NasPalette {
  const NasPalette({
    required this.base,
    required this.panel,
    required this.panelBorder,
    required this.ink,
    required this.inkMuted,
  });

  /// 页面底色（也是 `ColorScheme.surface`）
  final Color base;

  /// 卡片 / 面板色（与 [NasStyleSpec.panelColor] 同值，便于风格卡预览）
  final Color panel;

  final Color panelBorder;

  /// 主文字色（`ColorScheme.onSurface`）
  final Color ink;

  /// 次要文字色（`ColorScheme.onSurfaceVariant`）
  final Color inkMuted;
}

/// 一套 UI 风格的完整声明：**一套风格 = 一个 [NasStylePack]**。
///
/// 新增一套风格的步骤见 `docs/design/ui-style-packs.md`：
///   1. 在 `style.dart` 的 `nasStyleSpec` 里补一个 `NasUiStyle` 分支（形状 / 材质 / 背景）；
///   2. 在下面 [NasStyleRegistry.packs] 里登记一个 `NasStylePack`（id / 名称键 / 黑白两套语义色）；
///   3. 在 `contracts/i18n.json` 与 `messages/*.json` 补 `style.<id>` 和 `style.<id>.desc`，跑 `npm run gen:i18n`。
///
/// 设置页的「风格画廊」直接读注册表，不再写死任何风格 id。
class NasStylePack {
  const NasStylePack({
    required this.id,
    required this.style,
    required this.nameKey,
    required this.descKey,
    this.legacy = false,
    required this.light,
    required this.dark,
  });

  /// 持久化到 `theme.style` 的 id（字符串，不存下标，增删风格不会错位）
  final String id;

  /// 对应的底图形状枚举（与 `nasStyleSpec` 的分支一一对应）
  final NasUiStyle style;

  /// 设置页展示用的文案键（`contracts/i18n.json`）
  final String nameKey;
  final String descKey;

  /// 经典风格：收进设置页的「经典风格」折叠区，仍可选择
  final bool legacy;

  final NasPalette light;
  final NasPalette dark;

  NasPalette palette(Brightness brightness) =>
      brightness == Brightness.dark ? dark : light;

  NasStyleSpec resolve(Brightness brightness, ColorScheme scheme) =>
      nasStyleSpec(style, brightness, scheme);
}

/// 风格注册表：全站唯一的风格清单。
///
/// - 列表顺序 = 设置页展示顺序：新风格在前（默认 `soda`），经典风格收进折叠区；
/// - 未知 id 一律回退到默认风格，老配置 / 手改坏配置不会白屏；
/// - 新增风格只改这里，不动设置页。
class NasStyleRegistry {
  const NasStyleRegistry._();

  /// 默认风格：没保存过 `theme.style`、或保存了未知 id 时使用
  static const String defaultId = 'soda';

  static const List<NasStylePack> packs = <NasStylePack>[
    NasStylePack(
      id: 'soda',
      style: NasUiStyle.soda,
      nameKey: 'style.soda',
      descKey: 'style.soda.desc',
      light: NasPalette(
        base: Color(0xFFF6F7FB),
        panel: Color(0xFFFFFFFF),
        panelBorder: Color(0x0F000000),
        ink: Color(0xFF12161D),
        inkMuted: Color(0xFF5C6777),
      ),
      dark: NasPalette(
        base: Color(0xFF0B0D12),
        panel: Color(0xFF151A22),
        panelBorder: Color(0x1FFFFFFF),
        ink: Color(0xFFF2F5FA),
        inkMuted: Color(0xFF98A4B5),
      ),
    ),
    NasStylePack(
      id: 'mono',
      style: NasUiStyle.mono,
      nameKey: 'style.mono',
      descKey: 'style.mono.desc',
      light: NasPalette(
        base: Color(0xFFF3F1EC),
        panel: Color(0xFFFAF9F6),
        panelBorder: Color(0x1A141416),
        ink: Color(0xFF141416),
        inkMuted: Color(0xFF6B6862),
      ),
      dark: NasPalette(
        base: Color(0xFF0A0A0B),
        panel: Color(0xFF141416),
        panelBorder: Color(0x24EBEAE4),
        ink: Color(0xFFEBEAE4),
        inkMuted: Color(0xFF9C9A94),
      ),
    ),
    NasStylePack(
      id: 'night',
      style: NasUiStyle.night,
      nameKey: 'style.night',
      descKey: 'style.night.desc',
      light: NasPalette(
        base: Color(0xFFF4F6FB),
        panel: Color(0xCCFFFFFF),
        panelBorder: Color(0x14000000),
        ink: Color(0xFF101828),
        inkMuted: Color(0xFF5B667A),
      ),
      dark: NasPalette(
        base: Color(0xFF070A12),
        panel: Color(0xB3101626),
        panelBorder: Color(0x26FFFFFF),
        ink: Color(0xFFF1F5FF),
        inkMuted: Color(0xFF9AA7C2),
      ),
    ),
    NasStylePack(
      id: 'folio',
      style: NasUiStyle.folio,
      nameKey: 'style.folio',
      descKey: 'style.folio.desc',
      light: NasPalette(
        base: Color(0xFFF4F1EA),
        panel: Color(0xFFFAF9F6),
        panelBorder: Color(0x1A141416),
        ink: Color(0xFF141416),
        inkMuted: Color(0xFF6B6862),
      ),
      dark: NasPalette(
        base: Color(0xFF171614),
        panel: Color(0xFF1F1E1B),
        panelBorder: Color(0x26EBEAE4),
        ink: Color(0xFFEBEAE4),
        inkMuted: Color(0xFF9C9A94),
      ),
    ),
    // ── 经典风格（兼容老用户，保留原样）────────────────────────────
    NasStylePack(
      id: 'aurora',
      style: NasUiStyle.aurora,
      nameKey: 'style.aurora',
      descKey: 'style.aurora.desc',
      legacy: true,
      light: NasPalette(
        base: Color(0xFFEEF2FB),
        panel: Color(0xB3FFFFFF),
        panelBorder: Color(0x14000000),
        ink: Color(0xFF12161B),
        inkMuted: Color(0xFF5A6572),
      ),
      dark: NasPalette(
        base: Color(0xFF0A0E17),
        panel: Color(0x14FFFFFF),
        panelBorder: Color(0x1FFFFFFF),
        ink: Color(0xFFF5F7FA),
        inkMuted: Color(0xFF9BA6B2),
      ),
    ),
    NasStylePack(
      id: 'card',
      style: NasUiStyle.card,
      nameKey: 'style.card',
      descKey: 'style.card.desc',
      legacy: true,
      light: NasPalette(
        base: Color(0xFFF4F6FA),
        panel: Color(0xFFFFFFFF),
        panelBorder: Color(0x0F000000),
        ink: Color(0xFF12161B),
        inkMuted: Color(0xFF5A6572),
      ),
      dark: NasPalette(
        base: Color(0xFF0E1218),
        panel: Color(0xFF191E25),
        panelBorder: Color(0x14FFFFFF),
        ink: Color(0xFFF5F7FA),
        inkMuted: Color(0xFF9BA6B2),
      ),
    ),
    NasStylePack(
      id: 'fluent',
      style: NasUiStyle.fluent,
      nameKey: 'style.fluent',
      descKey: 'style.fluent.desc',
      legacy: true,
      light: NasPalette(
        base: Color(0xFFF2F2F2),
        panel: Color(0xCCF6F6F6),
        panelBorder: Color(0x11000000),
        ink: Color(0xFF12161B),
        inkMuted: Color(0xFF5A6572),
      ),
      dark: NasPalette(
        base: Color(0xFF1B1B1B),
        panel: Color(0xCC1F1F1F),
        panelBorder: Color(0x1AFFFFFF),
        ink: Color(0xFFF5F7FA),
        inkMuted: Color(0xFF9BA6B2),
      ),
    ),
  ];

  /// 按 id 找风格包；未知 id 回退到 [defaultId]
  static NasStylePack find(String id) {
    for (final pack in packs) {
      if (pack.id == id) return pack;
    }
    return packs.first;
  }

  /// 该 id 是否已注册（未知 id 走默认风格）
  static bool contains(String id) {
    for (final pack in packs) {
      if (pack.id == id) return true;
    }
    return false;
  }

  static NasStyleSpec resolve(
          String id, Brightness brightness, ColorScheme scheme) =>
      find(id).resolve(brightness, scheme);

  /// 新风格（设置页主画廊，按注册顺序）
  static List<NasStylePack> get primaryPacks => <NasStylePack>[
        for (final pack in packs)
          if (!pack.legacy) pack,
      ];

  /// 经典风格（设置页折叠区）
  static List<NasStylePack> get legacyPacks => <NasStylePack>[
        for (final pack in packs)
          if (pack.legacy) pack,
      ];
}