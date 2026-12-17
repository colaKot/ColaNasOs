import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';
import '../../core/settings_store.dart';
import 'folder_picker.dart';

/// 预览设置：缩略图尺寸 / 分页数量（本地设置）+ 缩略图缓存（服务端设置）。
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
class PhotoPreviewSettingsSection extends StatelessWidget {
  const PhotoPreviewSettingsSection({super.key});

  @override
  Widget build(BuildContext context) {
    return const Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _GridSettingsCard(),
        SizedBox(height: NasTokens.spaceMd),
        ThumbsCacheCard(),
      ],
    );
  }
}

class _GridSettingsCard extends StatefulWidget {
  const _GridSettingsCard();

  @override
  State<_GridSettingsCard> createState() => _GridSettingsCardState();
}

class _GridSettingsCardState extends State<_GridSettingsCard> {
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

String formatBytes(num bytes) {
  if (bytes <= 0) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  var v = bytes.toDouble();
  var i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i += 1;
  }
  final text = v >= 100 || i == 0 ? v.toStringAsFixed(0) : v.toStringAsFixed(1);
  return '$text ${units[i]}';
}

/// 缩略图缓存：服务端目录 / 并发 / 配额 / 占用 / 清理。
///
/// 所有端共用一份（缓存落在服务端那台机器上）：手机、电脑、网页取的是同一批 JPEG，
/// 换目录之后新生成的缩略图进新目录，旧目录原样留着，想回收空间点「清理缓存」。
///
/// **只有管理员能改**（`canManage`）：目录、并发、配额、清理都是整台服务端共用的，
/// 子账号只展示占用，直接沿用管理员设好的目录 —— 服务端同样会对写接口回 403，
/// 这里隐藏只是别让人点了白报错。
class ThumbsCacheCard extends StatefulWidget {
  const ThumbsCacheCard({super.key});

  @override
  State<ThumbsCacheCard> createState() => _ThumbsCacheCardState();
}

class _ThumbsCacheCardState extends State<ThumbsCacheCard> {
  PhotoThumbsCache? _cache;
  bool _loading = true;
  bool _busy = false;
  String? _error;

  /// 目录草稿：null = 没改过（保存时后端不动它）
  String? _dirDraft;
  int _concurrency = 8;
  int _quotaGb = 2;

  final TextEditingController _dirCtrl = TextEditingController();

  /// 服务端说了算：只有管理员能看到目录 / 滑杆 / 清理按钮（写接口同样只放行管理员）
  bool get _canManage => _cache?.canManage ?? false;

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _dirCtrl.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    try {
      final c = await ApiSession.instance.client.photoThumbsCache();
      if (!mounted) return;
      _dirCtrl.text = c.dir;
      setState(() {
        _cache = c;
        _concurrency = c.concurrency;
        _quotaGb = (c.maxBytes / (1024 * 1024 * 1024)).round();
        _dirDraft = null;
        _loading = false;
        _error = null;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _error = e.toString();
      });
    }
  }

  Future<void> _save() async {
    setState(() => _busy = true);
    try {
      final c = await ApiSession.instance.client.photoThumbsCacheSet(
        body: PhotoThumbsCacheUpdateBody(
          dir: _dirDraft,
          concurrency: _concurrency,
          maxBytes: _quotaGb * 1024 * 1024 * 1024,
        ),
      );
      if (!mounted) return;
      setState(() {
        _cache = c;
        _dirDraft = null;
        _concurrency = c.concurrency;
        _quotaGb = (c.maxBytes / (1024 * 1024 * 1024)).round();
        _busy = false;
      });
      NasSnack.show(context, tr('photo.thumbs.saved'));
    } catch (e) {
      if (!mounted) return;
      setState(() => _busy = false);
      NasSnack.show(context, e.toString());
    }
  }

  Future<void> _clear() async {
    setState(() => _busy = true);
    try {
      final res = await ApiSession.instance.client.photoThumbsCacheClear();
      if (!mounted) return;
      setState(() => _busy = false);
      await _load();
      if (!mounted) return;
      NasSnack.show(
        context,
        tr('photo.thumbs.cleared', {
          'files': '${res.files}',
          'size': formatBytes(res.freedBytes),
        }),
      );
    } catch (e) {
      if (!mounted) return;
      setState(() => _busy = false);
      NasSnack.show(context, e.toString());
    }
  }

  Future<void> _pickDir() async {
    final picked = await showFolderPicker(
      context,
      initialPath: _dirDraft ?? _cache?.dir,
      title: tr('photo.thumbs.dir'),
    );
    if (picked == null || !mounted) return;
    _dirCtrl.text = picked;
    setState(() => _dirDraft = picked);
  }

  @override
  Widget build(BuildContext context) {
    final c = _cache;
    return NasCard(
      padding: const EdgeInsets.all(NasTokens.spaceMd),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              const Icon(Icons.photo_library_outlined, size: 18),
              const SizedBox(width: NasTokens.spaceXs),
              Text(
                tr('photo.thumbs.title'),
                style: const TextStyle(fontWeight: FontWeight.w600, fontSize: 14),
              ),
            ],
          ),
          const SizedBox(height: 4),
          Text(
            tr('photo.thumbs.hint'),
            style: TextStyle(
              fontSize: NasTokens.fontCaption,
              color: context.nasTextSecondary,
            ),
          ),
          const SizedBox(height: NasTokens.spaceMd),
          if (_loading)
            const Padding(
              padding: EdgeInsets.symmetric(vertical: 12),
              child: Center(child: CircularProgressIndicator()),
            )
          else if (_error != null)
            Row(
              children: [
                Expanded(
                  child: Text(
                    _error!,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: NasTokens.fontCaption,
                      color: Theme.of(context).colorScheme.error,
                    ),
                  ),
                ),
                TextButton(onPressed: _load, child: Text(tr('common.retry'))),
              ],
            )
          else ...[
            if (_canManage) ...[
              Text(
                tr('photo.thumbs.dir'),
                style: const TextStyle(fontSize: 13),
              ),
              const SizedBox(height: 4),
              Row(
                children: [
                  Expanded(
                    child: TextField(
                      controller: _dirCtrl,
                      onChanged: (v) => _dirDraft = v,
                      style:
                          const TextStyle(fontSize: 12, fontFamily: 'monospace'),
                      decoration: InputDecoration(
                        isDense: true,
                        border: const OutlineInputBorder(),
                        hintText: c?.defaultDir ?? '',
                        hintStyle: const TextStyle(fontSize: 12),
                      ),
                    ),
                  ),
                  const SizedBox(width: NasTokens.spaceXs),
                  OutlinedButton(
                    onPressed: _busy ? null : _pickDir,
                    child: Text(tr('photo.thumbs.pick')),
                  ),
                  const SizedBox(width: NasTokens.spaceXs),
                  TextButton(
                    onPressed: _busy
                        ? null
                        : () {
                            _dirCtrl.text = '';
                            setState(() => _dirDraft = '');
                          },
                    child: Text(tr('photo.thumbs.reset')),
                  ),
                ],
              ),
              const SizedBox(height: 2),
              Text(
                tr('photo.thumbs.dirWebHint'),
                style: TextStyle(
                  fontSize: NasTokens.fontCaption,
                  color: context.nasTextSecondary,
                ),
              ),
              const SizedBox(height: NasTokens.spaceSm),
            ],
            Row(
              children: [
                Text(
                  '${tr('photo.thumbs.usage')} · ${formatBytes(c?.bytes ?? 0)}'
                  ' / ${(c?.files ?? 0)} 个',
                  style: const TextStyle(fontSize: 13),
                ),
                if (_canManage) ...[
                  const Spacer(),
                  TextButton.icon(
                    onPressed: _busy ? null : _clear,
                    icon: const Icon(Icons.delete_sweep_outlined, size: 18),
                    label: Text(tr('photo.thumbs.clear')),
                  ),
                ],
              ],
            ),
            if (_canManage) ...[
              const SizedBox(height: NasTokens.spaceXs),
              Text(
                '${tr('photo.thumbs.concurrency')} · $_concurrency',
                style: const TextStyle(fontSize: 13),
              ),
              Slider(
                value: _concurrency.toDouble(),
                min: 1,
                max: 16,
                divisions: 15,
                label: '$_concurrency',
                onChanged: _busy
                    ? null
                    : (v) => setState(() => _concurrency = v.round()),
              ),
              Text(
                '${tr('photo.thumbs.quota')} · '
                '${_quotaGb <= 0 ? tr('photo.thumbs.unlimited') : '$_quotaGb GB'}',
                style: const TextStyle(fontSize: 13),
              ),
              Slider(
                value: _quotaGb.toDouble(),
                min: 0,
                max: 20,
                divisions: 20,
                label: _quotaGb <= 0
                    ? tr('photo.thumbs.unlimited')
                    : '$_quotaGb GB',
                onChanged: _busy
                    ? null
                    : (v) => setState(() => _quotaGb = v.round()),
              ),
              const SizedBox(height: NasTokens.spaceXs),
              Align(
                alignment: Alignment.centerLeft,
                child: FilledButton(
                  onPressed: _busy ? null : _save,
                  child: Text(tr('photo.thumbs.save')),
                ),
              ),
            ] else ...[
              const SizedBox(height: 4),
              Text(
                '${tr('photo.thumbs.concurrency')} · ${c?.concurrency ?? 0}   '
                '${tr('photo.thumbs.quota')} · '
                '${(c?.maxBytes ?? 0) <= 0 ? tr('photo.thumbs.unlimited') : '${((c?.maxBytes ?? 0) / (1024 * 1024 * 1024)).round()} GB'}',
                style: TextStyle(
                  fontSize: NasTokens.fontCaption,
                  color: context.nasTextSecondary,
                ),
              ),
              const SizedBox(height: 2),
              Text(
                tr('photo.thumbs.adminOnly'),
                style: TextStyle(
                  fontSize: NasTokens.fontCaption,
                  color: context.nasTextSecondary,
                ),
              ),
            ],
          ],
        ],
      ),
    );
  }
}
