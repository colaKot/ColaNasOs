import 'package:material_ui/material_ui.dart';
import 'package:nas_ui/nas_ui.dart';

/// 弹出「用户协议与隐私政策」小窗口（两个页签，正文可滚动、可选中复制）。
Future<void> showLegalDialog(BuildContext context) {
  return showDialog<void>(
    context: context,
    builder: (_) => const LegalDialog(),
  );
}

class LegalDialog extends StatefulWidget {
  const LegalDialog({super.key});

  @override
  State<LegalDialog> createState() => _LegalDialogState();
}

class _LegalDialogState extends State<LegalDialog> {
  int _tab = 0;

  static const _terms = <(String, String)>[
    ('legal.terms.s1t', 'legal.terms.s1b'),
    ('legal.terms.s2t', 'legal.terms.s2b'),
    ('legal.terms.s3t', 'legal.terms.s3b'),
    ('legal.terms.s4t', 'legal.terms.s4b'),
    ('legal.terms.s5t', 'legal.terms.s5b'),
    ('legal.terms.s6t', 'legal.terms.s6b'),
    ('legal.terms.s7t', 'legal.terms.s7b'),
    ('legal.terms.s8t', 'legal.terms.s8b'),
    ('legal.terms.s9t', 'legal.terms.s9b'),
  ];

  static const _privacy = <(String, String)>[
    ('legal.privacy.s1t', 'legal.privacy.s1b'),
    ('legal.privacy.s2t', 'legal.privacy.s2b'),
    ('legal.privacy.s3t', 'legal.privacy.s3b'),
    ('legal.privacy.s4t', 'legal.privacy.s4b'),
    ('legal.privacy.s5t', 'legal.privacy.s5b'),
    ('legal.privacy.s6t', 'legal.privacy.s6b'),
    ('legal.privacy.s7t', 'legal.privacy.s7b'),
    ('legal.privacy.s8t', 'legal.privacy.s8b'),
    ('legal.privacy.s9t', 'legal.privacy.s9b'),
  ];

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final size = MediaQuery.of(context).size;
    final sections = _tab == 0 ? _terms : _privacy;

    return Dialog(
      insetPadding: const EdgeInsets.all(NasTokens.spaceLg),
      clipBehavior: Clip.antiAlias,
      child: ConstrainedBox(
        constraints: BoxConstraints(
          maxWidth: 640,
          maxHeight: size.height * 0.72,
        ),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(20, 12, 8, 4),
              child: Row(
                children: [
                  Expanded(
                    child: Text(
                      tr('legal.dialogTitle'),
                      style: const TextStyle(
                        fontSize: NasTokens.fontSubtitle,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                  ),
                  IconButton(
                    tooltip: tr('legal.close'),
                    icon: const Icon(Icons.close, size: 20),
                    onPressed: () => Navigator.of(context).pop(),
                  ),
                ],
              ),
            ),
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 20),
              child: Row(
                children: [
                  _TabButton(
                    label: tr('legal.tabTerms'),
                    selected: _tab == 0,
                    onTap: () => setState(() => _tab = 0),
                  ),
                  const SizedBox(width: 4),
                  _TabButton(
                    label: tr('legal.tabPrivacy'),
                    selected: _tab == 1,
                    onTap: () => setState(() => _tab = 1),
                  ),
                ],
              ),
            ),
            Divider(height: 1, color: scheme.outlineVariant.withValues(alpha: 0.5)),
            Flexible(
              child: SingleChildScrollView(
                padding: const EdgeInsets.fromLTRB(20, 14, 20, 16),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      tr('legal.effective'),
                      style: TextStyle(
                        fontSize: NasTokens.fontCaption,
                        color: context.nasTextSecondary,
                      ),
                    ),
                    for (final (titleKey, bodyKey) in sections) ...[
                      const SizedBox(height: 14),
                      Text(
                        tr(titleKey),
                        style: const TextStyle(
                          fontSize: NasTokens.fontBody,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      const SizedBox(height: 4),
                      SelectableText(
                        tr(bodyKey),
                        style: TextStyle(
                          fontSize: 13.5,
                          height: 1.75,
                          color: scheme.onSurface.withValues(alpha: 0.86),
                        ),
                      ),
                    ],
                  ],
                ),
              ),
            ),
            Divider(height: 1, color: scheme.outlineVariant.withValues(alpha: 0.5)),
            Padding(
              padding: const EdgeInsets.fromLTRB(20, 8, 12, 8),
              child: Align(
                alignment: Alignment.centerRight,
                child: TextButton(
                  onPressed: () => Navigator.of(context).pop(),
                  child: Text(tr('legal.close')),
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _TabButton extends StatelessWidget {
  const _TabButton({
    required this.label,
    required this.selected,
    required this.onTap,
  });

  final String label;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return InkWell(
      onTap: onTap,
      borderRadius: BorderRadius.circular(NasTokens.radiusSm),
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
        decoration: BoxDecoration(
          border: Border(
            bottom: BorderSide(
              color: selected ? scheme.primary : Colors.transparent,
              width: 2,
            ),
          ),
        ),
        child: Text(
          label,
          style: TextStyle(
            fontSize: NasTokens.fontBody,
            fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
            color: selected ? scheme.primary : context.nasTextSecondary,
          ),
        ),
      ),
    );
  }
}