import 'package:material_ui/material_ui.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/app_version.dart';
import 'changelog_model.dart';

/// 参考稿的蓝色强调色（新版本徽标等）。
const Color _kAccent = Color(0xFF1769E0);

typedef _CategoryPalette = ({Color fg, Color bg});

_CategoryPalette _paletteOf(BuildContext context, String category) {
  final dark = Theme.of(context).brightness == Brightness.dark;
  final (int fg, int bg) = switch (category) {
    'feat' => (0xFF16A34A, 0xFFDCFCE7),
    'fix' => (0xFF2563EB, 0xFFDBEAFE),
    'perf' => (0xFFD97706, 0xFFFEF3C7),
    'breaking' => (0xFFDC2626, 0xFFFEE2E2),
    'upgrade' => (0xFF7C3AED, 0xFFEDE9FE),
    _ => (0xFF6B7280, 0xFFF3F4F6),
  };
  final baseFg = Color(fg);
  final baseBg = Color(bg);
  if (!dark) return (fg: baseFg, bg: baseBg);
  // 深色主题：保留同一色相，文字提亮、底色改低透明度色块，保证对比度。
  return (
    fg: Color.lerp(baseFg, Colors.white, 0.28)!,
    bg: baseFg.withValues(alpha: 0.18),
  );
}

/// 更新日志展示控件（仿参考稿：顶部分类筛选胶囊 + 可折叠版本卡片 + 分类分组）。
///
/// 默认只展开最新版本；筛选时自动展开有匹配条目的版本；筛选为空显示提示。
class ChangelogView extends StatefulWidget {
  const ChangelogView({super.key, this.entries, this.currentVersion = ''});

  /// 已归一化的条目；不传则使用内置数据（[kRawChangelog]）。
  final List<ChangelogVersion>? entries;
  final String currentVersion;

  @override
  State<ChangelogView> createState() => _ChangelogViewState();
}

class _ChangelogViewState extends State<ChangelogView> {
  late final List<ChangelogVersion> _all;
  String? _active;
  final Set<String> _expanded = <String>{};

  @override
  void initState() {
    super.initState();
    final cur = widget.currentVersion.isEmpty ? kAppVersion : widget.currentVersion;
    _all = widget.entries ?? builtinChangelog(cur);
    _expandDefault();
  }

  void _expandDefault() {
    _expanded
      ..clear()
      ..addAll([if (_all.isNotEmpty) _all.first.version]);
  }

  void _toggleCategory(String key) {
    setState(() {
      if (_active == key) {
        _active = null;
        _expandDefault();
      } else {
        _active = key;
        _expanded
          ..clear()
          ..addAll(filterChangelog(_all, key).map((e) => e.version));
      }
    });
  }

  void _toggleVersion(String version) {
    setState(() {
      if (!_expanded.remove(version)) _expanded.add(version);
    });
  }

  void _toggleAll(List<ChangelogVersion> visible) {
    final allExpanded =
        visible.isNotEmpty && visible.every((e) => _expanded.contains(e.version));
    setState(() {
      _expanded.clear();
      if (!allExpanded) _expanded.addAll(visible.map((e) => e.version));
    });
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final totals = changelogCategoryTotals(_all);
    final visible = filterChangelog(_all, _active);
    final filterKeys = <String>[
      ...kChangelogMainCategories,
      if ((totals['other'] ?? 0) > 0) 'other',
    ];
    final allExpanded =
        visible.isNotEmpty && visible.every((e) => _expanded.contains(e.version));

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Expanded(
              child: Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  for (final key in filterKeys)
                    _FilterPill(
                      category: key,
                      count: totals[key] ?? 0,
                      selected: _active == key,
                      onTap: () => _toggleCategory(key),
                    ),
                ],
              ),
            ),
            const SizedBox(width: 4),
            TextButton(
              onPressed: visible.isEmpty ? null : () => _toggleAll(visible),
              style: TextButton.styleFrom(
                padding: const EdgeInsets.symmetric(horizontal: 8),
                minimumSize: const Size(0, 32),
                tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                visualDensity: VisualDensity.compact,
              ),
              child: Text(
                allExpanded ? tr('changelog.collapseAll') : tr('changelog.expandAll'),
                style: TextStyle(fontSize: NasTokens.fontCaption, color: scheme.primary),
              ),
            ),
          ],
        ),
        const SizedBox(height: NasTokens.spaceXs),
        if (visible.isEmpty)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: NasTokens.spaceLg),
            child: Text(
              tr('changelog.empty'),
              style: TextStyle(
                fontSize: NasTokens.fontCaption,
                color: context.nasTextSecondary,
              ),
            ),
          )
        else
          for (final entry in visible)
            _VersionCard(
              entry: entry,
              expanded: _expanded.contains(entry.version),
              onToggle: () => _toggleVersion(entry.version),
            ),
      ],
    );
  }
}

class _FilterPill extends StatelessWidget {
  const _FilterPill({
    required this.category,
    required this.count,
    required this.selected,
    required this.onTap,
  });

  final String category;
  final int count;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final palette = _paletteOf(context, category);
    final dark = Theme.of(context).brightness == Brightness.dark;
    final pillBg = dark ? Colors.white.withValues(alpha: 0.06) : const Color(0xFFF3F4F6);
    final borderColor = dark ? Colors.white.withValues(alpha: 0.12) : const Color(0xFFE5E7EB);
    final labelColor = selected
        ? palette.fg
        : scheme.onSurface.withValues(alpha: dark ? 0.88 : 0.82);

    return Material(
      color: selected ? palette.bg : pillBg,
      clipBehavior: Clip.antiAlias,
      shape: StadiumBorder(
        side: BorderSide(
          color: selected ? palette.fg : borderColor,
          width: selected ? 1.4 : 1,
        ),
      ),
      child: InkWell(
        onTap: onTap,
        hoverColor: scheme.onSurface.withValues(alpha: 0.06),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              Container(
                width: 8,
                height: 8,
                decoration: BoxDecoration(color: palette.fg, shape: BoxShape.circle),
              ),
              const SizedBox(width: 6),
              Text(
                tr(changelogCategoryKey(category)),
                style: TextStyle(
                  fontSize: 13,
                  fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
                  color: labelColor,
                ),
              ),
              const SizedBox(width: 6),
              Container(
                padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 1),
                decoration: BoxDecoration(
                  color: selected
                      ? palette.fg.withValues(alpha: 0.14)
                      : scheme.onSurface.withValues(alpha: 0.07),
                  borderRadius: BorderRadius.circular(999),
                ),
                child: Text(
                  '$count',
                  style: TextStyle(
                    fontSize: 11,
                    fontWeight: FontWeight.w600,
                    color: selected ? palette.fg : context.nasTextSecondary,
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _VersionCard extends StatelessWidget {
  const _VersionCard({
    required this.entry,
    required this.expanded,
    required this.onToggle,
  });

  final ChangelogVersion entry;
  final bool expanded;
  final VoidCallback onToggle;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final dark = Theme.of(context).brightness == Brightness.dark;
    final cardBg = dark ? scheme.surfaceContainerHigh : Colors.white;
    final border = dark ? Colors.white.withValues(alpha: 0.10) : const Color(0xFFE5E7EB);

    return Container(
      margin: const EdgeInsets.only(top: 10),
      decoration: BoxDecoration(
        color: cardBg,
        borderRadius: BorderRadius.circular(10),
        border: Border.all(color: border),
      ),
      clipBehavior: Clip.antiAlias,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          InkWell(
            onTap: onToggle,
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
              child: Row(
                children: [
                  Icon(
                    expanded ? Icons.arrow_drop_down : Icons.arrow_right,
                    size: 20,
                    color: context.nasTextSecondary,
                  ),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Wrap(
                      crossAxisAlignment: WrapCrossAlignment.center,
                      spacing: 8,
                      runSpacing: 4,
                      children: [
                        Text(
                          'v${entry.version}',
                          style: TextStyle(
                            fontSize: 15,
                            fontWeight: FontWeight.w700,
                            color: scheme.onSurface,
                            fontFeatures: const [FontFeature.tabularFigures()],
                          ),
                        ),
                        if (entry.isLatest)
                          Container(
                            padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2),
                            decoration: BoxDecoration(
                              color: _kAccent,
                              borderRadius: BorderRadius.circular(999),
                            ),
                            child: Text(
                              tr('changelog.latest'),
                              style: const TextStyle(
                                fontSize: 11,
                                fontWeight: FontWeight.w600,
                                color: Colors.white,
                              ),
                            ),
                          ),
                        if (entry.date.isNotEmpty)
                          Text(
                            entry.date,
                            style: TextStyle(
                              fontSize: NasTokens.fontCaption,
                              color: context.nasTextSecondary,
                              fontFeatures: const [FontFeature.tabularFigures()],
                            ),
                          ),
                      ],
                    ),
                  ),
                  const SizedBox(width: 8),
                  Text(
                    tr('changelog.items', {'n': entry.changeCount}),
                    style: TextStyle(
                      fontSize: NasTokens.fontCaption,
                      color: context.nasTextSecondary,
                    ),
                  ),
                ],
              ),
            ),
          ),
          if (expanded)
            Padding(
              padding: const EdgeInsets.fromLTRB(12, 0, 12, 12),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  for (final group in entry.groups) _GroupBlock(group: group),
                ],
              ),
            ),
        ],
      ),
    );
  }
}

class _GroupBlock extends StatelessWidget {
  const _GroupBlock({required this.group});

  final ChangelogGroup group;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final palette = _paletteOf(context, group.category);
    final label = tr(changelogCategoryKey(group.category));

    return Padding(
      padding: const EdgeInsets.only(top: 6),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
            decoration: BoxDecoration(
              color: palette.bg,
              borderRadius: BorderRadius.circular(999),
            ),
            child: Text(
              tr('changelog.groupLabel', {'name': label, 'n': group.count}),
              style: TextStyle(
                fontSize: NasTokens.fontCaption,
                fontWeight: FontWeight.w600,
                color: palette.fg,
              ),
            ),
          ),
          for (final ch in group.changes)
            Padding(
              padding: const EdgeInsets.only(top: 6),
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Padding(
                    padding: const EdgeInsets.only(top: 7),
                    child: Container(
                      width: 7,
                      height: 7,
                      decoration: BoxDecoration(
                        color: palette.fg,
                        shape: BoxShape.circle,
                      ),
                    ),
                  ),
                  const SizedBox(width: 9),
                  Expanded(
                    child: SelectableText.rich(
                      TextSpan(
                        style: TextStyle(
                          fontSize: NasTokens.fontBody,
                          height: 1.55,
                          color: scheme.onSurface,
                        ),
                        children: [
                          if (ch.title.isNotEmpty)
                            TextSpan(
                              text: ch.title,
                              style: const TextStyle(fontWeight: FontWeight.w600),
                            ),
                          if (ch.title.isNotEmpty && ch.description.isNotEmpty)
                            const TextSpan(text: '  '),
                          if (ch.description.isNotEmpty) TextSpan(text: ch.description),
                        ],
                      ),
                    ),
                  ),
                ],
              ),
            ),
        ],
      ),
    );
  }
}

/// 设置 → 关于里的「更新日志」折叠区：默认折叠，点开后显示 [ChangelogView]。
class ChangelogSection extends StatefulWidget {
  const ChangelogSection({super.key, this.currentVersion = ''});

  final String currentVersion;

  @override
  State<ChangelogSection> createState() => _ChangelogSectionState();
}

class _ChangelogSectionState extends State<ChangelogSection> {
  bool _open = false;

  @override
  Widget build(BuildContext context) {
    final cur = widget.currentVersion.isEmpty ? kAppVersion : widget.currentVersion;
    final entries = builtinChangelog(cur);
    final latest = entries.isEmpty ? null : entries.first;

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        InkWell(
          borderRadius: BorderRadius.circular(NasTokens.radiusSm),
          onTap: () => setState(() => _open = !_open),
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: 8),
            child: Row(
              children: [
                Icon(
                  _open ? Icons.arrow_drop_down : Icons.arrow_right,
                  size: 20,
                  color: context.nasTextSecondary,
                ),
                const SizedBox(width: 8),
                Text(
                  tr('changelog.sectionTitle'),
                  style: const TextStyle(fontWeight: FontWeight.w600),
                ),
                if (latest != null) ...[
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      tr('changelog.sectionSummary', {
                        'version': latest.version,
                        'n': latest.changeCount,
                      }),
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        fontSize: NasTokens.fontCaption,
                        color: context.nasTextSecondary,
                      ),
                    ),
                  ),
                ],
              ],
            ),
          ),
        ),
        if (_open)
          Padding(
            padding: const EdgeInsets.only(top: 4),
            child: ChangelogView(currentVersion: cur),
          ),
      ],
    );
  }
}