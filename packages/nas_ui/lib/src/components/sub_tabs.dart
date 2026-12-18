import 'package:material_ui/material_ui.dart';

import '../style.dart';
import 'side_nav.dart';

/// 横向紧凑二级导航（胶囊标签行）：用于 `topBar` / `dock` 布局与设置页。
///
/// 菜单项 key 仍走 [NasSideNav.keyOf]（`nav:<scope>/<id>`），导航遍历测试不用改。
/// 用 `SingleChildScrollView + Row` 一次性构建全部条目，屏幕外的项也在树里。
class NasSubTabs extends StatelessWidget {
  const NasSubTabs({
    super.key,
    required this.groups,
    required this.selectedId,
    required this.onSelect,
    this.debugLabel,
    this.height = 40,
    this.centered = false,
  });

  final List<NasNavGroup> groups;
  final String selectedId;
  final ValueChanged<String> onSelect;
  final String? debugLabel;
  final double height;

  /// 居中排布（dock 布局用）
  final bool centered;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final indicator = context.nasStyle.navIndicator;
    final visibleGroups = <NasNavGroup>[
      for (final g in groups)
        if (g.entries.isNotEmpty) g,
    ];
    final row = Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        for (var gi = 0; gi < visibleGroups.length; gi++) ...[
          if (gi > 0)
            Container(
              width: 1,
              height: 16,
              margin: const EdgeInsets.symmetric(horizontal: 8),
              color: scheme.onSurface.withValues(alpha: 0.12),
            ),
          for (final entry in visibleGroups[gi].entries)
            _SubTab(
              key: NasSideNav.keyOf(debugLabel ?? '-', entry.id),
              entry: entry,
              selected: entry.id == selectedId,
              indicator: indicator,
              onTap: () => onSelect(entry.id),
            ),
        ],
      ],
    );
    final scroller = ScrollConfiguration(
      behavior: ScrollConfiguration.of(context).copyWith(scrollbars: false),
      child: SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        padding: const EdgeInsets.symmetric(horizontal: 12),
        child: row,
      ),
    );
    return SizedBox(
      height: height,
      child: centered ? Center(child: scroller) : Align(alignment: Alignment.centerLeft, child: scroller),
    );
  }
}

class _SubTab extends StatelessWidget {
  const _SubTab({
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
      padding: const EdgeInsets.symmetric(vertical: 4),
      child: Material(
        color: selected ? indicator : Colors.transparent,
        borderRadius: BorderRadius.circular(999),
        clipBehavior: Clip.antiAlias,
        child: InkWell(
          onTap: onTap,
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 11, vertical: 6),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Icon(entry.icon, size: 16, color: fg),
                const SizedBox(width: 5),
                Text(
                  entry.label,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: 13,
                    fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
                    color: fg,
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}