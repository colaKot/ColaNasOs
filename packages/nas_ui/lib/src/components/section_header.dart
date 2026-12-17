import 'package:material_ui/material_ui.dart';

import '../tokens.dart';

/// 页内区块标题：标题 + 可选副标题 + 右侧动作（统计、筛选等）。
class NasSectionHeader extends StatelessWidget {
  const NasSectionHeader({
    super.key,
    required this.title,
    this.subtitle,
    this.trailing,
  });

  final String title;
  final String? subtitle;
  final Widget? trailing;

  @override
  Widget build(BuildContext context) {
    // 颜色一律走主题语义色：tokens 里的 colorText* 是**暗色主题**取值，
    // 直接拿来画浅色背景上的标题会变成「白字看不见」（E2E 2026-12-09 §3.12）。
    final scheme = Theme.of(context).colorScheme;
    return Padding(
      padding: const EdgeInsets.symmetric(
        horizontal: NasTokens.spaceMd,
        vertical: NasTokens.spaceSm,
      ),
      child: Row(
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  title,
                  style: TextStyle(
                    fontSize: NasTokens.fontSubtitle,
                    fontWeight: FontWeight.w600,
                    color: scheme.onSurface,
                  ),
                ),
                if (subtitle != null)
                  Text(
                    subtitle!,
                    style: TextStyle(
                      fontSize: NasTokens.fontCaption,
                      color: scheme.onSurfaceVariant,
                    ),
                  ),
              ],
            ),
          ),
          if (trailing != null) trailing!,
        ],
      ),
    );
  }
}
