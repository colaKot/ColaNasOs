import 'package:material_ui/material_ui.dart';

import '../style.dart';
import 'side_nav.dart';

/// 紧凑二级左侧导航（默认 112px 宽）：一级 48px 图标轨右侧的第二列。
///
/// 与旧版 128px 侧栏的区别：更窄（112）、行高更紧凑（32px）、分组标题更小（10px），
/// 内容区多拿回宽度；二级菜单仍然常驻左侧、一眼可见（不折叠、不悬浮）。
///
/// - 菜单项 key 仍走 [NasSideNav.keyOf]（`nav:<scope>/<id>`），导航遍历测试不用改；
/// - 用 `ListView` 渲染（与旧 [NasSideNav] 一致）：分组很多时可滚动。
class NasSubNav extends StatelessWidget {
  const NasSubNav({
    super.key,
    required this.groups,
    required this.selectedId,
    required this.onSelect,
    this.width = 112,
    this.title,
    this.debugLabel,
  });

  final List<NasNavGroup> groups;
  final String selectedId;
  final ValueChanged<String> onSelect;
  final double width;

  /// 模块标题（相册 / 设置 / 影视…）；空串不显示标题行
  final String? title;

  /// 菜单 key 前缀（与 [NasSideNav.debugLabel] 同义）
  final String? debugLabel;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final indicator = context.nasStyle.navIndicator;
    return SizedBox(
      width: width,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (title != null && title!.isNotEmpty)
            Padding(
              padding: const EdgeInsets.fromLTRB(10, 6, 4, 4),
              child: Row(
                children: [
                  Expanded(
                    child: Text(
                      title!,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        // 标题：13 → 14（与正文同级，不再比正文小一号）
                        fontSize: 14,
                        fontWeight: FontWeight.w700,
                        color: scheme.onSurface,
                      ),
                    ),
                  ),
                  Icon(
                    Icons.chevron_left_rounded,
                    size: 16,
                    color: scheme.onSurfaceVariant.withValues(alpha: 0.55),
                  ),
                ],
              ),
            ),
          Expanded(
            child: ScrollConfiguration(
              behavior: ScrollConfiguration.of(context)
                  .copyWith(scrollbars: false),
              child: ListView(
                padding: const EdgeInsets.only(bottom: 6),
                children: [
                  for (var gi = 0; gi < groups.length; gi++) ...[
                    if (gi > 0 && (groups[gi].title.isNotEmpty ||
                        groups[gi - 1].title.isNotEmpty))
                      Padding(
                        padding: const EdgeInsets.fromLTRB(10, 6, 8, 2),
                        child: Container(
                          height: 1,
                          color: scheme.onSurface.withValues(alpha: 0.08),
                        ),
                      ),
                    if (groups[gi].title.isNotEmpty)
                      Padding(
                        padding: const EdgeInsets.fromLTRB(10, 10, 8, 4),
                        child: Text(
                          groups[gi].title,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            // 分组小标题：10 → 11（随菜单字号一起抬一档）
                            fontSize: 11,
                            letterSpacing: 0.6,
                            fontWeight: FontWeight.w600,
                            color: scheme.onSurfaceVariant,
                          ),
                        ),
                      ),
                    for (final entry in groups[gi].entries)
                      _SubItem(
                        key: NasSideNav.keyOf(debugLabel ?? '-', entry.id),
                        entry: entry,
                        selected: entry.id == selectedId,
                        indicator: indicator,
                        onTap: () => onSelect(entry.id),
                      ),
                  ],
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _SubItem extends StatelessWidget {
  const _SubItem({
    super.key,
    required this.entry,
    required this.selected,
    required this.indicator,
    required this.onTap,
  });

  final NasNavEntry entry;
  final bool selected;
  final Color indicator;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final fg = selected
        ? scheme.primary
        : scheme.onSurface.withValues(alpha: 0.72);
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 1),
      child: Material(
        color: selected ? indicator : Colors.transparent,
        borderRadius: BorderRadius.circular(10),
        clipBehavior: Clip.antiAlias,
        child: InkWell(
          onTap: onTap,
          // 菜单项：12.5 → 14（+1.5px，跟正文 14 对齐）；不加粗——小字号加粗反而糊，
                            // 只让选中态用 w600 区分；行高 32 → 34、图标 15 → 16 跟着配平。
                            child: SizedBox(
            height: 34,
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 8),
              child: Row(
                children: [
                  Icon(entry.icon, size: 16, color: fg),
                  const SizedBox(width: 7),
                  Expanded(
                    child: Text(
                      entry.label,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: 14,
                        fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
                        color: fg,
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}