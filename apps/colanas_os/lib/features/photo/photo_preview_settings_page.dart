import 'package:flutter/material.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/settings_store.dart';

/// 预览设置：缩略图尺寸与分页数量（本地设置，Web 写 localStorage）。
///
/// 现在作为「相册来源」页底部的一块嵌入显示；`PhotoPreviewSettingsPage`
/// 保留给旧入口 / 旧收藏直接打开时使用，渲染同一块内容。
class PhotoPreviewSettingsPage extends StatelessWidget {
  const PhotoPreviewSettingsPage({super.key});

  @override
  Widget build(BuildContext context) {
    return ListView(
      padding: const EdgeInsets.all(NasTokens.spaceLg),
      children: const [PhotoPreviewSettingsSection()],
    );
  }
}

/// 可嵌入的预览设置卡片：不持有滚动容器，由宿主页面决定摆在哪。
class PhotoPreviewSettingsSection extends StatefulWidget {
  const PhotoPreviewSettingsSection({super.key});

  @override
  State<PhotoPreviewSettingsSection> createState() =>
      _PhotoPreviewSettingsSectionState();
}

class _PhotoPreviewSettingsSectionState
    extends State<PhotoPreviewSettingsSection> {
  double _extent =
      (SettingsStore.instance.getInt('photo.grid.extent') ?? 160).toDouble();
  double _pageSize =
      (SettingsStore.instance.getInt('photo.page.size') ?? 120).toDouble();

  Future<void> _save() async {
    await SettingsStore.instance.setInt('photo.grid.extent', _extent.round());
    await SettingsStore.instance.setInt('photo.page.size', _pageSize.round());
    if (!mounted) return;
    NasSnack.show(context, tr('photo.preview.saved'));
  }

  @override
  Widget build(BuildContext context) {
    return NasCard(
      padding: const EdgeInsets.all(NasTokens.spaceMd),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              const Icon(Icons.photo_size_select_large_outlined, size: 18),
              const SizedBox(width: NasTokens.spaceXs),
              Text(
                tr('photo.nav.preview'),
                style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 14),
              ),
            ],
          ),
          const SizedBox(height: 4),
          Text(
            tr('photo.preview.hint'),
            style: TextStyle(
              fontSize: NasTokens.fontCaption,
              color: context.nasTextSecondary,
            ),
          ),
          const SizedBox(height: NasTokens.spaceMd),
          Text(
            '${tr('photo.preview.extent')} · ${_extent.round()} px',
            style: const TextStyle(fontSize: 13),
          ),
          Slider(
            value: _extent,
            min: 100,
            max: 320,
            divisions: 11,
            label: '${_extent.round()} px',
            onChanged: (v) => setState(() => _extent = v),
          ),
          Text(
            '${tr('photo.preview.pageSize')} · ${_pageSize.round()}',
            style: const TextStyle(fontSize: 13),
          ),
          Slider(
            value: _pageSize,
            min: 20,
            max: 200,
            divisions: 9,
            label: '${_pageSize.round()}',
            onChanged: (v) => setState(() => _pageSize = v),
          ),
          const SizedBox(height: NasTokens.spaceXs),
          Align(
            alignment: Alignment.centerLeft,
            child: FilledButton(
              onPressed: _save,
              child: Text(tr('photo.preview.save')),
            ),
          ),
        ],
      ),
    );
  }
}
