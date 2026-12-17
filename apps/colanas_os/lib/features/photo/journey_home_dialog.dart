import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

/// 省市选择结果
class JourneyRegionPick {
  const JourneyRegionPick({required this.province, required this.city});
  final String province;
  final String city;
}

/// 选择家所在城市：左省右市（窄屏自动改成上下两块），带城市搜索。
Future<JourneyRegionPick?> showJourneyRegionPickerDialog(
  BuildContext context, {
  required List<PhotoJourneyRegion> regions,
  String? initialProvince,
  String? initialCity,
}) {
  return showDialog<JourneyRegionPick>(
    context: context,
    builder: (ctx) => _JourneyRegionPickerDialog(
      regions: regions,
      initialProvince: initialProvince,
      initialCity: initialCity,
    ),
  );
}

class _JourneyRegionPickerDialog extends StatefulWidget {
  const _JourneyRegionPickerDialog({
    required this.regions,
    this.initialProvince,
    this.initialCity,
  });

  final List<PhotoJourneyRegion> regions;
  final String? initialProvince;
  final String? initialCity;

  @override
  State<_JourneyRegionPickerDialog> createState() => _JourneyRegionPickerDialogState();
}

class _JourneyRegionPickerDialogState extends State<_JourneyRegionPickerDialog> {
  final TextEditingController _search = TextEditingController();
  String? _province;
  String? _city;

  @override
  void initState() {
    super.initState();
    if (widget.regions.isEmpty) return;
    final hasInitial = widget.initialProvince != null &&
        widget.regions.any((r) => r.province == widget.initialProvince);
    _province = hasInitial ? widget.initialProvince : widget.regions.first.province;
    final cities = _citiesOf(_province);
    if (widget.initialCity != null && cities.contains(widget.initialCity)) {
      _city = widget.initialCity;
    }
  }

  @override
  void dispose() {
    _search.dispose();
    super.dispose();
  }

  List<String> _citiesOf(String? province) {
    if (province == null) return const [];
    for (final r in widget.regions) {
      if (r.province == province) return r.cities;
    }
    return const [];
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final cities = _citiesOf(_province);
    final keyword = _search.text.trim().toLowerCase();
    final filtered = keyword.isEmpty
        ? cities
        : cities.where((c) => c.toLowerCase().contains(keyword)).toList();
    final compact = MediaQuery.sizeOf(context).width < 520;
    final provinceList = _provinceList(theme);
    final cityList = _cityList(theme, filtered);

    return AlertDialog(
      title: Text(tr('photo.journey.home.title')),
      content: SizedBox(
        width: 520,
        height: compact ? 460 : 420,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              tr('photo.journey.home.enableHint'),
              style: TextStyle(fontSize: NasTokens.fontCaption, color: context.nasTextSecondary),
            ),
            const SizedBox(height: 10),
            Expanded(
              child: compact
                  ? Column(
                      children: [
                        SizedBox(height: 110, child: provinceList),
                        const Divider(height: 12),
                        TextField(
                          controller: _search,
                          onChanged: (_) => setState(() {}),
                          decoration: InputDecoration(
                            isDense: true,
                            prefixIcon: const Icon(Icons.search, size: 18),
                            hintText: tr('photo.journey.home.search'),
                          ),
                        ),
                        const SizedBox(height: 8),
                        Expanded(child: cityList),
                      ],
                    )
                  : Row(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: [
                        SizedBox(width: 150, child: provinceList),
                        const VerticalDivider(width: 16),
                        Expanded(
                          child: Column(
                            children: [
                              TextField(
                                controller: _search,
                                onChanged: (_) => setState(() {}),
                                decoration: InputDecoration(
                                  isDense: true,
                                  prefixIcon: const Icon(Icons.search, size: 18),
                                  hintText: tr('photo.journey.home.search'),
                                ),
                              ),
                              const SizedBox(height: 8),
                              Expanded(child: cityList),
                            ],
                          ),
                        ),
                      ],
                    ),
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: Text(tr('photo.journey.action.cancel')),
        ),
        FilledButton(
          onPressed: _province != null && _city != null
              ? () => Navigator.pop(context, JourneyRegionPick(province: _province!, city: _city!))
              : null,
          child: Text(tr('photo.journey.home.save')),
        ),
      ],
    );
  }

  Widget _provinceList(ThemeData theme) {
    if (widget.regions.isEmpty) {
      return Center(child: Text(tr('photo.journey.home.empty')));
    }
    return ListView.builder(
      itemCount: widget.regions.length,
      itemBuilder: (context, i) {
        final p = widget.regions[i].province;
        final selected = p == _province;
        return ListTile(
          dense: true,
          selected: selected,
          visualDensity: VisualDensity.compact,
          title: Text(
            p,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              fontSize: 13,
              fontWeight: selected ? FontWeight.w600 : FontWeight.normal,
              color: selected ? theme.colorScheme.primary : null,
            ),
          ),
          onTap: () {
            setState(() {
              _province = p;
              _city = null;
              _search.clear();
            });
          },
        );
      },
    );
  }

  Widget _cityList(ThemeData theme, List<String> cities) {
    if (cities.isEmpty) {
      return Center(
        child: Text(
          tr('photo.journey.home.empty'),
          style: TextStyle(fontSize: NasTokens.fontCaption, color: context.nasTextSecondary),
        ),
      );
    }
    return ListView.builder(
      itemCount: cities.length,
      itemBuilder: (context, i) {
        final c = cities[i];
        final selected = c == _city;
        return ListTile(
          dense: true,
          selected: selected,
          visualDensity: VisualDensity.compact,
          leading: Icon(
            selected ? Icons.radio_button_checked : Icons.radio_button_unchecked,
            size: 18,
            color: selected ? theme.colorScheme.primary : context.nasTextSecondary,
          ),
          title: Text(
            c,
            style: TextStyle(
              fontSize: 13,
              fontWeight: selected ? FontWeight.w600 : FontWeight.normal,
              color: selected ? theme.colorScheme.primary : null,
            ),
          ),
          onTap: () => setState(() => _city = c),
        );
      },
    );
  }
}

/// 选完家城市 / 点重新识别后的小窗：显示「正在识别旅程」，可以随时关闭，
/// 后台请求继续跑，完成后自动关闭并刷新列表。
Future<void> showJourneyRecognizingDialog(
  BuildContext context, {
  required Future<void> Function() run,
}) {
  return showDialog<void>(
    context: context,
    barrierDismissible: true,
    builder: (ctx) => _JourneyRecognizingDialog(run: run),
  );
}

class _JourneyRecognizingDialog extends StatefulWidget {
  const _JourneyRecognizingDialog({required this.run});

  final Future<void> Function() run;

  @override
  State<_JourneyRecognizingDialog> createState() => _JourneyRecognizingDialogState();
}

class _JourneyRecognizingDialogState extends State<_JourneyRecognizingDialog> {
  String? _error;

  @override
  void initState() {
    super.initState();
    _start();
  }

  Future<void> _start() async {
    try {
      await widget.run();
      if (!mounted) return;
      Navigator.of(context).maybePop();
    } catch (e) {
      if (!mounted) return;
      setState(() => _error = '$e');
    }
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return AlertDialog(
      title: Row(
        children: [
          if (_error == null)
            SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2))
          else
            Icon(Icons.error_outline, size: 20, color: scheme.error),
          const SizedBox(width: 10),
          Expanded(
            child: Text(
              tr('photo.journey.home.recognizingTitle'),
              style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w600),
            ),
          ),
        ],
      ),
      content: SizedBox(
        width: 300,
        child: Text(
          _error == null
              ? tr('photo.journey.home.recognizingHint')
              : tr('photo.journey.error.write', {'error': _error!}),
          style: TextStyle(
            fontSize: NasTokens.fontCaption,
            color: _error == null ? context.nasTextSecondary : scheme.error,
            height: 1.45,
          ),
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).maybePop(),
          child: Text(tr('photo.journey.home.recognizingClose')),
        ),
      ],
    );
  }
}

/// 已设置家之后的弹窗：显示当前的家、更换城市、开关「屏蔽当前城市」。
class JourneyHomeDialog extends StatefulWidget {
  const JourneyHomeDialog({
    super.key,
    required this.home,
    required this.onSave,
    required this.onChangeCity,
    required this.onRebuild,
  });

  final PhotoJourneyHome home;

  /// 保存屏蔽开关；返回是否成功
  final Future<bool> Function(String province, String city, bool block) onSave;

  /// 打开省市选择器并保存新城市；取消返回 null
  final Future<JourneyRegionPick?> Function(String province, String city, bool block) onChangeCity;

  /// 重新按当前家设置识别全部旅程；返回是否成功
  final Future<bool> Function() onRebuild;

  @override
  State<JourneyHomeDialog> createState() => _JourneyHomeDialogState();
}

class _JourneyHomeDialogState extends State<JourneyHomeDialog> {
  late String _province = widget.home.province;
  late String _city = widget.home.city;
  late bool _block = widget.home.block;
  bool _busy = false;

  Future<void> _toggleBlock(bool value) async {
    if (_busy) return;
    setState(() => _busy = true);
    final ok = await widget.onSave(_province, _city, value);
    if (!mounted) return;
    setState(() {
      _busy = false;
      if (ok) _block = value;
    });
  }

  Future<void> _changeCity() async {
    if (_busy) return;
    setState(() => _busy = true);
    final pick = await widget.onChangeCity(_province, _city, _block);
    if (!mounted) return;
    setState(() {
      _busy = false;
      if (pick != null) {
        _province = pick.province;
        _city = pick.city;
      }
    });
  }

  Future<void> _rebuild() async {
    if (_busy) return;
    setState(() => _busy = true);
    await widget.onRebuild();
    if (!mounted) return;
    setState(() => _busy = false);
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return AlertDialog(
      title: Text(tr('photo.journey.home.manage')),
      content: SizedBox(
        width: 360,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Icon(Icons.home_outlined, size: 22, color: theme.colorScheme.primary),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    tr('photo.journey.home.current', {'province': _province, 'city': _city}),
                    style: const TextStyle(fontSize: 14, fontWeight: FontWeight.w600),
                  ),
                ),
              ],
            ),
            const SizedBox(height: 8),
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              dense: true,
              title: Text(tr('photo.journey.home.block')),
              subtitle: Text(
                tr('photo.journey.home.blockHint'),
                style: TextStyle(fontSize: NasTokens.fontCaption, color: context.nasTextSecondary),
              ),
              value: _block,
              onChanged: _busy ? null : _toggleBlock,
            ),
            const SizedBox(height: 4),
            OutlinedButton.icon(
              onPressed: _busy ? null : _rebuild,
              icon: _busy
                  ? const SizedBox(width: 14, height: 14, child: CircularProgressIndicator(strokeWidth: 2))
                  : const Icon(Icons.refresh, size: 18),
              label: Text(
                _busy
                    ? tr('photo.journey.home.recognizingAction')
                    : tr('photo.journey.rebuild.action'),
              ),
            ),
            const SizedBox(height: 6),
            Text(
              tr('photo.journey.rebuild.hint'),
              style: TextStyle(fontSize: NasTokens.fontCaption, color: context.nasTextSecondary),
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: _busy ? null : _changeCity,
          child: Text(tr('photo.journey.home.change')),
        ),
        FilledButton(
          onPressed: _busy ? null : () => Navigator.pop(context),
          child: Text(tr('photo.journey.home.save')),
        ),
      ],
    );
  }
}